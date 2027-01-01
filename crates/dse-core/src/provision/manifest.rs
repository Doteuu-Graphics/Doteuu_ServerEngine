//! 배포 명세 읽기·검사·계획 (M7). 명세: docs/specs/M7_MANIFEST.md, Core MANIFEST_V1 §2–§5·§7.7
//!
//! 네트워크·디스크를 바꾸지 않는 부분만 둔다. 받기·바꾸기는 `engine::publisher`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{CoreError, CoreResult, instance::JavaSoftware};

/// 명세 파일 한도 (MANIFEST_V1 §2.1)
pub const MAX_MANIFEST: u64 = 16 * 1024 * 1024;
/// distribution.json 한도
pub const MAX_DISTRIBUTION: u64 = 1024 * 1024;
/// 파일 하나 한도
pub const MAX_FILE: u64 = dot_manifest::MAX_FILE;
/// 묶음을 푼 전체 크기 기본 한도 (§3.2)
pub const MAX_UNPACKED: u64 = dot_manifest::MAX_UNPACKED;
/// 상태 기록에서 묶음 폴더를 표시하는 앞말
pub const ARCHIVE_MARK: &str = "archive:";

fn bad(msg: impl Into<String>) -> CoreError {
    CoreError::InvalidInput(msg.into())
}

/// 크기·해시가 붙은 참조 (§7.3)
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    pub url: String,
    pub size: u64,
    pub sha256: Option<String>,
    pub sha512: Option<String>,
}

impl Reference {
    /// 상태 기록·캐시 이름에 쓰는 대표 해시 (`sha256:…` 또는 `sha512:…`)
    pub fn key(&self) -> String {
        match (&self.sha256, &self.sha512) {
            (Some(h), _) => format!("sha256:{h}"),
            (None, Some(h)) => format!("sha512:{h}"),
            (None, None) => String::new(),
        }
    }
    /// 받은 바이트가 크기·해시 모두 맞는지 (§2.6: 있는 것은 모두)
    pub fn matches(&self, bytes: &[u8]) -> bool {
        bytes.len() as u64 == self.size
            && self.sha256.as_ref().is_none_or(|h| {
                hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref()) == *h
            })
            && self.sha512.as_ref().is_none_or(|h| {
                hex(ring::digest::digest(&ring::digest::SHA512, bytes).as_ref()) == *h
            })
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_ok(v: &str, len: usize) -> bool {
    v.len() == len
        && v.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// §2.6 해시 객체 → (sha256, sha512). 둘 중 하나는 반드시.
fn hashes(v: &Value, where_: &str) -> CoreResult<(Option<String>, Option<String>)> {
    let s256 = v["sha256"].as_str().map(str::to_owned);
    let s512 = v["sha512"].as_str().map(str::to_owned);
    if s256.as_deref().is_some_and(|h| !hex_ok(h, 64))
        || s512.as_deref().is_some_and(|h| !hex_ok(h, 128))
    {
        return Err(bad(format!("{where_}: bad hash")));
    }
    if s256.is_none() && s512.is_none() {
        return Err(bad(format!("{where_}: sha256 or sha512 is required")));
    }
    Ok((s256, s512))
}

/// §2.8: https 절대 주소이거나, `..` 없는 상대 주소(기준 파일 위치로 푼다)
pub fn resolve_url(base: &Url, value: &str) -> CoreResult<Url> {
    if value.contains(char::is_whitespace) || value.starts_with("//") {
        return Err(bad(format!("bad address {value:?}")));
    }
    let url = match Url::parse(value) {
        Ok(u) => u,
        Err(_) => {
            if value.split(['/', '?', '#']).any(|seg| seg == "..") {
                return Err(bad(format!("relative address with '..': {value}")));
            }
            base.join(value)
                .map_err(|e| bad(format!("bad address {value:?}: {e}")))?
        }
    };
    if url.scheme() != "https" {
        return Err(bad(format!("only https addresses are allowed: {url}")));
    }
    Ok(url)
}

fn reference(v: &Value, base: &Url, where_: &str) -> CoreResult<Reference> {
    let url = v["url"]
        .as_str()
        .ok_or_else(|| bad(format!("{where_}: url is missing")))?;
    let size = v["size"]
        .as_u64()
        .ok_or_else(|| bad(format!("{where_}: size is missing")))?;
    let (sha256, sha512) = hashes(&v["hashes"], where_)?;
    Ok(Reference {
        url: resolve_url(base, url)?.to_string(),
        size,
        sha256,
        sha512,
    })
}

// ---------------------------------------------------------------- distribution

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DistServer {
    pub id: String,
    pub name: String,
    pub edition: String,
    pub default_channel: Option<String>,
    pub channels: Vec<DistChannel>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DistChannel {
    pub id: String,
    pub name: String,
    /// 단일 서버의 서버 명세
    pub server_manifest: Option<Reference>,
    /// 네트워크 대상 (C-6)
    pub targets: Vec<DistTarget>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DistTarget {
    pub id: String,
    pub name: String,
    pub role: Option<String>,
    pub server_manifest: Reference,
}

/// distribution.json에서 서버 명세가 있는 것만 읽는다 (MANIFEST_V1 §7, C-6)
pub fn parse_distribution(bytes: &[u8], base: &Url) -> CoreResult<Vec<DistServer>> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let v: Value =
        serde_json::from_slice(bytes).map_err(|e| bad(format!("distribution.json: {e}")))?;
    if v["format"] != "dot.distribution" {
        return Err(bad("not a dot. distribution file"));
    }
    if v["schemaVersion"].as_u64().is_none_or(|s| s > 1) {
        return Err(bad("this distribution needs a newer Doteuu Server Engine"));
    }
    let mut out = Vec::new();
    for s in v["servers"].as_array().into_iter().flatten() {
        let Some(id) = s["id"].as_str() else { continue };
        let mut channels = Vec::new();
        for c in s["channels"].as_array().into_iter().flatten() {
            let Some(cid) = c["id"].as_str() else {
                continue;
            };
            let where_ = format!("{id}/{cid}");
            let server_manifest = match c.get("serverManifest") {
                Some(r) => Some(reference(r, base, &where_)?),
                None => None,
            };
            let mut targets = Vec::new();
            for t in c["targets"].as_array().into_iter().flatten() {
                let Some(tid) = t["id"].as_str() else {
                    continue;
                };
                targets.push(DistTarget {
                    id: tid.to_owned(),
                    name: t["name"].as_str().unwrap_or(tid).to_owned(),
                    role: t["role"].as_str().map(str::to_owned),
                    server_manifest: reference(
                        &t["serverManifest"],
                        base,
                        &format!("{where_}/{tid}"),
                    )?,
                });
            }
            if server_manifest.is_some() && !targets.is_empty() {
                return Err(bad(format!(
                    "{where_}: serverManifest and targets together"
                )));
            }
            channels.push(DistChannel {
                id: cid.to_owned(),
                name: c["name"].as_str().unwrap_or(cid).to_owned(),
                server_manifest,
                targets,
            });
        }
        out.push(DistServer {
            id: id.to_owned(),
            name: s["name"].as_str().unwrap_or(id).to_owned(),
            edition: s["edition"].as_str().unwrap_or("java").to_owned(),
            default_channel: s["defaultChannel"].as_str().map(str::to_owned),
            channels,
        });
    }
    Ok(out)
}

/// 연결 설정으로 서버 명세 참조를 찾는다
pub fn find_server_manifest(
    servers: &[DistServer],
    server: &str,
    target: Option<&str>,
    channel: Option<&str>,
) -> CoreResult<Reference> {
    let s = servers
        .iter()
        .find(|s| s.id == server)
        .ok_or_else(|| bad(format!("server {server} is not in this distribution")))?;
    let wanted = channel.or(s.default_channel.as_deref());
    let c = match wanted {
        Some(w) => s
            .channels
            .iter()
            .find(|c| c.id == w)
            .ok_or_else(|| bad(format!("channel {w} is not in server {server}")))?,
        None => s
            .channels
            .first()
            .ok_or_else(|| bad(format!("server {server} has no channel")))?,
    };
    match (target, &c.server_manifest) {
        (None, Some(r)) => Ok(r.clone()),
        (Some(t), _) => c
            .targets
            .iter()
            .find(|x| x.id == t)
            .map(|x| x.server_manifest.clone())
            .ok_or_else(|| bad(format!("target {t} is not in {server}/{}", c.id))),
        (None, None) if !c.targets.is_empty() => Err(bad(format!(
            "{server} is a network: choose which server this is"
        ))),
        (None, None) => Err(bad(format!("{server}/{} has no server manifest", c.id))),
    }
}

// ---------------------------------------------------------------- server manifest

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncPolicy {
    Enforce,
    Initial,
    /// 명세의 파일이 지난번에 놓은 것과 다를 때만 놓는다 (모드팩 설정, C-9)
    Update,
}

/// 원본 주소에 있는 ZIP (§2.9). 파일 항목이 그 안의 파일을 가리킨다.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceArchive {
    pub id: String,
    pub reference: Reference,
    pub sources: Vec<String>,
}

/// 명세 하나가 쓸 수 있는 원본 ZIP 수 (§2.9)
const MAX_ARCHIVES: usize = 16;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub path: String,
    pub archive: bool,
    pub reference: Reference,
    /// 차례로 시도할 주소 (첫 것이 `reference.url`). `inside`만 있으면 그 ZIP의 주소다
    pub sources: Vec<String>,
    /// 원본 ZIP의 id와 그 안의 파일 이름 (§2.9)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inside: Option<(String, String)>,
    /// 파일 자체의 주소도 있는지
    #[serde(skip)]
    pub direct: bool,
    pub sync: SyncPolicy,
    pub unpacked_size: Option<u64>,
    pub name: Option<String>,
    /// `meta.version`: shown as "v1 → v2" (Core E-017)
    pub version: Option<String>,
    /// `origin.projectId`: the same project under another file name is an update
    pub project: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerManifest {
    pub id: String,
    pub version: String,
    pub minecraft_version: String,
    pub software: Option<String>,
    /// 모드 로더 (`fabric`·`forge`·`neoforge`, 판) — §5.1 `loader`, `software: fabric`도 여기에 들어온다
    pub loader: Option<(String, Option<String>)>,
    pub files: Vec<FileEntry>,
    pub archives: Vec<SourceArchive>,
    pub managed: Vec<String>,
    pub protected: Vec<String>,
    /// Bedrock 팩 (§5.2)
    pub bedrock: Option<BedrockSettings>,
}

/// Bedrock 팩 종류 (§5.2)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackKind {
    Behavior,
    Resource,
}

impl PackKind {
    /// 서버 맨 위의 팩 폴더
    pub fn folder(self) -> &'static str {
        match self {
            PackKind::Behavior => "behavior_packs",
            PackKind::Resource => "resource_packs",
        }
    }
    /// 월드에서 팩을 켜는 목록 파일
    pub fn world_file(self) -> &'static str {
        match self {
            PackKind::Behavior => "world_behavior_packs.json",
            PackKind::Resource => "world_resource_packs.json",
        }
    }
}

/// 명세의 팩 하나 (§5.2)
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BedrockPack {
    pub kind: PackKind,
    /// 소문자 UUID (`header.uuid`)
    pub uuid: String,
    /// 있으면 `header.version`과 같아야 한다
    pub version: Option<[u64; 3]>,
    /// 팩 폴더 (`behavior_packs/<이름>` 또는 `resource_packs/<이름>`)
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BedrockSettings {
    pub packs: Vec<BedrockPack>,
    /// 있으면 `server.properties`의 `texturepack-required`
    pub require_client_packs: Option<bool>,
}

// 경로·패턴·예약 경로·묶음 규칙은 Doteuu_Core `dot-manifest` (퍼블리셔·런처와 같은 규칙)

/// §2.4 (`wildcards`면 §2.5 패턴의 `*`를 허용)
pub fn check_path(path: &str, wildcards: bool) -> Result<(), String> {
    dot_manifest::check_path(path, wildcards).map_err(|e| e.to_string())
}

/// §2.5: `*`(한 조각 안), `**`(여러 조각), 폴더 이름은 그 아래 전체. 대소문자 무시.
pub use dot_manifest::pattern_matches;

/// 비밀 파일 이름인지 (`*.pem`, `forwarding.secret` 등)
pub fn is_secret_name(name: &str) -> bool {
    dot_manifest::is_secret(name)
}

/// 네트워크 모드 서버의 전달 모드 설정 (전달 비밀값이 들어 있고 엔진이 맞춘다)
pub const PROXY_MOD_CONFIGS: [&str; 2] = ["config/FabricProxy-Lite.toml", "config/proxy-compatible-forge.toml"];

/// §5.3 예약 경로 + 엔진 자신의 예약 (명세로 쓸 수 없는 곳이면 이유)
pub fn reserved(path: &str, software: JavaSoftware) -> Option<&'static str> {
    if PROXY_MOD_CONFIGS.iter().any(|c| path.eq_ignore_ascii_case(c)) {
        return Some("the proxy forwarding settings hold a secret and are managed by the engine");
    }
    dot_manifest::server_reserved(path, software == JavaSoftware::Velocity).map(dot_manifest::Reserved::message)
}

/// 관리 폴더 안이어도 치우지 않는 파일: 명세로 쓸 수 없는 곳(엔진·서버가 관리하는 설정, 비밀 파일)
fn never_removed(rel: &str) -> bool {
    reserved(rel, JavaSoftware::Paper).is_some() || reserved(rel, JavaSoftware::Velocity).is_some() || bedrock_reserved(rel).is_some()
}

/// 명세를 적용할 서버
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Java(JavaSoftware),
    Bedrock,
}

impl From<JavaSoftware> for Target {
    fn from(software: JavaSoftware) -> Self {
        Target::Java(software)
    }
}

/// Bedrock 공식 서버 묶음에 든 프로그램·팩·데이터. 엔진의 서버 업데이트가 통째로 바꾸므로 명세로 쓸 수 없다.
/// (`*`가 든 것은 경로의 앞 두 조각에 맞춘다)
const BEDROCK_OFFICIAL: &[&str] = &[
    "behavior_packs/vanilla*",
    "behavior_packs/chemistry*",
    "behavior_packs/experimental*",
    "behavior_packs/editor",
    "behavior_packs/server_*",
    "resource_packs/vanilla*",
    "resource_packs/chemistry*",
    "resource_packs/experimental*",
    "resource_packs/editor",
    "definitions",
    "config/default",
    "data",
    "packetlimitconfig.json",
    "profanity_filter.wlist",
];

/// Bedrock 서버 명세의 예약 경로 (§5.3 + 엔진 자신의 예약). 명세로 쓸 수 없는 곳이면 이유.
pub fn bedrock_reserved(path: &str) -> Option<&'static str> {
    let head: String = path.splitn(3, '/').take(2).collect::<Vec<_>>().join("/");
    let any = |list: &[&str]| list.iter().any(|p| pattern_matches(p, path) || pattern_matches(p, &head));
    if is_secret_name(path.rsplit('/').next().unwrap_or(path)) {
        return Some("secret files are never carried by a manifest");
    }
    if pattern_matches("server.properties", path) {
        return Some("server.properties is managed by the engine");
    }
    if any(&["bedrock_server", "bedrock_server.exe", "*.dll", "bedrock_server_how_to.html", "release-notes.txt"]) {
        return Some("server programs come from official sources");
    }
    if ["behavior_packs", "resource_packs"].iter().any(|d| path.eq_ignore_ascii_case(d)) || any(BEDROCK_OFFICIAL) {
        return Some("files of the official server are replaced by engine updates");
    }
    if any(&["worlds", "allowlist.json", "permissions.json"]) {
        return Some("worlds and permissions are managed by people");
    }
    if any(&["behavior_packs/dse_collector", "dse-*"]) {
        return Some("managed by the engine or the server itself");
    }
    None
}

/// `1.0.0` 또는 `[1, 0, 0]`
fn pack_version(v: &Value) -> Option<[u64; 3]> {
    let parts: Vec<u64> = match v {
        Value::String(s) => s.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?,
        Value::Array(a) => a.iter().map(Value::as_u64).collect::<Option<_>>()?,
        _ => return None,
    };
    parts.try_into().ok()
}

fn is_uuid(s: &str) -> bool {
    let groups: Vec<&str> = s.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(g, n)| g.len() == n && g.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// §5.2 `bedrock` — 팩마다 같은 경로의 `archive` 파일 항목이 있어야 한다
fn parse_bedrock(v: &Value, files: &[FileEntry]) -> CoreResult<BedrockSettings> {
    let mut packs: Vec<BedrockPack> = Vec::new();
    for p in v["packs"].as_array().into_iter().flatten() {
        let kind = match p["type"].as_str() {
            Some("behavior") => PackKind::Behavior,
            Some("resource") => PackKind::Resource,
            other => return Err(bad(format!("unknown pack type {}", other.unwrap_or("(none)")))),
        };
        let path = p["path"].as_str().ok_or_else(|| bad("pack without path"))?.to_owned();
        let uuid = p["uuid"].as_str().unwrap_or("").to_ascii_lowercase();
        if !is_uuid(&uuid) {
            return Err(bad(format!("{path}: pack uuid is not a UUID")));
        }
        let version = match &p["version"] {
            Value::Null => None,
            v => Some(pack_version(v).ok_or_else(|| bad(format!("{path}: pack version must look like 1.0.0")))?),
        };
        let in_folder = path
            .split_once('/')
            .is_some_and(|(top, name)| top == kind.folder() && !name.is_empty() && !name.contains('/'));
        if !in_folder {
            return Err(bad(format!("{path}: a {} pack goes in {}/<name>", p["type"].as_str().unwrap_or(""), kind.folder())));
        }
        if !files.iter().any(|f| f.archive && f.path.eq_ignore_ascii_case(&path)) {
            return Err(bad(format!("{path}: no archive file for this pack")));
        }
        if packs.iter().any(|q| q.uuid == uuid || q.path.eq_ignore_ascii_case(&path)) {
            return Err(bad(format!("{path}: pack listed twice")));
        }
        packs.push(BedrockPack { kind, uuid, version, path });
    }
    let require_client_packs = match &v["requireClientPacks"] {
        Value::Null => None,
        Value::Bool(b) => Some(*b),
        _ => return Err(bad("requireClientPacks must be true or false")),
    };
    Ok(BedrockSettings { packs, require_client_packs })
}

/// 풀어낸 팩의 `manifest.json`에서 (uuid, version)
pub fn pack_header(manifest_json: &[u8]) -> Option<(String, [u64; 3])> {
    let bytes = manifest_json.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(manifest_json);
    let v: Value = serde_json::from_slice(bytes).ok()?;
    let uuid = v["header"]["uuid"].as_str()?.to_ascii_lowercase();
    Some((uuid, pack_version(&v["header"]["version"])?))
}

/// 명세의 팩이 풀어낸 팩과 같은지 (§5.2: 다르면 거부)
pub fn check_pack(pack: &BedrockPack, manifest_json: Option<&[u8]>) -> CoreResult<[u64; 3]> {
    let (uuid, version) = manifest_json
        .and_then(pack_header)
        .ok_or_else(|| bad(format!("{}: the pack has no readable manifest.json", pack.path)))?;
    if uuid != pack.uuid {
        return Err(bad(format!("{}: the pack is {uuid}, not {}", pack.path, pack.uuid)));
    }
    if let Some(want) = pack.version
        && want != version
    {
        return Err(bad(format!("{}: the pack is version {version:?}, not {want:?}", pack.path)));
    }
    Ok(version)
}

/// 최상위 `archives` (§2.9)
fn source_archives(v: &Value, base: &Url) -> CoreResult<Vec<SourceArchive>> {
    let mut out: Vec<SourceArchive> = Vec::new();
    for a in v["archives"].as_array().into_iter().flatten() {
        let id = a["id"].as_str().ok_or_else(|| bad("archive without id"))?;
        if out.len() == MAX_ARCHIVES || out.iter().any(|x| x.id == id) {
            return Err(bad(format!("archives: too many, or {id} listed twice")));
        }
        let size = a["size"]
            .as_u64()
            .filter(|s| *s <= MAX_FILE)
            .ok_or_else(|| bad(format!("archive {id}: size is missing or too large")))?;
        let (sha256, sha512) = hashes(&a["hashes"], id)?;
        let mut sources = Vec::new();
        for u in a["sources"].as_array().into_iter().flatten().filter_map(|s| s["url"].as_str()) {
            sources.push(resolve_url(base, u)?.to_string());
        }
        let url = sources.first().cloned().ok_or_else(|| bad(format!("archive {id}: no source")))?;
        out.push(SourceArchive { id: id.to_owned(), reference: Reference { url, size, sha256, sha512 }, sources });
    }
    Ok(out)
}

/// 원본 ZIP에서 파일 하나를 꺼내 크기·해시를 확인한다 (§2.9)
pub fn take_from_archive<R: std::io::Read + std::io::Seek>(zip: &mut zip::ZipArchive<R>, f: &FileEntry) -> CoreResult<Vec<u8>> {
    use std::io::Read;
    let (id, name) = f.inside.as_ref().ok_or_else(|| bad(format!("{}: not inside an archive", f.path)))?;
    let entry = zip.by_name(name).map_err(|e| bad(format!("{}: {name} in {id}: {e}", f.path)))?;
    let mut out = Vec::new();
    entry
        .take(f.reference.size + 1)
        .read_to_end(&mut out)
        .map_err(|e| bad(format!("{}: {name} in {id}: {e}", f.path)))?;
    if !f.reference.matches(&out) {
        return Err(bad(format!("{}: {name} in {id} does not match its size or hash", f.path)));
    }
    Ok(out)
}

/// 서버 명세를 읽고 검사한다 (§4.1 1단계, §5)
pub fn parse_server_manifest(
    bytes: &[u8],
    base: &Url,
    target: impl Into<Target>,
) -> CoreResult<ServerManifest> {
    let target = target.into();
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let v: Value =
        serde_json::from_slice(bytes).map_err(|e| bad(format!("server manifest: {e}")))?;
    if v["format"] != "dot.server-manifest" {
        return Err(bad("not a dot. server manifest"));
    }
    if v["schemaVersion"].as_u64().is_none_or(|s| s > 1) {
        return Err(bad("this manifest needs a newer Doteuu Server Engine"));
    }
    match (target, v["minecraft"]["edition"].as_str()) {
        (Target::Java(_), Some("java")) | (Target::Bedrock, Some("bedrock")) => {}
        (Target::Java(_), Some("bedrock")) => return Err(bad("this manifest is for a Bedrock server")),
        (Target::Bedrock, Some("java")) => return Err(bad("this manifest is for a Java server")),
        _ => return Err(bad("minecraft.edition must be java or bedrock")),
    }
    let id = v["id"]
        .as_str()
        .ok_or_else(|| bad("id is missing"))?
        .to_owned();
    let (declared, loader) = match target {
        Target::Bedrock => {
            if !v["software"].is_null() || !v["loader"].is_null() {
                return Err(bad("a Bedrock manifest names no server software or mod loader"));
            }
            (None, None)
        }
        Target::Java(software) => {
            if !v["bedrock"].is_null() {
                return Err(bad("bedrock packs are for Bedrock servers"));
            }
        let declared = v["software"]["name"].as_str().map(str::to_owned);
        if let Some(d) = declared.as_deref()
            && !["vanilla", "paper", "purpur", "velocity", "fabric"].contains(&d)
        {
            return Err(bad(format!("unknown server software {d}")));
        }
        // §5.1 loader, §5.4 `software: fabric`은 `loader: fabric`과 같은 뜻
        let loader = match (&v["loader"], declared.as_deref()) {
            (l, _) if l.is_object() => {
                let kind = l["type"].as_str().ok_or_else(|| bad("loader.type is missing"))?;
                if !["fabric", "quilt", "forge", "neoforge"].contains(&kind) {
                    return Err(bad(format!("unknown mod loader {kind}")));
                }
                let version = l["version"].as_str().map(str::to_owned);
                if let Some(d) = declared.as_deref()
                    && d != "vanilla"
                    && d != kind
                {
                    return Err(bad(format!("software {d} and loader {kind} disagree")));
                }
                if declared.as_deref() == Some("fabric")
                    && let (Some(a), Some(b)) = (v["software"]["version"].as_str(), version.as_deref())
                    && a != b
                {
                    return Err(bad("software and loader name different Fabric versions"));
                }
                Some((kind.to_owned(), version))
            }
            (_, Some("fabric")) => Some(("fabric".to_owned(), v["software"]["version"].as_str().map(str::to_owned))),
            _ => None,
        };
        let ours = software.as_str();
        let theirs = match (&loader, declared.as_deref()) {
            (Some((kind, _)), _) => kind.as_str(),
            (None, Some(d)) => d,
            (None, None) => "vanilla",
        };
        if theirs == "quilt" {
            return Err(CoreError::Unsupported("Quilt servers are not supported yet".into()));
        }
        if theirs != ours {
            return Err(bad(format!("this manifest is for {theirs} but this server runs {ours}")));
        }
            (declared, loader)
        }
    };
    let list = |key: &str| -> CoreResult<Vec<String>> {
        let mut out = Vec::new();
        for p in v[key].as_array().into_iter().flatten() {
            let p = p
                .as_str()
                .ok_or_else(|| bad(format!("{key}: not a string")))?;
            check_path(p, key == "protectedPaths").map_err(bad)?;
            if key == "managedDirectories"
                && target == Target::Bedrock
                && let Some(why) = bedrock_reserved(p)
            {
                return Err(bad(format!("{key} {p}: {why}")));
            }
            out.push(p.to_owned());
        }
        Ok(out)
    };
    let managed = list("managedDirectories")?;
    let protected = list("protectedPaths")?;
    let archives = source_archives(&v, base)?;
    let mut files = Vec::new();
    for f in v["files"]
        .as_array()
        .ok_or_else(|| bad("files is missing"))?
    {
        let path = f["path"]
            .as_str()
            .ok_or_else(|| bad("file without path"))?
            .to_owned();
        check_path(&path, false).map_err(bad)?;
        if f.get("group").is_some() {
            return Err(bad(format!(
                "{path}: optional groups are for client manifests"
            )));
        }
        let why = match target {
            Target::Java(software) => reserved(&path, software),
            Target::Bedrock => bedrock_reserved(&path),
        };
        if let Some(why) = why {
            return Err(bad(format!("{path}: {why}")));
        }
        if protected.iter().any(|p| pattern_matches(p, &path)) {
            return Err(bad(format!("{path}: inside a protected path")));
        }
        let archive = match f["type"].as_str() {
            None | Some("file") => false,
            Some("archive") => true,
            Some(t) => return Err(bad(format!("{path}: unknown type {t}"))),
        };
        let sync = match f["sync"].as_str() {
            None | Some("enforce") => SyncPolicy::Enforce,
            Some("initial") => SyncPolicy::Initial,
            Some("update") if !archive => SyncPolicy::Update,
            Some(s) => return Err(bad(format!("{path}: unknown sync {s}"))),
        };
        let size = f["size"]
            .as_u64()
            .ok_or_else(|| bad(format!("{path}: size is missing")))?;
        if size > MAX_FILE {
            return Err(bad(format!("{path}: file is too large")));
        }
        let (sha256, sha512) = hashes(&f["hashes"], &path)?;
        let mut sources = Vec::new();
        let mut inside = None;
        for s in f["sources"].as_array().into_iter().flatten() {
            if let Some(u) = s["url"].as_str() {
                sources.push(resolve_url(base, u)?.to_string());
            } else if let (Some(id), Some(entry)) = (s["archive"].as_str(), s["entry"].as_str()) {
                check_path(entry, false).map_err(bad)?;
                if !archives.iter().any(|a| a.id == id) {
                    return Err(bad(format!("{path}: unknown archive {id}")));
                }
                inside = inside.or(Some((id.to_owned(), entry.to_owned())));
            }
        }
        let direct = !sources.is_empty();
        if let (false, Some((id, _))) = (direct, &inside) {
            sources = archives.iter().find(|a| &a.id == id).expect("checked above").sources.clone();
        }
        if sources.is_empty() {
            return Err(bad(format!("{path}: no source")));
        }
        files.push(FileEntry {
            reference: Reference {
                url: sources[0].clone(),
                size,
                sha256,
                sha512,
            },
            sources,
            inside,
            direct,
            path,
            archive,
            sync,
            unpacked_size: f["unpackedSize"].as_u64(),
            name: f["meta"]["name"].as_str().map(str::to_owned),
            version: f["meta"]["version"].as_str().map(str::to_owned),
            project: f["origin"]["projectId"].as_str().map(str::to_owned),
        });
    }
    // §2.4: 같은 경로 두 번, 다른 경로의 상위 폴더 금지 (대소문자 무시)
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    if let Some((a, b)) = dot_manifest::overlap(&paths) {
        return Err(bad(format!("{a} and {b} overlap")));
    }
    let bedrock = match target {
        Target::Bedrock => Some(parse_bedrock(&v["bedrock"], &files)?),
        Target::Java(_) => None,
    };
    Ok(ServerManifest {
        id,
        version: v["version"].as_str().unwrap_or("").to_owned(),
        minecraft_version: v["minecraft"]["version"].as_str().unwrap_or("").to_owned(),
        software: declared,
        loader,
        files,
        archives,
        managed,
        protected,
        bedrock,
    })
}

// ---------------------------------------------------------------- plan

/// 엔진이 놓은 파일 기록 (`instances/<id>/manifest-state.json`, 공개 계약 아님)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    /// 경로 → 대표 해시 (묶음 폴더는 `archive:` 앞말)
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    /// 경로 → 명세의 이름·판 (예전 기록에는 없음)
    #[serde(default)]
    pub meta: BTreeMap<String, FileMeta>,
    /// 엔진이 월드에서 켠 Bedrock 팩 (UUID → 종류). 명세에서 빠지면 이것만 끈다 (§5.2)
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub packs: BTreeMap<String, PackKind>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

impl FileMeta {
    pub fn of(f: &FileEntry) -> Self {
        Self { name: f.name.clone(), version: f.version.clone(), project: f.project.clone() }
    }
}

/// 사람이 읽는 바뀜 하나 (`added`, `updated`, `repaired`, `removed`)
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub kind: &'static str,
    pub path: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    /// 받아서 놓을 것 (새로 또는 바뀜)
    pub fetch: Vec<FileEntry>,
    /// 그대로인 것
    pub keep: usize,
    /// 치울 것 (보관 폴더로 옮김)
    pub remove: Vec<String>,
    /// 명세에서 빠졌지만 사람이 고쳐서 남겨 둘 것
    pub left_changed: Vec<String>,
    /// 위 내용을 이름·판으로: 추가, 업데이트(v1 → v2), 다시 맞춤, 치움
    pub changes: Vec<Change>,
}

fn display_name(path: &str, name: Option<&String>) -> String {
    name.cloned().unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path).to_owned())
}

/// 받을 것·치울 것을 사람이 읽는 바뀜으로 (지난번에 놓은 기록의 이름·판과 비교)
fn changes(state: &State, fetch: &[FileEntry], remove: &[String]) -> Vec<Change> {
    let mut out = Vec::new();
    let mut matched: HashSet<&String> = HashSet::new();
    let placed_gone: Vec<&String> = remove.iter().filter(|p| state.files.contains_key(*p)).collect();
    for f in fetch {
        let old = state.meta.get(&f.path);
        if state.files.contains_key(&f.path) {
            let from = old.and_then(|m| m.version.clone());
            let kind = if from.is_some() && from == f.version { "repaired" } else { "updated" };
            out.push(Change { kind, path: f.path.clone(), name: display_name(&f.path, f.name.as_ref()), from, to: f.version.clone() });
            continue;
        }
        let previous = f.project.as_ref().and_then(|id| {
            placed_gone
                .iter()
                .find(|p| !matched.contains(**p) && state.meta.get(**p).and_then(|m| m.project.as_ref()) == Some(id))
                .copied()
        });
        match previous {
            Some(old_path) => {
                matched.insert(old_path);
                out.push(Change {
                    kind: "updated",
                    path: f.path.clone(),
                    name: display_name(&f.path, f.name.as_ref()),
                    from: state.meta.get(old_path).and_then(|m| m.version.clone()),
                    to: f.version.clone(),
                });
            }
            None => out.push(Change {
                kind: "added",
                path: f.path.clone(),
                name: display_name(&f.path, f.name.as_ref()),
                from: None,
                to: f.version.clone(),
            }),
        }
    }
    for r in remove {
        if matched.contains(r) {
            continue;
        }
        let old = state.meta.get(r);
        out.push(Change {
            kind: "removed",
            path: r.clone(),
            name: display_name(r, old.and_then(|m| m.name.as_ref())),
            from: old.and_then(|m| m.version.clone()),
            to: None,
        });
    }
    // 모드팩의 작은 파일들은 이름·판이 같다: 한 번만 알린다
    let mut said = HashSet::new();
    out.retain(|c| said.insert((c.kind, c.name.clone(), c.from.clone(), c.to.clone())));
    out
}

fn file_key(path: &Path, r: &Reference) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() as u64 != r.size {
        return Some(String::new());
    }
    Some(if r.sha256.is_some() {
        format!(
            "sha256:{}",
            hex(ring::digest::digest(&ring::digest::SHA256, &bytes).as_ref())
        )
    } else {
        format!(
            "sha512:{}",
            hex(ring::digest::digest(&ring::digest::SHA512, &bytes).as_ref())
        )
    })
}

/// 지금 서버 폴더·상태 기록과 명세를 비교한다 (§4.1 2단계, §4.3)
pub fn plan(server_dir: &Path, state: &State, m: &ServerManifest) -> Plan {
    let mut out = Plan::default();
    let wanted: HashSet<String> = m.files.iter().map(|f| f.path.to_lowercase()).collect();
    for f in &m.files {
        let target = server_dir.join(&f.path);
        let ok = if f.archive {
            target.is_dir()
                && (f.sync == SyncPolicy::Initial
                    || state.files.get(&f.path)
                        == Some(&format!("{ARCHIVE_MARK}{}", f.reference.key())))
        } else {
            match f.sync {
                SyncPolicy::Initial => target.is_file(),
                SyncPolicy::Enforce => {
                    file_key(&target, &f.reference).as_deref() == Some(f.reference.key().as_str())
                }
                // 놓은 뒤 서버나 사람이 고친 것은 명세의 파일이 바뀔 때까지 그대로 둔다
                SyncPolicy::Update => {
                    target.is_file()
                        && (state.files.get(&f.path) == Some(&f.reference.key())
                            || file_key(&target, &f.reference).as_deref() == Some(f.reference.key().as_str()))
                }
            }
        };
        if ok {
            out.keep += 1
        } else {
            out.fetch.push(f.clone())
        }
    }
    let protected = |p: &str| m.protected.iter().any(|x| pattern_matches(x, p));
    // 이전에 엔진이 놓았고 이번에 빠진 enforce 파일
    for (path, key) in &state.files {
        if wanted.contains(&path.to_lowercase()) || protected(path) {
            continue;
        }
        let target = server_dir.join(path);
        if let Some(hash) = key.strip_prefix(ARCHIVE_MARK) {
            let _ = hash;
            if target.is_dir() {
                out.remove.push(path.clone());
            }
            continue;
        }
        let (algo, hash) = key.split_once(':').unwrap_or(("", ""));
        let r = Reference {
            url: String::new(),
            size: std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0),
            sha256: (algo == "sha256").then(|| hash.to_owned()),
            sha512: (algo == "sha512").then(|| hash.to_owned()),
        };
        match file_key(&target, &r) {
            None => {}
            Some(k) if k == *key => out.remove.push(path.clone()),
            Some(_) => out.left_changed.push(path.clone()),
        }
    }
    // 관리 폴더: 명세에 없는 파일 (묶음 폴더 안, 보호 경로 제외)
    let archive_dirs: Vec<String> = m
        .files
        .iter()
        .filter(|f| f.archive)
        .map(|f| format!("{}/", f.path.to_lowercase()))
        .collect();
    for dir in &m.managed {
        let mut stack = vec![server_dir.join(dir)];
        while let Some(d) = stack.pop() {
            for entry in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&p) else {
                    continue;
                };
                let rel = p
                    .strip_prefix(server_dir)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                if meta.is_dir() {
                    if !protected(&rel) {
                        stack.push(p);
                    }
                    continue;
                }
                let l = rel.to_lowercase();
                if !wanted.contains(&l)
                    && !archive_dirs.iter().any(|a| l.starts_with(a))
                    && !protected(&rel)
                    && !never_removed(&rel)
                    && !out.remove.contains(&rel)
                {
                    out.remove.push(rel);
                }
            }
        }
    }
    out.remove.sort();
    out.changes = changes(state, &out.fetch, &out.remove);
    out
}

/// 명세의 주소 중 아직 허락하지 않은 호스트 (§2.8)
pub fn unknown_hosts(files: &[FileEntry], trusted: &[String]) -> Vec<String> {
    let mut out: Vec<String> = files
        .iter()
        .flat_map(|f| f.sources.iter())
        .filter_map(|u| {
            Url::parse(u)
                .ok()
                .and_then(|u| u.host_str().map(str::to_lowercase))
        })
        .filter(|h| !trusted.iter().any(|t| t.eq_ignore_ascii_case(h)))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// §3.2: 모든 항목 경로가 §2.4를 지키고, 링크가 없고, 풀린 크기가 한도 안
pub use dot_manifest::check_zip;

/// 검사한 ZIP을 `dest`에 푼다
pub fn extract_zip(bytes: &[u8], dest: &Path) -> CoreResult<()> {
    let mut zip =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| bad(e.to_string()))?;
    std::fs::create_dir_all(dest).map_err(|e| CoreError::io(dest, e))?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| bad(e.to_string()))?;
        let name = entry
            .name()
            .map_err(|e| bad(e.to_string()))?
            .trim_end_matches('/')
            .to_owned();
        if name.is_empty() {
            continue;
        }
        let out = dest.join(&name);
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| CoreError::io(&out, e))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        let mut file = std::fs::File::create(&out).map_err(|e| CoreError::io(&out, e))?;
        std::io::copy(&mut entry, &mut file).map_err(|e| CoreError::io(&out, e))?;
    }
    Ok(())
}

/// 같은 해시면 다시 받지 않도록 캐시 이름
pub fn cache_name(r: &Reference) -> String {
    r.key().replace(':', "-")
}

/// 경고: 게임 버전·로더 판이 다르다 등 (적용은 막지 않음). `instance_build`는 모드 서버의 로더 판.
pub fn warnings(
    m: &ServerManifest,
    instance_version: Option<&str>,
    instance_build: Option<&str>,
    target: impl Into<Target>,
) -> Vec<String> {
    let mut out = Vec::new();
    let software = match target.into() {
        Target::Java(software) => software,
        // Bedrock은 버전만 본다 (프록시가 아니고 로더도 없다)
        Target::Bedrock => JavaSoftware::Vanilla,
    };
    if software != JavaSoftware::Velocity
        && let Some(v) = instance_version
        && !m.minecraft_version.is_empty()
        && m.minecraft_version != v
    {
        out.push(format!(
            "명세는 마인크래프트 {}용인데 이 서버는 {v}예요. 서버 업데이트는 직접 하세요.",
            m.minecraft_version
        ));
    }
    if software.is_mod_server()
        && let Some((kind, Some(wanted))) = &m.loader
        && let Some(have) = instance_build
        && wanted != have
    {
        out.push(format!(
            "명세는 {kind} {wanted}용인데 이 서버는 {have}예요. 로더 판은 서버 버전 화면에서 바꿔요."
        ));
    }
    out
}

/// 디버그·화면용 요약
pub fn summary(p: &Plan) -> HashMap<&'static str, usize> {
    HashMap::from([
        ("fetch", p.fetch.len()),
        ("keep", p.keep),
        ("remove", p.remove.len()),
        ("leftChanged", p.left_changed.len()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn base() -> Url {
        Url::parse("https://example.github.io/dist/distribution.json").unwrap()
    }

    fn sha(bytes: &[u8]) -> String {
        hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
    }

    #[test]
    fn finds_network_targets() {
        let dist = format!(
            r#"{{"format":"dot.distribution","schemaVersion":1,"id":"d","servers":[{{"id":"net","name":"N","edition":"java","address":{{"host":"play.example.com"}},
            "channels":[{{"id":"stable","manifest":{{"url":"client.json","size":1,"hashes":{{"sha256":"{H}"}}}},
            "targets":[{{"id":"proxy","role":"proxy","serverManifest":{{"url":"server-a.json","size":10,"hashes":{{"sha256":"{H}"}}}}}},
                       {{"id":"lobby","serverManifest":{{"url":"server-b.json","size":20,"hashes":{{"sha256":"{H}"}}}}}}]}}]}}]}}"#
        );
        let servers = parse_distribution(dist.as_bytes(), &base()).unwrap();
        let r = find_server_manifest(&servers, "net", Some("lobby"), None).unwrap();
        assert_eq!(r.url, "https://example.github.io/dist/server-b.json");
        assert_eq!(r.size, 20);
        assert!(
            find_server_manifest(&servers, "net", None, None)
                .unwrap_err()
                .to_string()
                .contains("network")
        );
        assert!(find_server_manifest(&servers, "net", Some("wild"), None).is_err());
        assert!(resolve_url(&base(), "../x.json").is_err());
        assert!(resolve_url(&base(), "http://example.com/x").is_err());
        assert!(resolve_url(&base(), "//evil.example.com/x").is_err());
    }

    fn manifest_json(files: &str, extra: &str) -> String {
        format!(
            r#"{{"format":"dot.server-manifest","schemaVersion":1,"id":"net.lobby","version":"3","minecraft":{{"edition":"java","version":"26.3"}},"software":{{"name":"paper","version":"26.3"}}{extra},"files":[{files}]}}"#
        )
    }

    fn file(path: &str, bytes: &[u8], extra: &str) -> String {
        format!(
            r#"{{"path":"{path}","size":{},"hashes":{{"sha256":"{}"}},"sources":[{{"url":"objects/x/{}"}}]{extra}}}"#,
            bytes.len(),
            sha(bytes),
            sha(bytes)
        )
    }

    fn bedrock_json(files: &str, extra: &str) -> String {
        format!(
            r#"{{"format":"dot.server-manifest","schemaVersion":1,"id":"be","version":"1","minecraft":{{"edition":"bedrock","version":"1.26.66"}}{extra},"files":[{files}]}}"#
        )
    }

    #[test]
    fn bedrock_manifests_carry_packs() {
        const UUID: &str = "1F6A9C2E-1111-2222-3333-444455556666";
        let pack = file("behavior_packs/dot_bp", b"zip", r#","type":"archive""#);
        let packs = format!(
            r#","bedrock":{{"packs":[{{"type":"behavior","uuid":"{UUID}","version":"1.0.0","path":"behavior_packs/dot_bp"}}],"requireClientPacks":true}}"#
        );
        let json = bedrock_json(&pack, &packs);
        let m = parse_server_manifest(json.as_bytes(), &base(), Target::Bedrock).unwrap();
        let b = m.bedrock.as_ref().unwrap();
        assert_eq!(b.packs[0].uuid, UUID.to_ascii_lowercase());
        assert_eq!(b.packs[0].version, Some([1, 0, 0]));
        assert_eq!(b.require_client_packs, Some(true));
        // 에디션이 다르면 거부
        assert!(parse_server_manifest(json.as_bytes(), &base(), JavaSoftware::Paper).is_err());
        assert!(parse_server_manifest(manifest_json("", "").as_bytes(), &base(), Target::Bedrock).is_err());
        // 팩 폴더는 종류에 맞는 곳에, 같은 경로의 archive 항목이 있어야 한다
        let wrong = packs.replace(r#""type":"behavior""#, r#""type":"resource""#);
        assert!(parse_server_manifest(bedrock_json(&pack, &wrong).as_bytes(), &base(), Target::Bedrock).is_err());
        let plain = file("behavior_packs/dot_bp", b"zip", "");
        assert!(parse_server_manifest(bedrock_json(&plain, &packs).as_bytes(), &base(), Target::Bedrock).is_err());
        let bad_uuid = packs.replace(UUID, "not-a-uuid");
        assert!(parse_server_manifest(bedrock_json(&pack, &bad_uuid).as_bytes(), &base(), Target::Bedrock).is_err());
        let with_loader = bedrock_json(&pack, r#","loader":{"type":"fabric"}"#);
        assert!(parse_server_manifest(with_loader.as_bytes(), &base(), Target::Bedrock).is_err());
        // 공식 서버의 파일·월드·권한·엔진의 애드온은 쓸 수 없다
        for path in [
            "bedrock_server.exe",
            "a.dll",
            "behavior_packs/vanilla_1.21.0/manifest.json",
            "resource_packs/chemistry",
            "definitions/x.json",
            "worlds/Bedrock level/db/CURRENT",
            "permissions.json",
            "behavior_packs/dse_collector",
            "server.properties",
            "keys/a.pem",
        ] {
            assert!(bedrock_reserved(path).is_some(), "{path}");
            let one = bedrock_json(&file(path, b"x", ""), "");
            assert!(parse_server_manifest(one.as_bytes(), &base(), Target::Bedrock).is_err(), "{path}");
        }
        assert!(bedrock_reserved("behavior_packs/dot_bp/manifest.json").is_none());
        assert!(bedrock_reserved("config/my_addon/settings.json").is_none());
        // 공식 팩이 든 폴더 전체를 관리 폴더로 둘 수 없다
        let managed = bedrock_json(&pack, r#","managedDirectories":["behavior_packs"]"#);
        assert!(parse_server_manifest(managed.as_bytes(), &base(), Target::Bedrock).is_err());
        // 버전이 다르면 경고
        assert_eq!(warnings(&m, Some("1.26.60.1"), None, Target::Bedrock).len(), 1);
        assert!(warnings(&m, Some("1.26.66"), None, Target::Bedrock).is_empty());
        // 풀어낸 팩의 manifest.json과 맞춰 본다 (배열 판도 같은 값이면 맞다)
        let header = |uuid: &str, v: &str| format!(r#"{{"format_version":2,"header":{{"uuid":"{uuid}","version":{v}}}}}"#);
        let p = &b.packs[0];
        assert_eq!(check_pack(p, Some(header(UUID, "[1,0,0]").as_bytes())).unwrap(), [1, 0, 0]);
        assert!(check_pack(p, Some(header(UUID, "[1,0,1]").as_bytes())).is_err());
        assert!(check_pack(p, Some(header("1f6a9c2e-1111-2222-3333-000000000000", "[1,0,0]").as_bytes())).is_err());
        assert!(check_pack(p, None).is_err());
    }

    #[test]
    fn mod_servers_take_manifests_for_their_loader() {
        let with = |software: &str, loader: &str| {
            format!(
                r#"{{"format":"dot.server-manifest","schemaVersion":1,"id":"modded","version":"1","minecraft":{{"edition":"java","version":"26.3"}}{software}{loader},"managedDirectories":["mods"],"files":[{}]}}"#,
                file("mods/a.jar", b"a", "")
            )
        };
        let neo = with("", r#","loader":{"type":"neoforge","version":"26.3.0.119"}"#);
        let m = parse_server_manifest(neo.as_bytes(), &base(), JavaSoftware::NeoForge).unwrap();
        assert_eq!(m.loader, Some(("neoforge".into(), Some("26.3.0.119".into()))));
        assert_eq!(m.managed, ["mods"]);
        // 네트워크 모드 서버의 전달 설정(비밀값)은 명세로 쓸 수 없다
        assert!(reserved("config/fabricproxy-lite.toml", JavaSoftware::Fabric).is_some());
        assert!(reserved("config/proxy-compatible-forge.toml", JavaSoftware::NeoForge).is_some());
        assert!(reserved("config/other-mod.toml", JavaSoftware::NeoForge).is_none());
        assert!(parse_server_manifest(neo.as_bytes(), &base(), JavaSoftware::Forge).is_err());
        assert!(parse_server_manifest(neo.as_bytes(), &base(), JavaSoftware::Vanilla).is_err());
        // 로더 판이 다르면 경고만
        assert!(warnings(&m, Some("26.3"), Some("26.3.0.119"), JavaSoftware::NeoForge).is_empty());
        assert_eq!(warnings(&m, Some("26.3"), Some("26.3.0.2"), JavaSoftware::NeoForge).len(), 1);
        // `software: fabric`은 `loader: fabric`과 같고, 둘 다 있으면 판이 같아야 한다
        let fabric = with(r#","software":{"name":"fabric","version":"0.20.1"}"#, "");
        assert!(parse_server_manifest(fabric.as_bytes(), &base(), JavaSoftware::Fabric).is_ok());
        assert!(parse_server_manifest(fabric.as_bytes(), &base(), JavaSoftware::Paper).is_err());
        let both = with(r#","software":{"name":"fabric","version":"0.20.1"}"#, r#","loader":{"type":"fabric","version":"0.19.0"}"#);
        assert!(parse_server_manifest(both.as_bytes(), &base(), JavaSoftware::Fabric).is_err());
        let quilt = with("", r#","loader":{"type":"quilt","version":"1"}"#);
        assert!(matches!(parse_server_manifest(quilt.as_bytes(), &base(), JavaSoftware::Fabric), Err(CoreError::Unsupported(_))));
        // 로더가 만드는 시작 파일은 나르지 않는다
        for path in ["run.bat", "user_jvm_args.txt", "fabric-server-launch.jar", ".fabric/remap/x.jar", "libraries/a.jar"] {
            assert!(reserved(path, JavaSoftware::Forge).is_some(), "{path}");
        }
        assert!(reserved("defaultconfigs/create-server.toml", JavaSoftware::Forge).is_none());
        assert!(reserved("config/sodium.json", JavaSoftware::Fabric).is_none());
    }

    #[test]
    fn checks_the_manifest() {
        let ok = manifest_json(
            &file("plugins/a.jar", b"a", ""),
            r#","managedDirectories":["plugins"],"protectedPaths":["plugins/LuckPerms"]"#,
        );
        let m = parse_server_manifest(ok.as_bytes(), &base(), JavaSoftware::Paper).unwrap();
        assert_eq!(
            m.files[0].sources[0],
            format!("https://example.github.io/dist/objects/x/{}", sha(b"a"))
        );
        // wrong software
        assert!(parse_server_manifest(ok.as_bytes(), &base(), JavaSoftware::Velocity).is_err());
        for bad_file in [
            file("server.properties", b"x", ""),
            file("paper.jar", b"x", ""),
            file("world/level.dat", b"x", ""),
            file("config/paper-global.yml", b"x", ""),
            file("plugins/floodgate/key.pem", b"x", ""),
            file("../x", b"x", ""),
            file("plugins/a.jar", b"x", r#","group":"g""#),
            file("plugins/LuckPerms/config.yml", b"x", ""),
        ] {
            let j = manifest_json(&bad_file, r#","protectedPaths":["plugins/LuckPerms"]"#);
            assert!(
                parse_server_manifest(j.as_bytes(), &base(), JavaSoftware::Paper).is_err(),
                "{bad_file}"
            );
        }
        let dup = manifest_json(
            &format!(
                "{},{}",
                file("plugins/a.jar", b"a", ""),
                file("plugins/A.jar", b"b", "")
            ),
            "",
        );
        assert!(parse_server_manifest(dup.as_bytes(), &base(), JavaSoftware::Paper).is_err());
    }

    #[test]
    fn plans_fetch_keep_and_remove() {
        let tmp = std::env::temp_dir().join(format!("dse-m7-plan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("plugins/LuckPerms")).unwrap();
        std::fs::write(tmp.join("plugins/a.jar"), b"a").unwrap();
        std::fs::write(tmp.join("plugins/old.jar"), b"old").unwrap(); // placed by the engine before
        std::fs::write(tmp.join("plugins/mine.jar"), b"mine").unwrap(); // put by a person, managed folder
        std::fs::write(tmp.join("plugins/LuckPerms/config.yml"), b"x").unwrap(); // protected
        std::fs::create_dir_all(tmp.join("plugins/floodgate")).unwrap();
        std::fs::write(tmp.join("plugins/floodgate/key.pem"), b"k").unwrap(); // secret: never removed
        std::fs::write(tmp.join("config.yml"), b"edited").unwrap(); // engine placed "orig", person edited
        let mut state = State::default();
        state
            .files
            .insert("plugins/old.jar".into(), format!("sha256:{}", sha(b"old")));
        state
            .files
            .insert("config.yml".into(), format!("sha256:{}", sha(b"orig")));
        let j = manifest_json(
            &format!(
                "{},{}",
                file("plugins/a.jar", b"a", ""),
                file("plugins/b.jar", b"b", "")
            ),
            r#","managedDirectories":["plugins"],"protectedPaths":["plugins/LuckPerms"]"#,
        );
        let m = parse_server_manifest(j.as_bytes(), &base(), JavaSoftware::Paper).unwrap();
        let p = plan(&tmp, &state, &m);
        assert_eq!(p.keep, 1);
        assert_eq!(
            p.fetch.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
            vec!["plugins/b.jar"]
        );
        assert_eq!(
            p.remove,
            vec![
                "plugins/mine.jar".to_string(),
                "plugins/old.jar".to_string()
            ]
        );
        assert_eq!(p.left_changed, vec!["config.yml".to_string()]);
        assert_eq!(
            unknown_hosts(&m.files, &["Example.GitHub.io".into()]),
            Vec::<String>::new()
        );
        assert_eq!(
            unknown_hosts(&m.files, &[]),
            vec!["example.github.io".to_string()]
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 모드팩 ZIP 안의 파일과 `update` 정책 (C-9)
    #[test]
    fn modpack_files_come_from_the_original_archive() {
        use std::io::Write;
        let tmp = std::env::temp_dir().join(format!("dse-m7-pack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("config")).unwrap();
        let mut buf = std::io::Cursor::new(Vec::new());
        let mut w = zip::ZipWriter::new(&mut buf);
        w.start_file("overrides/config/a.toml", zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(b"a=1").unwrap();
        w.finish().unwrap();
        let zip = buf.into_inner();
        let archives = format!(
            r#","archives":[{{"id":"pack","size":{},"hashes":{{"sha256":"{}"}},"sources":[{{"url":"https://cdn.example.org/p.mrpack"}}]}}]"#,
            zip.len(),
            sha(&zip)
        );
        let entry = |bytes: &[u8], name: &str| {
            format!(
                r#"{{"path":"config/a.toml","size":{},"hashes":{{"sha256":"{}"}},"sync":"update","sources":[{{"archive":"pack","entry":"{name}"}}]}}"#,
                bytes.len(),
                sha(bytes)
            )
        };
        let parse = |f: &str, extra: &str| parse_server_manifest(manifest_json(f, extra).as_bytes(), &base(), JavaSoftware::Paper);
        let m = parse(&entry(b"a=1", "overrides/config/a.toml"), &archives).unwrap();
        assert_eq!(unknown_hosts(&m.files, &[]), vec!["cdn.example.org".to_string()]);
        let mut open = zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap();
        assert_eq!(take_from_archive(&mut open, &m.files[0]).unwrap(), b"a=1");
        let wrong = parse(&entry(b"a=2", "overrides/config/a.toml"), &archives).unwrap();
        assert!(take_from_archive(&mut open, &wrong.files[0]).is_err());
        // no such archive, or a path that climbs out: the whole manifest is refused
        assert!(parse(&entry(b"a=1", "overrides/config/a.toml"), "").is_err());
        assert!(parse(&entry(b"a=1", "../a.toml"), &archives).is_err());
        // the server rewrote it: kept until the manifest's file changes
        std::fs::write(tmp.join("config/a.toml"), b"a=mine").unwrap();
        let mut state = State::default();
        state.files.insert("config/a.toml".into(), m.files[0].reference.key());
        assert_eq!(plan(&tmp, &state, &m).keep, 1);
        assert_eq!(plan(&tmp, &state, &wrong).fetch.len(), 1);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn tells_updates_from_additions_by_name_and_version() {
        let tmp = std::env::temp_dir().join(format!("dse-m7-changes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("plugins")).unwrap();
        std::fs::write(tmp.join("plugins/LuckPerms-5.4.jar"), b"lp-5.4").unwrap();
        std::fs::write(tmp.join("plugins/gone.jar"), b"gone").unwrap();
        let mut state = State::default();
        for (path, bytes, name, version, project) in [
            ("plugins/LuckPerms-5.4.jar", &b"lp-5.4"[..], "LuckPerms", "5.4", "Vebnzrzj"),
            ("plugins/gone.jar", b"gone", "Gone", "1.0", "gone"),
        ] {
            state.files.insert(path.into(), format!("sha256:{}", sha(bytes)));
            state.meta.insert(
                path.into(),
                FileMeta { name: Some(name.into()), version: Some(version.into()), project: Some(project.into()) },
            );
        }
        let meta = |name: &str, version: &str, project: &str| {
            format!(r#","meta":{{"name":"{name}","version":"{version}"}},"origin":{{"provider":"modrinth","projectId":"{project}"}}"#)
        };
        let j = manifest_json(
            &format!(
                "{},{}",
                file("plugins/LuckPerms-5.5.jar", b"lp-5.5", &meta("LuckPerms", "5.5", "Vebnzrzj")),
                file("plugins/new.jar", b"new", &meta("New", "2.0", "new"))
            ),
            r#","managedDirectories":["plugins"]"#,
        );
        let m = parse_server_manifest(j.as_bytes(), &base(), JavaSoftware::Paper).unwrap();
        let p = plan(&tmp, &state, &m);
        let c = |kind: &str, name: &str| p.changes.iter().find(|c| c.kind == kind && c.name == name).cloned();
        let lp = c("updated", "LuckPerms").unwrap();
        assert_eq!((lp.from.as_deref(), lp.to.as_deref()), (Some("5.4"), Some("5.5")));
        assert_eq!(c("added", "New").unwrap().to.as_deref(), Some("2.0"));
        assert_eq!(c("removed", "Gone").unwrap().from.as_deref(), Some("1.0"));
        // the old LuckPerms file still goes to the holding folder, but is not listed as removed
        assert!(p.remove.contains(&"plugins/LuckPerms-5.4.jar".to_string()));
        assert_eq!(p.changes.len(), 3);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn zip_rules() {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            w.start_file("../escape.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut w, b"x").unwrap();
            w.finish().unwrap();
        }
        assert!(check_zip(&buf.into_inner(), MAX_UNPACKED).is_err());
        assert!(pattern_matches(
            "plugins/LuckPerms",
            "plugins/luckperms/data.db"
        ));
        assert!(!pattern_matches("*.jar", "plugins/a.jar"));
    }
}
