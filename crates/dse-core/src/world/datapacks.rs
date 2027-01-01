//! 자바 월드의 데이터팩: 무엇이 있고(`<월드>/datapacks`, Global Packs 모드의 폴더), 무엇이 켜져 있는지(`level.dat`).
//!
//! `level.dat`은 gzip으로 묶은 빅 엔디언 NBT다. 켜짐·꺼짐은 `Data.DataPacks`의 글자 목록 두 개
//! (`Enabled`·`Disabled`)뿐이라 그 자리만 바꿔 쓰고, 나머지 바이트는 그대로 둔다.

use std::{
    collections::BTreeSet,
    io::{Read, Write},
    ops::Range,
    path::{Path, PathBuf},
};

use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde::Serialize;

/// 풀었을 때의 `level.dat` 최대 크기
const MAX_LEVEL: u64 = 64 * 1024 * 1024;
/// 팩 안에서 읽을 글자 파일의 최대 크기
const MAX_TEXT: u64 = 1024 * 1024;
/// 팩 하나에서 살펴볼 파일 수
const MAX_ENTRIES: usize = 50_000;
const DEPTH: usize = 64;

/// `Data.DataPacks`의 켜짐·꺼짐 (켜진 차례가 적용 차례다)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    pub enabled: Vec<String>,
    pub disabled: Vec<String>,
}

/// 데이터팩을 적용하는 자리
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PackPlace {
    /// `<월드>/datapacks`
    World,
    /// Global Packs 모드가 모든 월드에 넣는 폴더
    Global,
}

/// 폴더에서 찾은 데이터팩 파일
#[derive(Debug, Clone, PartialEq)]
pub struct PackFile {
    /// 게임이 부르는 이름 (월드 폴더는 `file/` 접두어)
    pub id: String,
    pub path: PathBuf,
    pub place: PackPlace,
    /// 모드가 늘 켜 두는 팩 (끌 수 없다)
    pub required: bool,
    pub size: u64,
    pub description: Option<String>,
    /// 지형·차원처럼 서버를 다시 시작해야 적용되는 내용이 있다
    pub needs_restart: bool,
    /// 다른 팩을 켜는 함수
    pub switches: Vec<PackSwitch>,
}

/// `datapack enable`이 팩을 넣는 자리 (뒤에 있는 팩이 앞의 팩을 덮는다)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Spot {
    First,
    Last,
    Before(String),
    After(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enable {
    pub id: String,
    pub spot: Spot,
}

impl Selection {
    /// 게임의 `datapack enable`과 같은 결과로 목록을 바꾼다
    pub fn enable(&mut self, pack: &Enable) {
        if self.enabled.contains(&pack.id) {
            return;
        }
        self.disabled.retain(|d| *d != pack.id);
        let end = self.enabled.len();
        let find = |id: &str| self.enabled.iter().position(|e| e == id);
        let at = match &pack.spot {
            Spot::First => 0,
            Spot::Last => end,
            Spot::Before(id) => find(id).unwrap_or(end),
            Spot::After(id) => find(id).map_or(end, |i| i + 1),
        };
        self.enabled.insert(at, pack.id.clone());
    }

    pub fn disable(&mut self, id: &str) {
        self.enabled.retain(|e| e != id);
        if !self.disabled.iter().any(|d| d == id) {
            self.disabled.push(id.to_owned());
        }
    }
}

/// 데이터팩 함수 가운데 다른 팩을 켜는 것
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackSwitch {
    /// `setup:johto`
    pub function: String,
    pub enables: Vec<Enable>,
    /// 팩을 켜고 알리기만 한다. 관리 화면에서 바로 실행해도 된다.
    /// 아니면 게임 안의 일(챔피언을 이김 등)로 불리는 함수다.
    pub only_switches: bool,
}

// ---------------------------------------------------------------- level.dat

struct Nbt<'a> {
    b: &'a [u8],
}

impl Nbt<'_> {
    fn int(&self, at: usize) -> Option<usize> {
        let v = i32::from_be_bytes(self.b.get(at..at + 4)?.try_into().ok()?);
        usize::try_from(v.max(0)).ok()
    }

    /// 글자의 시작과 끝 (길이 두 바이트 다음)
    fn text(&self, at: usize) -> Option<Range<usize>> {
        let len = u16::from_be_bytes(self.b.get(at..at + 2)?.try_into().ok()?) as usize;
        (at + 2 + len <= self.b.len()).then(|| at + 2..at + 2 + len)
    }

    /// 값 다음 자리
    fn skip(&self, kind: u8, at: usize, depth: usize) -> Option<usize> {
        if depth > DEPTH {
            return None;
        }
        let end = match kind {
            1 => at + 1,
            2 => at + 2,
            3 | 5 => at + 4,
            4 | 6 => at + 8,
            7 => at + 4 + self.int(at)?,
            8 => self.text(at)?.end,
            9 => {
                let item = *self.b.get(at)?;
                let mut i = at + 5;
                for _ in 0..self.int(at + 1)? {
                    // 빈 종류의 목록이 길이만 크게 적혀 있어도 오래 돌지 않는다
                    if item == 0 {
                        break;
                    }
                    i = self.skip(item, i, depth + 1)?;
                }
                i
            }
            10 => {
                let mut i = at;
                while *self.b.get(i)? != 0 {
                    i = self.skip(self.b[i], self.text(i + 1)?.end, depth + 1)?;
                }
                i + 1
            }
            11 => at + 4 + self.int(at)?.checked_mul(4)?,
            12 => at + 4 + self.int(at)?.checked_mul(8)?,
            _ => return None,
        };
        (end <= self.b.len()).then_some(end)
    }

    /// 묶음(`at`부터) 안에서 이름이 맞는 묶음·목록: (태그 시작, 값 시작, 값 끝)
    fn child(&self, at: usize, kind: u8, name: &[u8]) -> Option<(usize, usize, usize)> {
        let mut i = at;
        while *self.b.get(i)? != 0 {
            let label = self.text(i + 1)?;
            let end = self.skip(self.b[i], label.end, 0)?;
            if self.b[i] == kind && &self.b[label.clone()] == name {
                return Some((i, label.end, end));
            }
            i = end;
        }
        None
    }

    fn texts(&self, at: usize) -> Option<Vec<String>> {
        if self.b.get(at)? != &8 {
            return Some(Vec::new());
        }
        let mut i = at + 5;
        let mut out = Vec::new();
        for _ in 0..self.int(at + 1)? {
            let t = self.text(i)?;
            i = t.end;
            out.push(String::from_utf8_lossy(&self.b[t]).into_owned());
        }
        Some(out)
    }

    /// 맨 위 묶음 안 `Data`의 내용이 시작하는 자리
    fn data(&self) -> Option<usize> {
        (self.b.first() == Some(&10)).then_some(())?;
        Some(self.child(self.text(1)?.end, 10, b"Data")?.1)
    }
}

fn unpack(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    GzDecoder::new(bytes).take(MAX_LEVEL).read_to_end(&mut out)?;
    Ok(out)
}

/// `level.dat`의 데이터팩 목록. 기본값(바닐라뿐)이면 게임이 아예 적지 않으므로 그때는 바닐라만 켜진 것으로 본다.
pub fn read_selection(level_dat: &[u8]) -> Option<Selection> {
    let raw = unpack(level_dat).ok()?;
    let nbt = Nbt { b: &raw };
    let data = nbt.data()?;
    let Some((_, packs, _)) = nbt.child(data, 10, b"DataPacks") else {
        return Some(Selection { enabled: vec!["vanilla".into()], disabled: Vec::new() });
    };
    let list = |name: &[u8]| nbt.child(packs, 9, name).and_then(|(_, at, _)| nbt.texts(at)).unwrap_or_default();
    Some(Selection { enabled: list(b"Enabled"), disabled: list(b"Disabled") })
}

/// 데이터팩 목록만 바꾼 `level.dat`. 읽지 못하면 `None`.
pub fn write_selection(level_dat: &[u8], next: &Selection) -> Option<Vec<u8>> {
    let raw = unpack(level_dat).ok()?;
    let nbt = Nbt { b: &raw };
    let data = nbt.data()?;
    fn named(out: &mut Vec<u8>, kind: u8, name: &str) {
        out.push(kind);
        out.extend_from_slice(&(name.len() as u16).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
    }
    let mut tag = Vec::new();
    named(&mut tag, 10, "DataPacks");
    for (name, packs) in [("Enabled", &next.enabled), ("Disabled", &next.disabled)] {
        named(&mut tag, 9, name);
        tag.push(8);
        tag.extend_from_slice(&i32::try_from(packs.len()).ok()?.to_be_bytes());
        for p in packs {
            tag.extend_from_slice(&u16::try_from(p.len()).ok()?.to_be_bytes());
            tag.extend_from_slice(p.as_bytes());
        }
    }
    tag.push(0);
    // 있던 자리를 바꾸고, 없었으면 `Data`의 맨 앞에 넣는다
    let old = nbt.child(data, 10, b"DataPacks").map_or(data..data, |(start, _, end)| start..end);
    let mut out = raw.clone();
    out.splice(old, tag);
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&out).ok()?;
    let done = gz.finish().ok()?;
    (read_selection(&done)? == *next).then_some(done)
}

// ---------------------------------------------------------------- 팩 파일

/// 팩 안의 파일을 훑는다 (zip 또는 폴더). `want`가 고른 파일만 내용을 읽는다.
fn read_pack(path: &Path, want: impl Fn(&str) -> bool) -> Option<(Vec<String>, Vec<(String, String)>)> {
    let mut names = Vec::new();
    let mut texts = Vec::new();
    if path.is_dir() {
        let mut stack = vec![path.to_owned()];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(dir).ok()?.flatten() {
                // 바깥을 가리키는 링크는 따라가지 않는다
                let Ok(kind) = e.file_type() else { continue };
                if kind.is_dir() {
                    stack.push(e.path());
                } else if kind.is_file() && names.len() < MAX_ENTRIES {
                    let rel = e.path().strip_prefix(path).ok()?.to_string_lossy().replace('\\', "/");
                    if want(&rel)
                        && e.metadata().is_ok_and(|m| m.len() <= MAX_TEXT)
                        && let Ok(b) = std::fs::read(e.path())
                    {
                        texts.push((rel.clone(), String::from_utf8_lossy(&b).into_owned()));
                    }
                    names.push(rel);
                }
            }
        }
    } else {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
        for i in 0..zip.len().min(MAX_ENTRIES) {
            let Ok(entry) = zip.by_index(i) else { continue };
            let Ok(name) = entry.name().map(|n| n.into_owned()) else { continue };
            if want(&name) && entry.size() <= MAX_TEXT {
                let mut b = Vec::new();
                if entry.take(MAX_TEXT).read_to_end(&mut b).is_ok() {
                    texts.push((name.clone(), String::from_utf8_lossy(&b).into_owned()));
                }
            }
            names.push(name);
        }
    }
    Some((names, texts))
}

/// 꾸민 글(JSON 글 요소)의 글자
fn text_of(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(a) => a.iter().map(text_of).collect(),
        serde_json::Value::Object(o) => {
            let own = o.get("text").or_else(|| o.get("fallback")).and_then(|t| t.as_str()).unwrap_or("");
            format!("{own}{}", o.get("extra").map(text_of).unwrap_or_default())
        }
        _ => String::new(),
    }
}

/// 보이는 글자만 한 줄로. `§` 색 표시는 뺀다.
fn plain(v: &serde_json::Value) -> String {
    let raw = text_of(v);
    let mut out = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            chars.next();
        } else {
            out.push(c);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `/reload`로는 바뀌지 않고 서버를 다시 시작해야 읽는 내용인지
fn is_startup_data(name: &str) -> bool {
    const FOLDERS: &[&str] = &[
        "worldgen", "dimension", "dimension_type", "enchantment", "damage_type", "chat_type", "trim_material",
        "trim_pattern", "banner_pattern", "painting_variant", "jukebox_song", "instrument", "wolf_variant",
    ];
    let mut parts = name.split('/');
    parts.next() == Some("data") && parts.next().is_some() && parts.next().is_some_and(|f| FOLDERS.contains(&f)) && parts.next().is_some_and(|f| !f.is_empty())
}

/// `data/setup/function/johto.mcfunction` → `setup:johto` (1.20까지는 `functions`)
fn function_name(name: &str) -> Option<String> {
    let rest = name.strip_prefix("data/")?.strip_suffix(".mcfunction")?;
    let (space, rest) = rest.split_once('/')?;
    let path = rest.strip_prefix("function/").or_else(|| rest.strip_prefix("functions/"))?;
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-./".contains(c));
    (ok(space) && ok(path)).then(|| format!("{space}:{path}"))
}

/// 명령에 적힌 팩 이름과 그 나머지. 따옴표가 있으면 뗀다.
fn pack_argument(rest: &str) -> Option<(String, &str)> {
    let rest = rest.trim_start();
    let (id, rest) = match rest.strip_prefix('"') {
        Some(q) => q.split_once('"')?,
        None => rest.split_once(char::is_whitespace).unwrap_or((rest, "")),
    };
    (!id.is_empty()).then(|| (id.to_owned(), rest.trim()))
}

/// `datapack enable` 뒤의 글 (`<이름> [first|last|before <이름>|after <이름>]`)
fn enable_argument(rest: &str) -> Option<Enable> {
    let (id, rest) = pack_argument(rest)?;
    let spot = match rest.split_once(char::is_whitespace).unwrap_or((rest, "")) {
        ("first", _) => Spot::First,
        ("before", other) => Spot::Before(pack_argument(other)?.0),
        ("after", other) => Spot::After(pack_argument(other)?.0),
        _ => Spot::Last,
    };
    Some(Enable { id, spot })
}

fn read_switch(function: String, text: &str) -> Option<PackSwitch> {
    let mut enables = Vec::new();
    let mut only = true;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if let Some(pack) = line.strip_prefix("datapack enable ").and_then(enable_argument) {
            enables.push(pack);
        } else if !line.starts_with("tellraw ") {
            only = false;
        }
    }
    (!enables.is_empty()).then_some(PackSwitch { function, enables, only_switches: only })
}

fn read_file(path: &Path, id: String, place: PackPlace, required: bool) -> Option<PackFile> {
    let (names, texts) = read_pack(path, |n| n == "pack.mcmeta" || n.ends_with(".mcfunction"))?;
    let meta = texts.iter().find(|(n, _)| n == "pack.mcmeta")?;
    let meta: serde_json::Value = serde_json::from_str(meta.1.trim_start_matches('\u{feff}')).unwrap_or_default();
    Some(PackFile {
        id,
        place,
        required,
        size: if path.is_dir() { 0 } else { path.metadata().map(|m| m.len()).unwrap_or(0) },
        description: Some(plain(&meta["pack"]["description"])).filter(|d| !d.is_empty()),
        needs_restart: names.iter().any(|n| is_startup_data(n)),
        switches: texts
            .iter()
            .filter(|(_, t)| t.contains("datapack enable "))
            .filter_map(|(n, t)| read_switch(function_name(n)?, t))
            .collect(),
        path: path.to_owned(),
    })
}

/// 폴더 바로 아래의 팩 (zip과 `pack.mcmeta`가 있는 폴더)
fn candidates(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            if p.is_dir() { p.join("pack.mcmeta").is_file() } else { p.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip")) }
        })
        .collect();
    out.sort();
    out
}

/// 이 자바 서버의 `level.dat` (프록시·아직 만들지 않은 월드는 없음)
pub fn level_dat(server_dir: &Path) -> Option<PathBuf> {
    let path = inside(server_dir, &level_name(server_dir))?.join("level.dat");
    path.is_file().then_some(path)
}

/// `server.properties`의 `level-name`
pub fn level_name(server_dir: &Path) -> String {
    let text = std::fs::read_to_string(server_dir.join("server.properties")).unwrap_or_default();
    crate::provision::properties::get(&text, "level-name").filter(|l| !l.trim().is_empty()).unwrap_or("world").to_owned()
}

/// 서버 폴더 안의 상대 경로만 (설정 파일에 적힌 값이라 그대로 믿지 않는다)
fn inside(server_dir: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel.trim_end_matches(['/', '\\']));
    rel.components().all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)).then(|| server_dir.join(rel))
}

/// 이 서버에서 쓸 수 있는 데이터팩 파일
pub fn find(server_dir: &Path, level: &str) -> Vec<PackFile> {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut found: Vec<(PathBuf, String, PackPlace, bool)> = Vec::new();
    if let Some(world) = inside(server_dir, level) {
        for p in candidates(&world.join("datapacks")) {
            let id = format!("file/{}", name(&p));
            found.push((p, id, PackPlace::World, false));
        }
    }
    // Global Packs 모드: 폴더나 파일을 적어 두면 모든 월드에 넣는다. `required`는 늘 켜져 있다.
    if let Ok(text) = std::fs::read_to_string(server_dir.join("config/global_packs.toml"))
        && let Ok(config) = text.parse::<toml::Table>()
        && let Some(packs) = config.get("datapacks").and_then(|d| d.as_table())
    {
        for (key, required) in [("required", true), ("optional", false)] {
            for rel in packs.get(key).and_then(|v| v.as_array()).into_iter().flatten().filter_map(|v| v.as_str()) {
                let Some(at) = inside(server_dir, rel) else { continue };
                let list = if at.is_dir() && !at.join("pack.mcmeta").is_file() { candidates(&at) } else { vec![at] };
                for p in list {
                    let id = name(&p);
                    found.push((p, id, PackPlace::Global, required));
                }
            }
        }
    }
    let mut seen = BTreeSet::new();
    found.retain(|(_, id, ..)| seen.insert(id.clone()));
    found.into_iter().filter_map(|(p, id, place, required)| read_file(&p, id, place, required)).collect()
}

// ---------------------------------------------------------------- 콘솔 응답

/// `There are 3 data pack(s) enabled: [vanilla (built-in)], [file/a.zip (world)]` → 이름들
pub fn parse_list(message: &str) -> Vec<String> {
    let Some((_, list)) = message.split_once("): ").or_else(|| message.split_once(": ")) else { return Vec::new() };
    let list = list.trim().trim_start_matches('[').trim_end_matches(']');
    list.split("], [")
        .map(|item| {
            // 끝의 ` (built-in)`·` (world)`는 출처 표시다
            match item.rsplit_once(" (") {
                Some((id, tail)) if tail.ends_with(')') => id,
                _ => item,
            }
            .to_owned()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// 명령에 쓸 팩 이름. 빈칸·한글이 있으면 따옴표로 감싼다.
pub fn quote(id: &str) -> Option<String> {
    if id.is_empty() || id.chars().any(|c| c.is_control()) {
        return None;
    }
    let simple = id.chars().all(|c| c.is_ascii_alphanumeric() || "_-.+".contains(c));
    Some(if simple { id.to_owned() } else { format!("\"{}\"", id.replace('\\', "\\\\").replace('"', "\\\"")) })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn gz(raw: &[u8]) -> Vec<u8> {
        let mut g = GzEncoder::new(Vec::new(), Compression::fast());
        g.write_all(raw).unwrap();
        g.finish().unwrap()
    }

    /// 여러 종류의 값이 앞뒤에 있는 `level.dat`
    pub(crate) fn level(packs: Option<(&[&str], &[&str])>) -> Vec<u8> {
        let mut b = vec![10, 0, 0, 10, 0, 4];
        b.extend(b"Data");
        b.extend([3, 0, 1, b'a', 0, 0, 0, 7]);
        b.extend([12, 0, 1, b'l', 0, 0, 0, 1, 1, 2, 3, 4, 5, 6, 7, 8]);
        b.extend([9, 0, 1, b'e', 0, 0, 0, 0, 0]);
        b.extend([9, 0, 1, b'n', 10, 0, 0, 0, 1, 1, 0, 1, b'x', 9, 0]);
        if let Some((on, off)) = packs {
            b.extend([10, 0, 9]);
            b.extend(b"DataPacks");
            for (name, list) in [("Enabled", on), ("Disabled", off)] {
                b.extend([9, 0, name.len() as u8]);
                b.extend(name.as_bytes());
                b.push(if list.is_empty() { 0 } else { 8 });
                b.extend((list.len() as i32).to_be_bytes());
                for s in list {
                    b.extend((s.len() as u16).to_be_bytes());
                    b.extend(s.as_bytes());
                }
            }
            b.push(0);
        }
        b.extend([8, 0, 1, b'z', 0, 2, b'h', b'i', 0, 0]);
        gz(&b)
    }

    #[test]
    fn the_pack_lists_are_read_and_only_they_change() {
        let before = level(Some((&["vanilla", "a.zip"], &["b.zip"])));
        assert_eq!(read_selection(&before).unwrap(), Selection { enabled: vec!["vanilla".into(), "a.zip".into()], disabled: vec!["b.zip".into()] });
        let mut next = read_selection(&before).unwrap();
        next.enable(&Enable { id: "한글 팩.zip".into(), spot: Spot::Before("a.zip".into()) });
        next.enable(&Enable { id: "b.zip".into(), spot: Spot::Last });
        next.disable("b.zip");
        assert_eq!((next.enabled.join(","), next.disabled.join(",")), ("vanilla,한글 팩.zip,a.zip".into(), "b.zip".into()));
        let after = write_selection(&before, &next).unwrap();
        assert_eq!(read_selection(&after).unwrap(), next);
        // 되돌리면 처음과 바이트까지 같다 (다른 값은 건드리지 않았다)
        let back = write_selection(&after, &read_selection(&before).unwrap()).unwrap();
        assert_eq!(unpack(&back).unwrap(), unpack(&before).unwrap());
    }

    #[test]
    fn a_world_without_the_list_has_only_vanilla() {
        let fresh = level(None);
        assert_eq!(read_selection(&fresh).unwrap().enabled, ["vanilla"]);
        let next = Selection { enabled: vec!["vanilla".into(), "x.zip".into()], disabled: vec![] };
        assert_eq!(read_selection(&write_selection(&fresh, &next).unwrap()).unwrap(), next);
    }

    #[test]
    fn broken_files_are_refused() {
        let raw = unpack(&level(Some((&["vanilla"], &[])))).unwrap();
        for cut in 0..raw.len() {
            let _ = read_selection(&gz(&raw[..cut]));
        }
        assert!(read_selection(b"not gzip").is_none());
        assert!(read_selection(&gz(&[10, 0, 0, 9, 0, 1, b'x', 1, 0x7f, 0xff, 0xff, 0xff])).is_none());
    }

    pub(crate) fn pack(path: &Path, files: &[(&str, &str)]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, text) in files {
            w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(text.as_bytes()).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn finds_world_and_global_packs_and_what_switches_them_on() {
        let dir = tempfile::tempdir().unwrap();
        let s = dir.path();
        let meta = r#"{"pack":{"pack_format":48,"description":"§c§lMain §fpack"}}"#;
        pack(&s.join("world/datapacks/mine.zip"), &[("pack.mcmeta", r#"{"pack":{"description":[{"text":"My"},{"text":" own"}]}}"#)]);
        pack(&s.join("world/datapacks/not-a-pack.zip"), &[("readme.txt", "x")]);
        pack(
            &s.join("packs/main.zip"),
            &[
                ("pack.mcmeta", meta),
                ("data/setup/function/johto.mcfunction", "# open\ndatapack enable Terrain.zip before \"m:x\"\ndatapack enable Johto.zip\ntellraw @a \"restart\"\n"),
                ("data/game/function/champion.mcfunction", "give @s diamond\ndatapack enable Johto.zip\n"),
            ],
        );
        pack(&s.join("packs/extra/Johto.zip"), &[("pack.mcmeta", meta), ("data/a/worldgen/structure/gym.json", "{}")]);
        std::fs::create_dir_all(s.join("config")).unwrap();
        std::fs::write(s.join("config/global_packs.toml"), "[datapacks]\nrequired = [\"packs/\", \"../outside\"]\noptional = [\"packs/extra/\"]\n").unwrap();
        let all = find(s, "world");
        assert_eq!(all.iter().map(|p| (p.id.as_str(), p.required)).collect::<Vec<_>>(), [("file/mine.zip", false), ("main.zip", true), ("Johto.zip", false)]);
        assert_eq!(all[0].description.as_deref(), Some("My own"));
        assert_eq!(all[1].description.as_deref(), Some("Main pack"));
        assert!(all[2].needs_restart && !all[1].needs_restart);
        assert_eq!(all[1].switches[0].enables[0], Enable { id: "Terrain.zip".into(), spot: Spot::Before("m:x".into()) });
        let s: Vec<_> = all[1].switches.iter().map(|s| (s.function.as_str(), s.enables.len(), s.only_switches)).collect();
        assert_eq!(s, [("setup:johto", 2, true), ("game:champion", 1, false)]);
    }

    #[test]
    fn reads_the_console_list_and_quotes_names() {
        assert_eq!(
            parse_list("There are 3 data pack(s) enabled: [vanilla (built-in)], [file/내 팩 (1).zip (world)], [A - B.zip]"),
            ["vanilla", "file/내 팩 (1).zip", "A - B.zip"]
        );
        assert!(parse_list("There are no more data packs available").is_empty());
        assert_eq!(quote("Johto-DP.zip").unwrap(), "Johto-DP.zip");
        assert_eq!(quote("file/a.zip").unwrap(), "\"file/a.zip\"");
        assert!(quote("a\nstop").is_none());
    }

    /// 실제 모드팩의 데이터팩: `DSE_PACKS=<서버 폴더> cargo test -p dse-core real_packs -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a real server folder"]
    fn real_packs() {
        let dir = PathBuf::from(std::env::var("DSE_PACKS").unwrap());
        for p in find(&dir, "world") {
            println!("{} required={} restart={} {:?} {:?}", p.id, p.required, p.needs_restart, p.description, p.switches);
        }
        if let Ok(b) = std::fs::read(dir.join("world/level.dat")) {
            let sel = read_selection(&b).unwrap();
            println!("{sel:?}");
            assert_eq!(unpack(&write_selection(&b, &sel).unwrap()).unwrap().len(), unpack(&b).unwrap().len());
        }
    }
}
