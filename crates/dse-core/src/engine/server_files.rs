//! 서버 설정 파일 편집기 (운영 로드맵 R2·R6)
//!
//! 플러그인·서버 설정(`plugins/…`, `config/…`, 서버 폴더 바로 아래 설정 파일) 가운데 **글자 파일만** 보여 주고 고친다.
//! Forge·NeoForge 모드의 서버 설정(`defaultconfigs/…` = 새 월드에 복사되는 기본값, `<월드>/serverconfig/…` = 지금
//! 월드의 값)도 다룬다. 월드 폴더의 다른 파일은 보이지 않는다.
//! - 비밀 파일(`*.pem`, `forwarding.secret` 등)과 네트워크 모드 서버의 전달 모드 설정(비밀값이 든다)은 목록에도 없다.
//! - `server.properties`는 서버 설정 화면이, `eula.txt`·권한·월드 파일은 다른 화면이 다룬다.
//! - 엔진이 맞추는 값(네트워크 전달 설정, 공유 DB 접속 등)은 바꿀 수 없고 비밀값은 가려서 보낸다 (`file_guards`).
//! - 저장하기 전 파일을 `file-edits/<시각>/<경로>`에 남기고(최근 30번), 다른 곳에서 바뀌었으면 저장하지 않는다.
//!   남긴 내용은 화면에서 비교하고 되돌릴 수 있다.
//! - yml·toml·json은 저장 전에 문법을 검사한다(틀리면 줄 번호를 알려 주고, 사람이 원하면 그래도 저장).
//! - 네트워크에서는 같은 수정을 다른 서버의 같은 파일에도 적용할 수 있다. 파일 전체를 복사하지 않고
//!   **바뀐 줄만** 옮긴다(서버마다 다른 줄, 예: LuckPerms `server:`는 그대로). 자리를 하나로 못 찾으면 건너뛴다.
//! - 배포 연결이 놓는 파일(enforce)은 다음 적용 때 덮일 수 있어 따로 표시한다.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    Engine,
    file_guards::{self, GuardedKey},
};
use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus, Principal,
    authz::{Access, authorize},
    backup::is_safe_relative,
    instance::SERVER_DIR,
    provision::{manifest, properties},
    util::{BackgroundPriority, now_rfc3339, write_atomic},
};

/// 고칠 수 있는 글자 파일의 확장자
const TEXT_EXTENSIONS: &[&str] = &["yml", "yaml", "json", "toml", "properties", "txt", "conf", "cfg", "ini", "json5", "hocon", "lang", "mcmeta"];
/// 다른 화면이 다루거나 손대면 안 되는 파일
const OTHER_SCREENS: &[&str] = &[
    "server.properties",
    "eula.txt",
    "ops.json",
    "whitelist.json",
    "allowlist.json",
    "permissions.json",
    "banned-players.json",
    "banned-ips.json",
    "usercache.json",
];
pub(super) const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_FILES: usize = 2000;
const MAX_DEPTH: usize = 6;
const HISTORY_DIR: &str = "file-edits";
const KEEP_HISTORY: usize = 30;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerFileEntry {
    /// 서버 폴더 기준 경로 (`/` 구분)
    pub path: String,
    pub size: u64,
    /// 연결한 배포가 놓은 파일 (다음 적용 때 덮일 수 있음)
    pub managed: bool,
}

/// 문법 문제 (줄은 1부터)
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyntaxProblem {
    pub line: usize,
    pub message: String,
}

/// 다른 서버에 같은 수정을 적용한 결과
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SiblingSave {
    pub instance_id: String,
    pub name: String,
    /// `applied`(적용), `unchanged`(이미 같음), `conflict`(바뀐 자리를 못 찾음), `invalid`(적용하면 문법이 깨짐), `missing`(파일 없음)
    pub result: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerFile {
    pub path: String,
    pub text: String,
    pub revision: String,
    pub managed: bool,
    /// 지금 내용의 문법 문제 (yml·toml·json)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<SyntaxProblem>,
    /// 저장할 때 다른 서버에도 적용했으면 그 결과
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<SiblingSave>,
    /// 엔진이 맞추는 값 (바꿀 수 없음, 비밀값은 가려서 보냄)
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub guarded: Vec<GuardedKey>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveServerFile {
    pub path: String,
    pub text: String,
    /// 읽었을 때의 `revision` (그 뒤 바뀌었으면 거부)
    pub revision: String,
    /// 문법 문제가 있어도 저장한다 (사람이 확인한 뒤)
    #[serde(default)]
    pub force: bool,
    /// 같은 네트워크의 이 서버들에도 바뀐 줄을 적용한다
    #[serde(default)]
    pub also_to: Vec<String>,
}

/// 같은 네트워크의 다른 서버에 있는 같은 파일
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSibling {
    pub instance_id: String,
    pub name: String,
    pub present: bool,
    /// 내용이 이 서버의 파일과 똑같다
    pub same: bool,
    pub running: bool,
    /// `paper`·`velocity` 등 (다시 불러오기 명령을 고르는 데 씀)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub software: Option<String>,
}

/// 저장하기 전에 남긴 내용 하나
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileVersion {
    pub version: String,
    /// 남긴 시각 (RFC 3339)
    pub at: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileVersionText {
    pub version: String,
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckServerFile {
    pub path: String,
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewServerFile {
    pub path: String,
}

/// 설정 파일을 찾는 폴더 아래인지: `plugins`(Paper가 만드는 `.paper-remapped` 제외), `config`,
/// Forge·NeoForge의 `defaultconfigs`와 `<월드>/serverconfig`
fn settings_area(path: &str) -> bool {
    let mut parts = path.split('/');
    match parts.next().unwrap_or("") {
        "plugins" => !path.starts_with("plugins/.paper-remapped"),
        "config" | "defaultconfigs" => true,
        _ => parts.next() == Some("serverconfig"),
    }
}

/// 목록에 보여도 되는 경로인지 (비밀·다른 화면·글자 파일 아님 제외)
pub(super) fn editable(path: &str) -> bool {
    if !is_safe_relative(path) || path.len() > 512 {
        return false;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    if manifest::is_secret_name(name)
        || name.starts_with('.')
        || OTHER_SCREENS.contains(&path)
        || manifest::PROXY_MOD_CONFIGS.iter().any(|c| path.eq_ignore_ascii_case(c))
    {
        return false;
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    if !TEXT_EXTENSIONS.contains(&ext.as_str()) {
        return false;
    }
    // 서버 폴더 바로 아래 파일과 설정 폴더 아래만 (월드·로그·라이브러리는 아니다)
    !path.contains('/') || settings_area(path)
}

/// yml·yaml·toml·json·mcmeta의 문법을 검사한다. 다른 형식은 검사하지 않는다.
pub fn check_syntax(path: &str, text: &str) -> Option<SyntaxProblem> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "yml" | "yaml" => saphyr_parser::Parser::new_from_str(text).find_map(Result::err).map(|e| SyntaxProblem {
            line: e.marker().line().max(1),
            message: e.info().to_owned(),
        }),
        "json" | "mcmeta" => serde_json::from_str::<serde_json::Value>(text)
            .err()
            .map(|e| SyntaxProblem { line: e.line().max(1), message: e.to_string() }),
        "toml" => toml::from_str::<toml::Table>(text).err().map(|e| SyntaxProblem {
            line: e.span().and_then(|s| text.get(..s.start)).map_or(1, |before| before.matches('\n').count() + 1),
            message: e.message().trim().to_owned(),
        }),
        _ => None,
    }
}

/// 줄 단위 비교·적용 (다른 서버에 같은 수정을 옮길 때)
mod patch {
    /// `old[start..start + len]`을 `lines`로 바꾼다
    #[derive(Debug, PartialEq, Eq)]
    pub struct Hunk {
        pub start: usize,
        pub len: usize,
        pub lines: Vec<String>,
    }

    /// 비교표가 이보다 크면 바뀐 부분 전체를 덩어리 하나로 본다
    const MAX_CELLS: usize = 1_000_000;

    pub fn hunks(old: &[&str], new: &[&str]) -> Vec<Hunk> {
        let pre = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let room = old.len().min(new.len()) - pre;
        let suf = old.iter().rev().zip(new.iter().rev()).take(room).take_while(|(a, b)| a == b).count();
        let a = &old[pre..old.len() - suf];
        let b = &new[pre..new.len() - suf];
        if a.is_empty() && b.is_empty() {
            return Vec::new();
        }
        if a.len().saturating_mul(b.len()) > MAX_CELLS {
            return vec![Hunk { start: pre, len: a.len(), lines: b.iter().map(|s| (*s).to_owned()).collect() }];
        }
        // 뒤에서부터 센 가장 긴 공통 줄 수
        let (n, m) = (a.len(), b.len());
        let w = m + 1;
        let mut t = vec![0u32; (n + 1) * w];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                t[i * w + j] = if a[i] == b[j] { t[(i + 1) * w + j + 1] + 1 } else { t[(i + 1) * w + j].max(t[i * w + j + 1]) };
            }
        }
        let mut out = Vec::new();
        let mut cur: Option<Hunk> = None;
        let (mut i, mut j) = (0, 0);
        while i < n || j < m {
            if i < n && j < m && a[i] == b[j] {
                out.extend(cur.take());
                i += 1;
                j += 1;
                continue;
            }
            let h = cur.get_or_insert_with(|| Hunk { start: pre + i, len: 0, lines: Vec::new() });
            if j < m && (i == n || t[i * w + j + 1] >= t[(i + 1) * w + j]) {
                h.lines.push(b[j].to_owned());
                j += 1;
            } else {
                h.len += 1;
                i += 1;
            }
        }
        out.extend(cur);
        out
    }

    /// 덩어리가 `target`의 어디에 오는지: 앞뒤 2줄 → 1줄 → 0줄 문맥으로 찾아 **딱 한 곳**일 때만
    fn locate(old: &[&str], h: &Hunk, target: &[&str], from: usize) -> Option<usize> {
        for ctx in [2usize, 1, 0] {
            let before = h.start.min(ctx);
            let after = (old.len() - h.start - h.len).min(ctx);
            let block = &old[h.start - before..h.start + h.len + after];
            if block.is_empty() {
                continue;
            }
            let mut found = (from.saturating_sub(before)..=target.len().saturating_sub(block.len()))
                .filter(|&k| k + before >= from && k + block.len() <= target.len() && target[k..k + block.len()] == *block);
            match (found.next(), found.next()) {
                (Some(k), None) => return Some(k + before),
                _ => continue,
            }
        }
        None
    }

    /// `old`에서 만든 덩어리를 `target`에 적용한다. 자리를 못 찾으면 `None`.
    pub fn apply(old: &[&str], hunks: &[Hunk], target: &[&str]) -> Option<Vec<String>> {
        let mut out = Vec::with_capacity(target.len());
        let mut pos = 0;
        for h in hunks {
            let at = locate(old, h, target, pos)?;
            out.extend(target[pos..at].iter().map(|s| (*s).to_owned()));
            out.extend(h.lines.iter().cloned());
            pos = at + h.len;
        }
        out.extend(target[pos..].iter().map(|s| (*s).to_owned()));
        Some(out)
    }
}

/// 줄바꿈을 `\n`으로
fn unix(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// 설정 파일 찾기. `skip`은 들여다보지 않을 폴더 이름(소문자)
struct Walk<'a> {
    skip: &'a [&'a str],
    found: Vec<(String, u64)>,
    /// 너무 많거나 읽지 못한 폴더가 있어 못 본 파일이 있을 수 있다
    partial: bool,
}

fn walk(root: &Path, rel: &str, depth: usize, out: &mut Walk) {
    if depth > MAX_DEPTH {
        return;
    }
    if out.found.len() >= MAX_FILES {
        out.partial = true;
        return;
    }
    let Ok(entries) = std::fs::read_dir(root.join(rel)) else {
        out.partial = true;
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let Ok(name) = e.file_name().into_string() else { continue };
        let path = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            let name = path.rsplit('/').next().unwrap_or(&path).to_ascii_lowercase();
            if out.skip.contains(&name.as_str()) {
                continue;
            }
            if settings_area(&path) {
                walk(root, &path, depth + 1, out);
            } else if rel.is_empty() && root.join(&path).join("serverconfig").is_dir() {
                // 월드 폴더는 serverconfig만 들여다본다
                walk(root, &format!("{path}/serverconfig"), depth + 2, out);
            }
        } else if editable(&path)
            && let Ok(meta) = e.metadata()
        {
            out.found.push((path, meta.len()));
        }
    }
}

/// 서버 폴더의 설정 파일과 크기 (1MB가 넘는 것도 들어 있다)
pub(super) fn settings(root: &Path) -> Vec<(String, u64)> {
    settings_without(root, &[]).0
}

/// `skip` 폴더를 뺀 설정 파일과, 못 본 파일이 있을 수 있는지
pub(super) fn settings_without(root: &Path, skip: &[&str]) -> (Vec<(String, u64)>, bool) {
    let mut w = Walk { skip, found: Vec::new(), partial: false };
    walk(root, "", 0, &mut w);
    (w.found, w.partial)
}

/// `file-edits/` 아래 오래된 기록을 지운다 (이름이 시각이라 정렬하면 오래된 것이 앞)
fn prune_history(dir: &Path) {
    let mut names: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    names.sort();
    while names.len() > KEEP_HISTORY {
        let old = names.remove(0);
        let _ = std::fs::remove_dir_all(old);
    }
}

/// `2026-12-01T02-11-22Z` → `2026-12-01T02:11:22Z`
fn version_time(version: &str) -> String {
    match version.split_once('T') {
        Some((date, time)) => format!("{date}T{}", time.replacen('-', ":", 2)),
        None => version.to_owned(),
    }
}

impl Engine {
    fn managed_paths(&self, id: &InstanceId) -> Vec<String> {
        self.manifest_state_paths(id)
    }

    fn server_file_path(&self, id: &InstanceId, path: &str) -> CoreResult<PathBuf> {
        if !editable(path) {
            return Err(CoreError::InvalidInput(format!("{path} is not a settings file that can be edited here")));
        }
        let full = self.instance_dir(id).join(SERVER_DIR).join(path);
        // 링크로 서버 폴더 밖을 가리키지 않게
        if std::fs::symlink_metadata(&full).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(CoreError::InvalidInput("links are not edited".into()));
        }
        Ok(full)
    }

    fn is_active(&self, id: &InstanceId) -> bool {
        self.runtimes
            .lock()
            .expect("runtimes lock")
            .get(id)
            .is_some_and(|r| matches!(r.status(), InstanceStatus::Running | InstanceStatus::Starting))
    }

    /// 고치기 전 내용을 남기고 쓴다 (`text`는 이미 그 파일의 줄바꿈)
    fn write_with_history(&self, id: &InstanceId, path: &str, full: &Path, before: &[u8], text: &str) -> CoreResult<()> {
        let history = self.instance_dir(id).join(HISTORY_DIR);
        let kept = history.join(now_rfc3339().replace(':', "-")).join(path);
        if let Some(parent) = kept.parent() {
            std::fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        std::fs::write(&kept, before).map_err(|e| CoreError::io(&kept, e))?;
        write_atomic(full, text.as_bytes()).map_err(|e| CoreError::io(full, e))?;
        let _low = BackgroundPriority::enter();
        prune_history(&history);
        Ok(())
    }

    pub fn server_files(&self, who: &Principal, id: &InstanceId) -> CoreResult<Vec<ServerFileEntry>> {
        authorize(who, Access::Admin)?;
        self.ensure_exists(id)?;
        let root = self.instance_dir(id).join(SERVER_DIR);
        let managed = self.managed_paths(id);
        Ok(settings(&root)
            .into_iter()
            .filter(|(_, size)| *size <= MAX_FILE_BYTES)
            .map(|(path, size)| ServerFileEntry { managed: managed.contains(&path), path, size })
            .collect())
    }

    pub fn server_file(&self, who: &Principal, id: &InstanceId, path: &str) -> CoreResult<ServerFile> {
        authorize(who, Access::Admin)?;
        self.ensure_exists(id)?;
        let full = self.server_file_path(id, path)?;
        let bytes = std::fs::read(&full).map_err(|e| CoreError::io(&full, e))?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(CoreError::InvalidInput("the file is larger than 1MB".into()));
        }
        let raw = String::from_utf8(bytes.clone()).map_err(|_| CoreError::InvalidInput("not a UTF-8 text file".into()))?;
        let guards = self.file_guards(id, path);
        let text = file_guards::mask(path, &raw, &guards);
        Ok(ServerFile {
            path: path.to_owned(),
            problem: check_syntax(path, &text),
            text,
            revision: properties::revision(&bytes),
            managed: self.managed_paths(id).iter().any(|p| p == path),
            others: Vec::new(),
            guarded: file_guards::describe(&guards),
        })
    }

    /// 고치는 중인 내용의 문법 검사 (저장하지 않음)
    pub fn check_server_file(&self, who: &Principal, id: &InstanceId, req: &CheckServerFile) -> CoreResult<Option<SyntaxProblem>> {
        authorize(who, Access::Admin)?;
        self.ensure_exists(id)?;
        if !editable(&req.path) {
            return Err(CoreError::InvalidInput(format!("{} is not a settings file that can be edited here", req.path)));
        }
        Ok(check_syntax(&req.path, &req.text))
    }

    /// 저장한다. 사람만 (설정 파일에는 비밀번호·권한이 들어 있을 수 있다).
    pub fn save_server_file(&self, who: &Principal, id: &InstanceId, req: SaveServerFile) -> CoreResult<ServerFile> {
        authorize(who, Access::Admin)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        self.ensure_exists(id)?;
        if req.text.len() as u64 > MAX_FILE_BYTES {
            return Err(CoreError::InvalidInput("the file is larger than 1MB".into()));
        }
        let full = self.server_file_path(id, &req.path)?;
        let current = std::fs::read(&full).map_err(|e| CoreError::io(&full, e))?;
        if properties::revision(&current) != req.revision {
            return Err(CoreError::Conflict("the file changed since it was opened; open it again".into()));
        }
        if !req.force
            && let Some(p) = check_syntax(&req.path, &req.text)
        {
            return Err(CoreError::InvalidInput(format!("syntax error on line {}: {}", p.line, p.message)));
        }
        // 다른 서버는 쓰기 전에 확인한다 (이 서버만 저장되고 끝나지 않게)
        if !req.also_to.is_empty() {
            let members = self.db_members(id)?;
            for raw in &req.also_to {
                let sid = InstanceId::parse(raw)?;
                if &sid == id || !members.contains(&sid) {
                    return Err(CoreError::InvalidInput(format!("{raw} is not another server of this network")));
                }
            }
        }
        let current_text = String::from_utf8_lossy(&current).into_owned();
        // 엔진이 맞추는 값은 그대로인지 보고, 가린 비밀값을 되돌려 넣는다
        let guards = self.file_guards(id, &req.path);
        let restored = file_guards::restore(&req.path, &unix(&current_text), &unix(&req.text), &guards)?;
        let text = properties::with_newlines_of(&restored, &current_text);
        self.write_with_history(id, &req.path, &full, &current, &text)?;
        let others = if req.also_to.is_empty() {
            Vec::new()
        } else {
            // 다른 서버에는 가린 내용끼리 비교한 바뀐 줄을 옮긴다 (서버마다 다른 비밀값은 그 서버 것을 쓴다)
            let shown = file_guards::mask(&req.path, &current_text, &guards);
            self.save_to_siblings(who, id, &req, &shown, &req.text)?
        };
        self.admin_log(
            who,
            id,
            "files.save",
            json!({ "path": req.path, "others": others.iter().filter(|o| o.result == "applied").map(|o| &o.name).collect::<Vec<_>>() }),
        );
        let mut file = self.server_file(who, id, &req.path)?;
        file.others = others;
        Ok(file)
    }

    /// 이 서버에서 바뀐 줄을 같은 네트워크의 다른 서버 파일에 옮긴다
    fn save_to_siblings(&self, who: &Principal, id: &InstanceId, req: &SaveServerFile, before: &str, after: &str) -> CoreResult<Vec<SiblingSave>> {
        let (old, new) = (unix(before), unix(after));
        let old_lines: Vec<&str> = old.split('\n').collect();
        let new_lines: Vec<&str> = new.split('\n').collect();
        let hunks = patch::hunks(&old_lines, &new_lines);
        let mut out = Vec::new();
        for raw in &req.also_to {
            let sid = InstanceId::parse(raw)?;
            let name = self.instances.read().expect("instances lock").get(&sid).map(|r| r.manifest.name.clone()).unwrap_or_default();
            let result = self.save_to_sibling(&sid, &req.path, &old, &old_lines, &new, &hunks, req.force)?;
            if result == "applied" {
                self.admin_log(who, &sid, "files.save", json!({ "path": req.path, "from": id.to_string() }));
            }
            out.push(SiblingSave { instance_id: sid.to_string(), name, result: result.into() });
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn save_to_sibling(
        &self,
        sid: &InstanceId,
        path: &str,
        old: &str,
        old_lines: &[&str],
        new: &str,
        hunks: &[patch::Hunk],
        force: bool,
    ) -> CoreResult<&'static str> {
        let full = self.server_file_path(sid, path)?;
        let Ok(bytes) = std::fs::read(&full) else { return Ok("missing") };
        let Ok(raw) = String::from_utf8(bytes.clone()) else { return Ok("conflict") };
        let guards = self.file_guards(sid, path);
        let theirs = unix(&file_guards::mask(path, &raw, &guards));
        if theirs == new {
            return Ok("unchanged");
        }
        let next = if theirs == old {
            new.to_owned()
        } else {
            let target: Vec<&str> = theirs.split('\n').collect();
            match patch::apply(old_lines, hunks, &target) {
                Some(lines) => lines.join("\n"),
                None => return Ok("conflict"),
            }
        };
        if !force && check_syntax(path, &next).is_some() {
            return Ok("invalid");
        }
        // 그 서버에서 엔진이 맞추는 값을 건드리면 옮기지 않는다
        let Ok(next) = file_guards::restore(path, &unix(&raw), &next, &guards) else { return Ok("conflict") };
        let text = properties::with_newlines_of(&next, &raw);
        self.write_with_history(sid, path, &full, &bytes, &text)?;
        Ok("applied")
    }

    /// 같은 네트워크의 다른 서버에 같은 파일이 있는지
    pub fn server_file_siblings(&self, who: &Principal, id: &InstanceId, path: &str) -> CoreResult<Vec<FileSibling>> {
        authorize(who, Access::Admin)?;
        self.ensure_exists(id)?;
        let shown = |sid: &InstanceId| -> CoreResult<Option<String>> {
            let guards = self.file_guards(sid, path);
            Ok(std::fs::read(self.server_file_path(sid, path)?)
                .map(|b| unix(&file_guards::mask(path, &String::from_utf8_lossy(&b), &guards)))
                .ok())
        };
        let mine = shown(id)?;
        let mut out = Vec::new();
        for sid in self.db_members(id)? {
            if &sid == id {
                continue;
            }
            let (name, software) = {
                let instances = self.instances.read().expect("instances lock");
                let Some(r) = instances.get(&sid) else { continue };
                (r.manifest.name.clone(), r.manifest.source.software.map(|s| format!("{s:?}").to_ascii_lowercase()))
            };
            let theirs = shown(&sid)?;
            out.push(FileSibling {
                instance_id: sid.to_string(),
                name,
                present: theirs.is_some(),
                same: theirs.is_some() && theirs == mine,
                running: self.is_active(&sid),
                software,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// 이 파일을 저장하기 전에 남긴 내용들 (최근 것 먼저)
    pub fn server_file_history(&self, who: &Principal, id: &InstanceId, path: &str) -> CoreResult<Vec<FileVersion>> {
        authorize(who, Access::Admin)?;
        self.ensure_exists(id)?;
        if !editable(path) {
            return Err(CoreError::InvalidInput(format!("{path} is not a settings file that can be edited here")));
        }
        let history = self.instance_dir(id).join(HISTORY_DIR);
        let mut out: Vec<FileVersion> = std::fs::read_dir(&history)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let version = e.file_name().into_string().ok()?;
                let meta = std::fs::metadata(e.path().join(path)).ok()?;
                meta.is_file().then(|| FileVersion { at: version_time(&version), version, size: meta.len() })
            })
            .collect();
        out.sort_by(|a, b| b.version.cmp(&a.version));
        Ok(out)
    }

    pub fn server_file_version(&self, who: &Principal, id: &InstanceId, path: &str, version: &str) -> CoreResult<FileVersionText> {
        authorize(who, Access::Admin)?;
        self.ensure_exists(id)?;
        if !editable(path) || version.is_empty() || version.contains(['/', '\\']) || version.starts_with('.') {
            return Err(CoreError::InvalidInput("unknown version".into()));
        }
        let full = self.instance_dir(id).join(HISTORY_DIR).join(version).join(path);
        let bytes = std::fs::read(&full).map_err(|e| CoreError::io(&full, e))?;
        // 지난 내용에도 비밀값이 있으니 지금처럼 가린다
        let guards = self.file_guards(id, path);
        Ok(FileVersionText { version: version.to_owned(), text: file_guards::mask(path, &String::from_utf8_lossy(&bytes), &guards) })
    }

    /// 빈 설정 파일을 만든다 (플러그인이 스스로 만들지 않는 파일). 사람만.
    pub fn create_server_file(&self, who: &Principal, id: &InstanceId, req: NewServerFile) -> CoreResult<ServerFile> {
        authorize(who, Access::Admin)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        self.ensure_exists(id)?;
        let path = req.path.trim().trim_start_matches('/').replace('\\', "/");
        let full = self.server_file_path(id, &path)?;
        if full.exists() {
            return Err(CoreError::Conflict(format!("{path} already exists")));
        }
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        write_atomic(&full, b"").map_err(|e| CoreError::io(&full, e))?;
        self.admin_log(who, id, "files.create", json!({ "path": path }));
        self.server_file(who, id, &path)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{
        DataRoot, DataRootMode,
        instance::{INSTANCE_FILE, InstanceManifest, ServerKind, Source, SourceType},
    };

    #[test]
    fn saves_with_a_revision_check_and_keeps_the_old_text() {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        root.ensure_layout().unwrap();
        let source = Source { source_type: SourceType::Vanilla, channel: None, version: None, software: None, build: None };
        let m = InstanceManifest::new("t", ServerKind::Java, source).unwrap();
        let dir = root.instances_dir().join(m.id.as_str());
        let server = dir.join(SERVER_DIR);
        std::fs::create_dir_all(server.join("plugins/Shop")).unwrap();
        m.save(&dir.join(INSTANCE_FILE)).unwrap();
        std::fs::write(server.join("plugins/Shop/config.yml"), "price: 1\r\n").unwrap();
        std::fs::write(server.join("plugins/Shop/key.pem"), "secret").unwrap();
        let engine = Arc::new(Engine::open(root).unwrap());
        let who = Principal::LocalUi;

        let list = engine.server_files(&who, &m.id).unwrap();
        assert_eq!(list.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["plugins/Shop/config.yml"]);
        let file = engine.server_file(&who, &m.id, "plugins/Shop/config.yml").unwrap();
        let saved = engine
            .save_server_file(&who, &m.id, SaveServerFile { path: file.path.clone(), text: "price: 2\n".into(), revision: file.revision.clone(), ..Default::default() })
            .unwrap();
        // the file's own line endings are kept
        assert_eq!(saved.text, "price: 2\r\n");
        // an old revision is refused, and the old text was kept
        let stale = SaveServerFile { path: file.path.clone(), text: "price: 3\n".into(), revision: file.revision, ..Default::default() };
        assert!(matches!(engine.save_server_file(&who, &m.id, stale), Err(CoreError::Conflict(_))));
        let kept: Vec<_> = std::fs::read_dir(dir.join(HISTORY_DIR)).unwrap().collect();
        assert_eq!(kept.len(), 1);
        assert!(engine.server_file(&who, &m.id, "plugins/Shop/key.pem").is_err());
        let agent = Principal::Agent { token_id: "t".into() };
        let req = SaveServerFile { path: saved.path, text: "x".into(), revision: saved.revision, ..Default::default() };
        assert!(engine.save_server_file(&agent, &m.id, req).is_err());
    }

    #[test]
    fn mod_server_config_folders_are_listed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for (path, text) in [
            ("defaultconfigs/create-server.toml", "a = 1
"),
            ("world/serverconfig/forge-server.toml", "b = 2
"),
            ("world/level.dat", "x"),
            ("world/data/raids.json", "{}"),
            ("config/sodium.json", "{}"),
            ("mods/a.jar", "x"),
        ] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), text).unwrap();
        }
        let found = settings(root);
        let paths: Vec<_> = found.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths, ["config/sodium.json", "defaultconfigs/create-server.toml", "world/serverconfig/forge-server.toml"]);
    }

    #[test]
    fn only_settings_text_files_are_editable() {
        for ok in [
            "bukkit.yml",
            "plugins/LuckPerms/config.yml",
            "config/paper-world-defaults.yml",
            "plugins/Shop/shops.json",
            "velocity.toml",
            "config/paper-global.yml",
            "defaultconfigs/create-server.toml",
            "world/serverconfig/forge-server.toml",
            "survival/serverconfig/sub/x.toml",
        ] {
            assert!(editable(ok), "{ok}");
        }
        for no in [
            "server.properties",
            "eula.txt",
            "ops.json",
            "forwarding.secret",
            "plugins/floodgate/key.pem",
            "plugins/a.jar",
            "world/level.dat",
            "logs/latest.log",
            "plugins/../server.properties",
            "plugins/.paper-remapped/x.yml",
            ".env",
            "world/data/raids.json",
            "world/serverconfig.toml",
            "mods/a.toml",
            "libraries/x.json",
            "config/FabricProxy-Lite.toml",
            "config/proxy-compatible-forge.toml",
        ] {
            assert!(!editable(no), "{no}");
        }
    }

    #[test]
    fn a_network_edit_reaches_the_other_servers() {
        use crate::instance::{NetworkMember, NetworkRole};
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        root.ensure_layout().unwrap();
        let file = "plugins/LuckPerms/config.yml";
        let mut ids = Vec::new();
        for (name, body) in [("lobby", "server: lobby\nstorage: h2\n"), ("survival", "server: survival\nstorage: h2\n"), ("solo", "storage: h2\n")] {
            let source = Source { source_type: SourceType::Vanilla, channel: None, version: None, software: None, build: None };
            let mut m = InstanceManifest::new(name, ServerKind::Java, source).unwrap();
            if name != "solo" {
                m.network = Some(NetworkMember { id: "NET".into(), name: "net".into(), role: NetworkRole::Server, key: Some(name.into()) });
            }
            let dir = root.instances_dir().join(m.id.as_str());
            std::fs::create_dir_all(dir.join(SERVER_DIR).join("plugins/LuckPerms")).unwrap();
            m.save(&dir.join(INSTANCE_FILE)).unwrap();
            std::fs::write(dir.join(SERVER_DIR).join(file), body).unwrap();
            ids.push(m.id);
        }
        let engine = Arc::new(Engine::open(root).unwrap());
        let who = Principal::LocalUi;
        let siblings = engine.server_file_siblings(&who, &ids[0], file).unwrap();
        assert_eq!(siblings.len(), 1);
        assert!(siblings[0].present && !siblings[0].same);

        let opened = engine.server_file(&who, &ids[0], file).unwrap();
        let req = SaveServerFile {
            path: file.into(),
            text: "server: lobby\nstorage: mariadb\n".into(),
            revision: opened.revision,
            also_to: vec![ids[1].to_string()],
            ..Default::default()
        };
        let saved = engine.save_server_file(&who, &ids[0], req).unwrap();
        assert_eq!(saved.others[0].result, "applied");
        assert_eq!(engine.server_file(&who, &ids[1], file).unwrap().text, "server: survival\nstorage: mariadb\n");
        assert_eq!(engine.server_file_history(&who, &ids[1], file).unwrap().len(), 1);

        // a server outside the network is refused, and broken syntax is refused unless forced
        let opened = engine.server_file(&who, &ids[0], file).unwrap();
        let outside = SaveServerFile { path: file.into(), text: "a: 1\n".into(), revision: opened.revision.clone(), also_to: vec![ids[2].to_string()], ..Default::default() };
        assert!(engine.save_server_file(&who, &ids[0], outside).is_err());
        let broken = SaveServerFile { path: file.into(), text: "a: [1\n".into(), revision: opened.revision.clone(), ..Default::default() };
        assert!(matches!(engine.save_server_file(&who, &ids[0], broken), Err(CoreError::InvalidInput(_))));
        let forced = SaveServerFile { path: file.into(), text: "a: [1\n".into(), revision: opened.revision, force: true, ..Default::default() };
        assert!(engine.save_server_file(&who, &ids[0], forced).unwrap().problem.is_some());
        let versions = engine.server_file_history(&who, &ids[0], file).unwrap();
        let old = engine.server_file_version(&who, &ids[0], file, &versions[0].version).unwrap();
        assert_eq!(old.text, "server: lobby\nstorage: mariadb\n");
        assert!(engine.server_file_version(&who, &ids[0], file, "../x").is_err());

        let made = engine.create_server_file(&who, &ids[2], NewServerFile { path: "plugins/Shop/shops.yml".into() }).unwrap();
        assert_eq!(made.text, "");
        assert!(engine.create_server_file(&who, &ids[2], NewServerFile { path: "plugins/Shop/shops.yml".into() }).is_err());
        assert!(engine.create_server_file(&who, &ids[2], NewServerFile { path: "world/x.yml".into() }).is_err());
    }

    #[test]
    fn engine_values_stay_and_secrets_are_hidden() {
        use crate::instance::{NetworkMember, NetworkRole};
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        root.ensure_layout().unwrap();
        let file = "config/paper-global.yml";
        let body = |secret: &str| format!("proxies:
  velocity:
    enabled: true
    online-mode: true
    secret: '{secret}'
chunk-loading: 4
");
        let mut ids = Vec::new();
        for (name, secret) in [("lobby", "s-lobby"), ("survival", "s-survival")] {
            let source = Source { source_type: SourceType::Vanilla, channel: None, version: None, software: None, build: None };
            let mut m = InstanceManifest::new(name, ServerKind::Java, source).unwrap();
            m.network = Some(NetworkMember { id: "NET".into(), name: "net".into(), role: NetworkRole::Server, key: Some(name.into()) });
            let dir = root.instances_dir().join(m.id.as_str());
            std::fs::create_dir_all(dir.join(SERVER_DIR).join("config")).unwrap();
            m.save(&dir.join(INSTANCE_FILE)).unwrap();
            std::fs::write(dir.join(SERVER_DIR).join(file), body(secret)).unwrap();
            ids.push(m.id);
        }
        let engine = Arc::new(Engine::open(root).unwrap());
        let who = Principal::LocalUi;
        let disk = |i: usize| std::fs::read_to_string(engine.instance_dir(&ids[i]).join(SERVER_DIR).join(file)).unwrap();

        let opened = engine.server_file(&who, &ids[0], file).unwrap();
        assert!(!opened.text.contains("s-lobby") && opened.text.contains(file_guards::MASK));
        assert!(opened.guarded.iter().any(|g| g.key == "proxies.velocity.secret" && g.secret));
        assert!(engine.server_file_siblings(&who, &ids[0], file).unwrap()[0].same);

        // turning the proxy link off is refused
        let off = SaveServerFile { path: file.into(), text: opened.text.replace("enabled: true", "enabled: false"), revision: opened.revision.clone(), ..Default::default() };
        assert!(matches!(engine.save_server_file(&who, &ids[0], off), Err(CoreError::InvalidInput(_))));

        // other lines save, each server keeps its own secret and line endings
        let req = SaveServerFile {
            path: file.into(),
            text: opened.text.replace("chunk-loading: 4", "chunk-loading: 8"),
            revision: opened.revision,
            also_to: vec![ids[1].to_string()],
            ..Default::default()
        };
        let saved = engine.save_server_file(&who, &ids[0], req).unwrap();
        assert_eq!(saved.others[0].result, "applied");
        assert_eq!(disk(0), body("s-lobby").replace("chunk-loading: 4", "chunk-loading: 8"));
        assert_eq!(disk(1), body("s-survival").replace("chunk-loading: 4", "chunk-loading: 8"));
        let versions = engine.server_file_history(&who, &ids[1], file).unwrap();
        assert!(!engine.server_file_version(&who, &ids[1], file, &versions[0].version).unwrap().text.contains("s-survival"));
    }

    #[test]
    fn syntax_problems_name_the_line() {
        assert_eq!(check_syntax("a.yml", "a: 1\nb:\n  c: 2\n"), None);
        assert!(check_syntax("a.yml", "a: 1\nb: [1, 2\nc: 3\n").is_some_and(|p| p.line > 1));
        assert!(check_syntax("a.yml", "a:\n\tb: 1\n").is_some());
        assert_eq!(check_syntax("a.json", "{\n  \"a\": 1,\n}\n").map(|p| p.line), Some(3));
        assert_eq!(check_syntax("a.toml", "a = 1\nb = \n").map(|p| p.line), Some(2));
        assert_eq!(check_syntax("a.toml", "\u{feff}a = 1\n"), None);
        // formats without a checker pass
        assert_eq!(check_syntax("a.conf", "{{{"), None);
    }

    #[test]
    fn moves_only_the_changed_lines_to_another_server() {
        let split = |s: &'static str| s.split('\n').collect::<Vec<_>>();
        let old = split("server: lobby\nstorage: h2\nport: 1\nsync: false\n");
        let new = split("server: lobby\nstorage: mariadb\nport: 1\nsync: true\n");
        let h = patch::hunks(&old, &new);
        assert_eq!(h.len(), 2);
        let other = split("server: survival\nstorage: h2\nport: 1\nsync: false\n");
        assert_eq!(patch::apply(&old, &h, &other).unwrap().join("\n"), "server: survival\nstorage: mariadb\nport: 1\nsync: true\n");
        // the changed line is gone on the other server: refuse instead of guessing
        assert!(patch::apply(&old, &h, &split("server: survival\nport: 1\n")).is_none());
        // a line that appears twice without telling context is ambiguous
        let (o, n) = (vec!["enabled: false"], vec!["enabled: true"]);
        let t = vec!["a:", "enabled: false", "b:", "enabled: false"];
        assert!(patch::apply(&o, &patch::hunks(&o, &n), &t).is_none());
    }
}
