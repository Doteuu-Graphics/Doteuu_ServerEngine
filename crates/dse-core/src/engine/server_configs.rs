//! 서버 설정 파일을 비공개 저장소에 보내기 (M7, Core `HOSTING.md` H-008)
//!
//! 퍼블리셔가 읽고 고칠 수 있게, 이 서버의 설정 파일(편집기가 다루는 글자 파일)을 비공개 배포 파일과 같은 저장소의
//! `configs/<서버 id>/<대상 id>/`에 커밋 하나로 올린다. 고친 것은 서버 명세의 `update` 파일로 돌아온다.
//! - 사람이 누를 때만 보내고, 저장소가 공개면 보내지 않는다.
//! - 비밀값이 든 파일, 엔진이 맞추는 값이 있는 파일은 **파일째** 뺀다(가린 글자가 서버로 돌아오면 설정이 망가진다).
//!   명세로 쓸 수 없는 경로와 플레이어 기록 폴더는 목록에도 넣지 않는다.
//! - 보낸 해시를 기억해 두었다가, 그 뒤에 서버에서 바뀐 파일을 배포가 덮으려 하면 적용 전에 알린다.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Engine, private_files::PrivateRepo, server_files};
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    instance::{JavaSoftware, SERVER_DIR, ServerKind},
    provision::{
        http_client,
        manifest::{self, FileEntry, SyncPolicy},
    },
    util::{BackgroundPriority, now_rfc3339, write_atomic},
};

const SENT_FILE: &str = "configs-sent.json";
const FORMAT: &str = "dot.server-configs";
/// 대상이 없는(네트워크가 아닌) 서버의 폴더 이름
const SINGLE: &str = "server";
/// 트리 요청 하나에 담는 내용의 크기
const CHUNK: usize = 2 * 1024 * 1024;
/// 플레이어마다 생기는 기록·캐시 폴더 (설정이 아니다)
const NOT_SETTINGS: &[&str] = &[
    "userdata", "playerdata", "players", "users", "yaml-storage", "json-storage", "cache", "caches", "logs", "backup", "backups",
];

/// 보내지 않은 파일 (`secret`, `engine`, `encoding`, `large`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftConfig {
    pub path: String,
    pub reason: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SentConfigs {
    pub repo: String,
    pub sent_at: String,
    /// 저장소에 있는 파일 수
    pub files: usize,
    /// 이번에 새로 올리거나 바뀐 것
    pub changed: usize,
    pub removed: usize,
    pub left: Vec<LeftConfig>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigsState {
    pub repo: Option<String>,
    pub sent_at: Option<String>,
}

/// 지금 보내면 올라갈 것 (이 PC에서만 살펴본 것)
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigsPreview {
    pub files: usize,
    /// 마지막으로 보낸 뒤 새로 생기거나 바뀐 것
    pub changed: Vec<String>,
    /// 마지막으로 보낸 뒤 없어진 것
    pub removed: usize,
    pub left: Vec<LeftConfig>,
}

/// 마지막으로 보낸 내용 (`instances/<id>/configs-sent.json`, 공개 계약 아님)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Sent {
    at: String,
    files: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct IndexFile {
    path: String,
    size: u64,
    sha256: String,
}

/// 이번에 읽지 못한 것. 없어진 것이 아니므로 저장소의 것을 지우지 않는다
#[derive(Debug, Default)]
struct Unseen {
    files: Vec<String>,
    /// 폴더를 다 보지 못했다
    partial: bool,
}

impl Unseen {
    fn may_be(&self, path: &str) -> bool {
        self.partial || self.files.iter().any(|f| f == path)
    }
}

struct Config {
    path: String,
    sha256: String,
    text: String,
}

fn sha256(bytes: &[u8]) -> String {
    manifest::hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}

// ---- 비밀값 찾기 ----

/// 글자와 숫자만 소문자로 (`api-key`, `API_KEY`, `apiKey` → `apikey`)
fn plain(key: &str) -> String {
    key.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect()
}

/// 아직 채우지 않은 자리
fn placeholder(value: &str) -> bool {
    let v = value.trim();
    v.is_empty() || (v.starts_with('<') && v.ends_with('>')) || ["null", "none", "changeme", "change_me", "change-me"].contains(&v.to_ascii_lowercase().as_str())
}

/// 이름만 보아도 비밀값인 설정 (`webhook-url: …`, `password = "…"`)
fn secret_pair(key: &str, value: &str, is_text: bool) -> bool {
    if placeholder(value) {
        return false;
    }
    // 접속 주소 안의 비밀번호 (`jdbc:…?user=a&password=b`). `사용자:비밀번호@`는 secret_looking이 본다
    let low = value.to_ascii_lowercase();
    if ["password=", "pwd="].iter().any(|m| low.split_once(m).is_some_and(|(_, v)| !placeholder(v.split(['&', ';']).next().unwrap_or("")))) {
        return true;
    }
    let key = plain(key);
    // `pass`로 끝나는 말은 많아서(battlepass, bypass) 접속 정보로 쓰는 이름만 본다
    let short = ["dbpass", "databasepass", "sqlpass", "mariadbpass", "mongopass", "redispass", "userpass", "smtppass", "mailpass", "rconpass"];
    if key == "pass" || ["password", "passwd", "passphrase", "pwd"].iter().chain(&short).any(|k| key.ends_with(k)) {
        // 숫자로만 된 비밀번호도 있다. 켜고 끄는 값은 아니다
        return !["true", "false"].contains(&value.trim().to_ascii_lowercase().as_str());
    }
    let named = ["secret", "token", "apikey", "privatekey", "accesskey", "licensekey", "webhook", "credential"].iter().any(|k| key.contains(k));
    let v = value.trim();
    // `minecraft:ender_pearl` 같은 게임 안 이름과 짧은 낱말은 비밀값이 아니다
    let id = v.split_once(':').is_some_and(|(a, b)| {
        let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-./".contains(c));
        ok(a) && ok(b) && !b.starts_with("//")
    });
    named && is_text && !id && v.len() >= 8 && !v.contains(' ')
}

/// 이름과 상관없이 비밀값처럼 생긴 글자 (토큰, 웹훅 주소, 개인 키, `사용자:비밀번호@` 주소)
fn secret_looking(text: &str) -> bool {
    const MARKS: &[&str] = &["/api/webhooks/", "ghp_", "github_pat_", "gho_", "GOCSPX-", "PRIVATE KEY-----", "xoxb-", "xoxp-"];
    if MARKS.iter().any(|m| text.contains(m)) {
        return true;
    }
    text.match_indices("://").any(|(i, _)| {
        let host: &str = text[i + 3..].split(|c: char| c == '/' || c == '"' || c == '\'' || c.is_whitespace()).next().unwrap_or("");
        host.split_once('@').and_then(|(login, _)| login.split_once(':')).is_some_and(|(_, pass)| !placeholder(pass))
    })
}

fn secret_in_json(v: &Value) -> bool {
    match v {
        Value::Object(m) => m.iter().any(|(k, v)| match v {
            Value::String(s) => secret_pair(k, s, true),
            Value::Number(n) => secret_pair(k, &n.to_string(), false),
            Value::Array(a) => a.iter().any(|x| x.as_str().is_some_and(|s| secret_pair(k, s, true)) || secret_in_json(x)),
            _ => secret_in_json(v),
        }),
        Value::Array(a) => a.iter().any(secret_in_json),
        _ => false,
    }
}

/// 비밀값이 든 설정 파일인지. 확실하지 않으면 그렇다고 본다 (그 파일은 엔진에서 고치면 된다)
fn has_secret(path: &str, text: &str) -> bool {
    if secret_looking(text) {
        return true;
    }
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    if ["json", "mcmeta"].contains(&ext.as_str())
        && let Ok(v) = serde_json::from_str::<Value>(text)
    {
        return secret_in_json(&v);
    }
    // 번역 글은 "비밀번호" 같은 낱말이 이름에 들어간다
    if ext == "lang" {
        return false;
    }
    let secret = |key: &str, value: &str| {
        let value = value.trim();
        let quoted = value.starts_with(['"', '\'']);
        // 따옴표 밖의 설명은 값이 아니다
        let value = if quoted { value[1..].split(['"', '\'']).next().unwrap_or("") } else { value.split(" #").next().unwrap_or("").trim() };
        let text = quoted || !(value.parse::<f64>().is_ok() || ["true", "false"].contains(&value));
        secret_pair(key, value, text)
    };
    // 여러 줄 목록(`tokens:` 아래 `- 값`, `tokens = [` 아래 값)은 이름이 앞줄에 있다
    let (mut list, mut brackets) = ("", false);
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with(['#', ';']) && !l.starts_with("//")).any(|line| {
        let item = line.strip_prefix("- ").or((brackets && !line.starts_with(']')).then_some(line));
        if let Some(item) = item {
            if !list.is_empty() && secret(list, item.trim_end_matches([',', ']'])) {
                return true;
            }
        } else {
            brackets = line.ends_with('[');
            let named = line.strip_suffix(if brackets { '[' } else { ':' }).unwrap_or("");
            list = named.trim_end().trim_end_matches([':', '=']).trim();
        }
        line.split(['{', '}', ',']).any(|part| part.find([':', '=']).is_some_and(|at| secret(&part[..at], &part[at + 1..])))
    })
}

/// 설정이 아닌 기록 폴더 안인지
fn a_record(path: &str) -> bool {
    path.split('/').rev().skip(1).any(|p| NOT_SETTINGS.contains(&p.to_ascii_lowercase().as_str()))
}

// ---- GitHub ----

/// 저장소 하나에 커밋하기 (시험에서는 주소를 바꾼다)
struct Repo<'a> {
    client: &'a reqwest::Client,
    base: &'a str,
    name: &'a str,
    token: &'a str,
}

/// 커밋할 것: 경로와 새 내용 (`None`은 지우기)
type Edits = Vec<(String, Option<String>)>;

impl Repo<'_> {
    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> CoreResult<(u16, Value)> {
        let net = |e: reqwest::Error| CoreError::Network(format!("GitHub: {}", e.without_url()));
        let mut r = self
            .client
            .request(method, format!("{}/repos/{}{path}", self.base, self.name))
            .bearer_auth(self.token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(b) = body {
            r = r.json(&b);
        }
        let resp = r.send().await.map_err(net)?;
        let status = resp.status().as_u16();
        Ok((status, resp.json().await.unwrap_or(Value::Null)))
    }

    fn refused(&self, status: u16) -> CoreError {
        match status {
            401 => CoreError::InvalidInput("GitHub does not accept the token (wrong or expired)".into()),
            403 | 404 => CoreError::InvalidInput(format!("the token cannot write to {} (it needs Contents: Read and write on that repository)", self.name)),
            n => CoreError::Network(format!("GitHub answered {n}")),
        }
    }

    /// 기본 브랜치. 공개 저장소면 거절한다
    async fn private_branch(&self) -> CoreResult<String> {
        let (s, v) = self.call(reqwest::Method::GET, "", None).await?;
        if s != 200 {
            return Err(self.refused(s));
        }
        if v["private"] != true {
            return Err(CoreError::InvalidInput(format!("{} is a public repository; server settings are only sent to a private one", self.name)));
        }
        Ok(v["default_branch"].as_str().unwrap_or("main").to_owned())
    }

    async fn head(&self, branch: &str) -> CoreResult<(String, String)> {
        let (s, v) = self.call(reqwest::Method::GET, &format!("/git/ref/heads/{branch}"), None).await?;
        let commit = v["object"]["sha"].as_str().filter(|_| s == 200).ok_or_else(|| self.refused(s))?.to_owned();
        let (s, v) = self.call(reqwest::Method::GET, &format!("/git/commits/{commit}"), None).await?;
        let tree = v["tree"]["sha"].as_str().filter(|_| s == 200).ok_or_else(|| self.refused(s))?.to_owned();
        Ok((commit, tree))
    }

    /// 커밋 `at`에 있는 목록 (없으면 빈 것)
    async fn index(&self, folder: &str, at: &str) -> CoreResult<Vec<IndexFile>> {
        let (s, v) = self.call(reqwest::Method::GET, &format!("/contents/{folder}?ref={at}"), None).await?;
        let sha = match s {
            404 => return Ok(Vec::new()),
            200 => v.as_array().into_iter().flatten().find(|f| f["name"] == "index.json").and_then(|f| f["sha"].as_str()).map(str::to_owned),
            _ => return Err(self.refused(s)),
        };
        let Some(sha) = sha else { return Ok(Vec::new()) };
        let net = |e: reqwest::Error| CoreError::Network(format!("GitHub: {}", e.without_url()));
        let resp = self
            .client
            .get(format!("{}/repos/{}/git/blobs/{sha}", self.base, self.name))
            .bearer_auth(self.token)
            .header("Accept", "application/vnd.github.raw+json")
            .send()
            .await
            .map_err(net)?;
        if !resp.status().is_success() {
            return Err(self.refused(resp.status().as_u16()));
        }
        let v: Value = serde_json::from_slice(&resp.bytes().await.map_err(net)?).unwrap_or(Value::Null);
        // 읽지 못하는 목록이면 처음처럼 모두 다시 올린다
        Ok(serde_json::from_value(v["files"].clone()).unwrap_or_default())
    }

    /// 커밋 하나로 올린다. 그사이 다른 커밋이 생겼으면 `false`
    async fn commit(&self, branch: &str, (parent, base_tree): &(String, String), edits: Edits, message: &str) -> CoreResult<bool> {
        let mut tree = base_tree.clone();
        let mut edits = edits.into_iter().peekable();
        while edits.peek().is_some() {
            let (mut list, mut size) = (Vec::new(), 0);
            while let Some((path, text)) = edits.next_if(|_| size < CHUNK) {
                size += text.as_ref().map_or(0, String::len);
                list.push(match text {
                    Some(t) => json!({ "path": path, "mode": "100644", "type": "blob", "content": t }),
                    None => json!({ "path": path, "mode": "100644", "type": "blob", "sha": null }),
                });
            }
            let (s, v) = self.call(reqwest::Method::POST, "/git/trees", Some(json!({ "base_tree": tree, "tree": list }))).await?;
            tree = v["sha"].as_str().filter(|_| s == 201).ok_or_else(|| self.refused(s))?.to_owned();
        }
        let (s, v) = self.call(reqwest::Method::POST, "/git/commits", Some(json!({ "message": message, "tree": tree, "parents": [parent] }))).await?;
        let commit = v["sha"].as_str().filter(|_| s == 201).ok_or_else(|| self.refused(s))?.to_owned();
        match self.call(reqwest::Method::PATCH, &format!("/git/refs/heads/{branch}"), Some(json!({ "sha": commit }))).await?.0 {
            200 => Ok(true),
            409 | 422 => Ok(false),
            s => Err(self.refused(s)),
        }
    }
}

struct Target {
    server: String,
    target: String,
    minecraft: Option<String>,
}

/// 저장소의 내용을 `files`와 같게 만든다. (바뀐 수, 지운 수)
async fn send(repo: &Repo<'_>, to: &Target, files: &[Config], left: &[LeftConfig], unseen: &Unseen, at: &str) -> CoreResult<(usize, usize)> {
    let branch = repo.private_branch().await?;
    let folder = format!("configs/{}/{}", to.server, to.target);
    let seen: Vec<IndexFile> =
        files.iter().map(|f| IndexFile { path: f.path.clone(), size: f.text.len() as u64, sha256: f.sha256.clone() }).collect();
    // 퍼블리셔의 자동 저장과 겹치면 새 내용 위에 다시 만든다
    for _ in 0..4 {
        let head = repo.head(&branch).await?;
        let old = repo.index(&folder, &head.0).await?;
        let had: BTreeMap<&str, &str> = old.iter().map(|f| (f.path.as_str(), f.sha256.as_str())).collect();
        let mut edits: Edits = files
            .iter()
            .filter(|f| had.get(f.path.as_str()) != Some(&f.sha256.as_str()))
            .map(|f| (format!("{folder}/files/{}", f.path), Some(f.text.clone())))
            .collect();
        let changed = edits.len();
        let missing = old.iter().filter(|o| !seen.iter().any(|f| f.path == o.path));
        let (kept, gone): (Vec<_>, Vec<_>) = missing.partition(|o| unseen.may_be(&o.path) && !left.iter().any(|l| l.path == o.path));
        let list: Vec<&IndexFile> = seen.iter().chain(kept).collect();
        let gone = gone.into_iter();
        edits.extend(gone.map(|o| (format!("{folder}/files/{}", o.path), None)));
        let removed = edits.len() - changed;
        if edits.is_empty() && !old.is_empty() {
            return Ok((0, 0));
        }
        let index = json!({
            "format": FORMAT, "schemaVersion": 1, "server": to.server, "target": to.target, "sentAt": at,
            "minecraft": to.minecraft, "files": list, "left": left,
        });
        edits.push((format!("{folder}/index.json"), Some(serde_json::to_string_pretty(&index).expect("plain json") + "\n")));
        if repo.commit(&branch, &head, edits, &format!("configs({}/{}): {at}", to.server, to.target)).await? {
            return Ok((changed, removed));
        }
    }
    Err(CoreError::Conflict("the repository keeps changing; try again in a moment".into()))
}

/// 저장소 폴더 이름으로 쓸 수 있는 id
fn folder_name(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && !id.starts_with('.') && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

impl Engine {
    fn sent_path(&self, id: &InstanceId) -> PathBuf {
        self.instance_dir(id).join(SENT_FILE)
    }

    fn sent(&self, id: &InstanceId) -> Sent {
        std::fs::read(self.sent_path(id)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// 보낼 저장소와 마지막으로 보낸 시각
    pub fn configs_state(&self, who: &Principal, id: &InstanceId) -> CoreResult<ConfigsState> {
        authorize(who, Access::Admin)?;
        if !self.instances.read().expect("instances lock").contains_key(id) {
            return Err(CoreError::InstanceNotFound(id.to_string()));
        }
        Ok(ConfigsState { repo: self.private_repo().map(|r| r.repo), sent_at: Some(self.sent(id).at).filter(|s| !s.is_empty()) })
    }

    /// 보낸 뒤에 서버에서 바뀌었는데 이번 배포가 덮을 파일
    pub(super) fn changed_after_sending(&self, id: &InstanceId, server_dir: &Path, state: &manifest::State, fetch: &[FileEntry]) -> Vec<String> {
        let sent = self.sent(id);
        fetch
            .iter()
            .filter(|f| f.sync == SyncPolicy::Update && !f.archive)
            .filter(|f| {
                let Some(was) = sent.files.get(&f.path) else { return false };
                // 지난 배포가 놓은 그대로면 서버에서 바뀐 것이 아니다
                let placed = |now: &str| state.files.get(&f.path).is_some_and(|k| *k == format!("sha256:{now}"));
                std::fs::read(server_dir.join(&f.path)).is_ok_and(|b| {
                    let now = sha256(&b);
                    now != *was && !placed(&now) && !f.reference.matches(&b)
                })
            })
            .map(|f| f.path.clone())
            .collect()
    }

    /// 보낼 파일, 보내지 않을 파일, 이번에 보지 못한 것
    fn gather_configs(&self, id: &InstanceId, software: JavaSoftware) -> (Vec<Config>, Vec<LeftConfig>, Unseen) {
        let _low = BackgroundPriority::enter();
        let root = self.instance_dir(id).join(SERVER_DIR);
        let (mut files, mut left) = (Vec::new(), Vec::new());
        // 플레이어마다 파일이 생기는 폴더는 세지도 않는다 (파일 수 한도를 다 쓴다)
        let (found, partial) = server_files::settings_without(&root, NOT_SETTINGS);
        let mut unseen = Unseen { files: Vec::new(), partial };
        for (path, size) in found {
            if manifest::check_path(&path, false).is_err() || manifest::reserved(&path, software).is_some() || a_record(&path) {
                continue;
            }
            let mut leave = |reason| left.push(LeftConfig { path: path.clone(), reason });
            if size > server_files::MAX_FILE_BYTES {
                leave("large");
                continue;
            }
            if !self.file_guards(id, &path).is_empty() {
                leave("engine");
                continue;
            }
            // 목록을 만든 뒤 없어졌거나 서버가 쓰는 중이면 다음에 보낸다
            let Ok(bytes) = std::fs::read(root.join(&path)) else {
                unseen.files.push(path);
                continue;
            };
            let sha256 = sha256(&bytes);
            let Ok(text) = String::from_utf8(bytes) else {
                leave("encoding");
                continue;
            };
            if has_secret(&path, &text) {
                leave("secret");
                continue;
            }
            files.push(Config { path, sha256, text });
        }
        (files, left, unseen)
    }

    /// 보내기 전에 무엇이 올라가는지 살펴본다. 아무것도 보내지 않는다.
    pub async fn preview_configs(self: &std::sync::Arc<Self>, who: &Principal, id: &InstanceId) -> CoreResult<ConfigsPreview> {
        authorize(who, Access::Admin)?;
        let software = self.java_software(id)?;
        let (engine, sid) = (std::sync::Arc::clone(self), id.clone());
        let (files, left, unseen) = tokio::task::spawn_blocking(move || engine.gather_configs(&sid, software))
            .await
            .map_err(|e| CoreError::Internal(e.to_string()))?;
        let sent = self.sent(id).files;
        Ok(ConfigsPreview {
            files: files.len(),
            changed: files.iter().filter(|f| sent.get(&f.path) != Some(&f.sha256)).map(|f| f.path.clone()).collect(),
            removed: sent.keys().filter(|p| !files.iter().any(|f| f.path == **p) && !unseen.may_be(p)).count(),
            left,
        })
    }

    /// 이 서버의 설정 파일을 비공개 저장소에 보낸다. 사람만.
    pub async fn send_configs(self: &std::sync::Arc<Self>, who: &Principal, id: &InstanceId) -> CoreResult<SentConfigs> {
        authorize(who, Access::Admin)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        let (to, software) = {
            let instances = self.instances.read().expect("instances lock");
            let m = &instances.get(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?.manifest;
            if m.kind != ServerKind::Java {
                return Err(CoreError::InvalidInput("only Java servers have settings files to send".into()));
            }
            let link = m.publisher.as_ref().ok_or_else(|| CoreError::Conflict("connect this server to a distribution first".into()))?;
            let to = Target {
                server: link.server.clone(),
                target: link.target.clone().unwrap_or_else(|| SINGLE.into()),
                minecraft: m.source.version.clone(),
            };
            (to, m.source.software.unwrap_or(JavaSoftware::Vanilla))
        };
        if !folder_name(&to.server) || !folder_name(&to.target) {
            return Err(CoreError::InvalidInput("the distribution's server id cannot be used as a folder name".into()));
        }
        let PrivateRepo { repo, token } =
            self.private_repo().ok_or_else(|| CoreError::Conflict("save the private repository and its token in the settings first".into()))?;
        let (engine, sid) = (std::sync::Arc::clone(self), id.clone());
        let (files, left, unseen) = tokio::task::spawn_blocking(move || engine.gather_configs(&sid, software))
            .await
            .map_err(|e| CoreError::Internal(e.to_string()))?;
        if files.is_empty() {
            return Err(CoreError::Conflict("there are no settings files yet; start the server once".into()));
        }
        let at = now_rfc3339();
        let api = Repo { client: http_client()?, base: "https://api.github.com", name: &repo, token: &token };
        let (changed, removed) = send(&api, &to, &files, &left, &unseen, &at).await?;
        let mut sent = Sent { at: at.clone(), files: self.sent(id).files };
        sent.files.retain(|path, _| unseen.may_be(path) && !left.iter().any(|l| l.path == *path));
        sent.files.extend(files.iter().map(|f| (f.path.clone(), f.sha256.clone())));
        let path = self.sent_path(id);
        write_atomic(&path, &serde_json::to_vec_pretty(&sent).expect("plain json")).map_err(|e| CoreError::io(&path, e))?;
        self.admin_log(who, id, "files.send", json!({ "repo": repo, "files": files.len(), "changed": changed, "removed": removed }));
        Ok(SentConfigs { repo, sent_at: at, files: files.len(), changed, removed, left })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    };

    use axum::{
        Json, Router,
        extract::{Request, State},
        http::{Method, StatusCode},
        response::{IntoResponse, Response},
    };

    use super::*;

    #[test]
    fn finds_secrets_and_leaves_game_settings_alone() {
        for (path, text) in [
            ("config/a.yml", "discord:\n  webhook-url: https://example.com/hook/123456\n"),
            ("config/a.yml", "url: https://discord.com/api/webhooks/1/x\n"),
            ("config/a.toml", "password = \"hunter2\"\n"),
            ("config/a.toml", "dbPassword = 1234\n"),
            ("config/a.json", r#"{"api":{"apiKey":"abcdefgh1234"}}"#),
            ("config/a.json", r#"{"tokens":["abcdefgh1234"]}"#),
            ("config/a.json5", "{ enabled: true, botToken: 'abcdefgh1234' }"),
            ("config/a.properties", "jdbc=mysql://root:pw@db.example.com/x\n"),
            ("config/a.json", r#"{"db":"jdbc:mysql://h/x?user=a&password=b"}"#),
            ("config/a.json", r#"{"mongoDBConnectionString":"mongodb://a:b@localhost:27017"}"#),
            ("config/a.conf", "client_secret: abcdefgh1234 # mine\n"),
            ("config/a.yml", "mysql:\n  user: me\n  pass: hunter2\n"),
            ("config/a.properties", "db.pwd=1234\ndb.user=me\n"),
            ("config/a.toml", "db_pass = \"x1\"\n"),
            ("config/a.yml", "tokens:\n  # the bot\n  - abcdefgh1234\n"),
            ("config/a.toml", "tokens = [\n  \"abcdefgh1234\",\n]\n"),
        ] {
            assert!(has_secret(path, text), "{path} {text}");
        }
        for (path, text) in [
            ("config/a.yml", "password: ''\n# password: example\ntoken: none\nmax-password-length: 6\n"),
            ("config/a.toml", "battle_token = \"cobblemon:battle_token\"\nusePassword = true\ntoken_count = 12345678\n"),
            ("config/a.json", r#"{"token":"","secretBase":true,"password":null,"url":"https://example.com/a:b@c"}"#),
            ("config/ko_kr.lang", "gui.password=비밀번호를 입력하세요요요\n"),
            ("config/a.json", r#"{"mongoDBConnectionString":"mongodb://localhost:27017","db":"jdbc:h2:./x?password="}"#),
            ("config/a.yml", "battle-pass: season_one\nbypass: everyone\ntokens:\n  - minecraft:paper\nworlds:\n  - abcdefgh1234\n"),
            ("config/a.toml", "tokens = [\n]\nworlds = [\n  \"abcdefgh1234\",\n]\nname = \"abcdefgh1234\"\n"),
            ("config/a.json5", "{ \"tokenItem\": \"minecraft:paper\", url: 'https://example.com' }"),
        ] {
            assert!(!has_secret(path, text), "{path} {text}");
        }
        assert!(a_record("plugins/Essentials/userdata/x.yml") && a_record("config/mod/Players/a.json"));
        assert!(!a_record("config/players.json"));
    }

    #[tokio::test]
    async fn gathers_settings_and_notices_later_changes() {
        use crate::{
            DataRoot, DataRootMode,
            instance::{INSTANCE_FILE, InstanceManifest, Source, SourceType},
            provision::manifest::Reference,
        };
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        root.ensure_layout().unwrap();
        let source = Source { source_type: SourceType::Vanilla, channel: None, version: None, software: Some(JavaSoftware::Fabric), build: None };
        let m = InstanceManifest::new("t", ServerKind::Java, source).unwrap();
        let dir = root.instances_dir().join(m.id.as_str());
        let server = dir.join(SERVER_DIR);
        std::fs::create_dir_all(&server).unwrap();
        m.save(&dir.join(INSTANCE_FILE)).unwrap();
        let write = |path: &str, bytes: &[u8]| {
            let p = server.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        };
        write("server.properties", b"server-port=25565\n");
        write("config/mod.json", b"{\"a\":1}");
        write("config/hook.yml", b"webhook: https://example.com/abc/def\n");
        write("config/old.txt", &[0xc0, 0xaf]);
        write("config/big.json", &vec![b' '; server_files::MAX_FILE_BYTES as usize + 1]);
        write("config/mod/playerdata/a.json", b"{}");
        let engine = Engine::open(root).unwrap();
        let (files, left, unseen) = engine.gather_configs(&m.id, JavaSoftware::Fabric);
        assert!(!unseen.partial && unseen.files.is_empty());
        // 플레이어 기록이 아무리 많아도 뒤의 설정을 밀어내지 않는다
        for i in 0..2100 {
            write(&format!("config/a/userdata/{i}.json"), b"{}");
        }
        let many = engine.gather_configs(&m.id, JavaSoftware::Fabric);
        assert!(many.0.len() == 1 && !many.2.partial);
        std::fs::remove_dir_all(server.join("config/a")).unwrap();
        assert_eq!(files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["config/mod.json"]);
        let mut why: Vec<_> = left.iter().map(|l| (l.path.as_str(), l.reason)).collect();
        why.sort();
        assert_eq!(why, [("config/big.json", "large"), ("config/hook.yml", "secret"), ("config/old.txt", "encoding")]);
        assert_eq!(engine.configs_state(&Principal::LocalUi, &m.id).unwrap().sent_at, None);
        let engine = std::sync::Arc::new(engine);
        let look = engine.preview_configs(&Principal::LocalUi, &m.id).await.unwrap();
        assert_eq!((look.files, look.changed.len(), look.removed, look.left.len()), (1, 1, 0, 3));

        let sent = Sent { at: "t".into(), files: files.iter().map(|f| (f.path.clone(), f.sha256.clone())).collect() };
        std::fs::write(engine.sent_path(&m.id), serde_json::to_vec(&sent).unwrap()).unwrap();
        let look = engine.preview_configs(&Principal::LocalUi, &m.id).await.unwrap();
        assert!(look.changed.is_empty() && look.removed == 0);
        let new = b"{\"a\":2}";
        let entry = FileEntry {
            path: "config/mod.json".into(),
            archive: false,
            reference: Reference { url: String::new(), size: new.len() as u64, sha256: Some(sha256(new)), sha512: None },
            sources: Vec::new(),
            inside: None,
            direct: true,
            sync: SyncPolicy::Update,
            unpacked_size: None,
            name: None,
            version: None,
            project: None,
        };
        let mut state = manifest::State::default();
        let warns = |state: &manifest::State| !engine.changed_after_sending(&m.id, &server, state, std::slice::from_ref(&entry)).is_empty();
        assert!(!warns(&state), "as it was sent");
        write("config/mod.json", b"{\"a\":9}");
        assert!(warns(&state), "changed on the server since");
        state.files.insert("config/mod.json".into(), format!("sha256:{}", sha256(b"{\"a\":9}")));
        assert!(!warns(&state), "an earlier distribution put it there");
        write("config/mod.json", new);
        assert!(!warns(&manifest::State::default()), "already the new one");
    }

    /// `DSE_CONFIGS=<서버 폴더> cargo test -p dse-core look_at_real_configs -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn look_at_real_configs() {
        let root = PathBuf::from(std::env::var("DSE_CONFIGS").expect("DSE_CONFIGS"));
        let all = server_files::settings(&root);
        println!("{} settings files, {} bytes", all.len(), all.iter().map(|f| f.1).sum::<u64>());
        for (path, size) in all {
            let bytes = std::fs::read(root.join(&path)).unwrap();
            match String::from_utf8(bytes) {
                Err(_) => println!("encoding {path}"),
                Ok(t) if has_secret(&path, &t) => println!("secret {path}"),
                _ if size > server_files::MAX_FILE_BYTES => println!("large {path}"),
                _ => {}
            }
        }
    }

    /// 가짜 저장소: 커밋마다 파일 전체를 기억한다
    #[derive(Default)]
    struct Fake {
        public: bool,
        trees: Vec<HashMap<String, String>>,
        commits: Vec<usize>,
        head: usize,
        /// 이만큼은 브랜치를 옮기지 못하게 한다 (다른 커밋이 끼어든 것)
        busy: usize,
    }

    type Shared = Arc<Mutex<Fake>>;

    async fn route(State(f): State<Shared>, req: Request) -> Response {
        let (parts, body) = req.into_parts();
        let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        assert_eq!(parts.headers["authorization"], "Bearer tok");
        let mut f = f.lock().unwrap();
        let path = parts.uri.path().strip_prefix("/repos/o/w").unwrap().to_owned();
        let ok = |v: Value| Json(v).into_response();
        let made = |v: Value| (StatusCode::CREATED, Json(v)).into_response();
        match (&parts.method, path.as_str()) {
            (&Method::GET, "") => ok(json!({ "private": !f.public, "default_branch": "main" })),
            (&Method::GET, "/git/ref/heads/main") => ok(json!({ "object": { "sha": f.head.to_string() } })),
            (&Method::GET, p) if p.starts_with("/git/commits/") => {
                let c: usize = p.rsplit('/').next().unwrap().parse().unwrap();
                ok(json!({ "tree": { "sha": f.commits[c].to_string() } }))
            }
            (&Method::GET, p) if p.starts_with("/contents/") => {
                let index = format!("{}/index.json", &p["/contents/".len()..]);
                match f.trees[f.commits[f.head]].contains_key(&index) {
                    true => ok(json!([{ "name": "files", "sha": "x" }, { "name": "index.json", "sha": index.replace('/', "~") }])),
                    false => StatusCode::NOT_FOUND.into_response(),
                }
            }
            (&Method::GET, p) if p.starts_with("/git/blobs/") => f.trees[f.commits[f.head]][&p["/git/blobs/".len()..].replace('~', "/")].clone().into_response(),
            (&Method::POST, "/git/trees") => {
                let base: usize = v["base_tree"].as_str().unwrap().parse().unwrap();
                let mut t = f.trees[base].clone();
                for e in v["tree"].as_array().unwrap() {
                    let p = e["path"].as_str().unwrap().to_owned();
                    match e["content"].as_str() {
                        Some(c) => drop(t.insert(p, c.to_owned())),
                        None => assert!(t.remove(&p).is_some(), "{p} is not there to delete"),
                    }
                }
                f.trees.push(t);
                made(json!({ "sha": (f.trees.len() - 1).to_string() }))
            }
            (&Method::POST, "/git/commits") => {
                f.commits.push(v["tree"].as_str().unwrap().parse().unwrap());
                made(json!({ "sha": (f.commits.len() - 1).to_string() }))
            }
            (&Method::PATCH, "/git/refs/heads/main") => {
                if f.busy > 0 {
                    f.busy -= 1;
                    return StatusCode::UNPROCESSABLE_ENTITY.into_response();
                }
                f.head = v["sha"].as_str().unwrap().parse().unwrap();
                ok(json!({}))
            }
            (m, p) => panic!("{m} {p}"),
        }
    }

    #[tokio::test]
    async fn sends_only_what_changed_as_one_commit() {
        let first = HashMap::from([("work/dot/snapshot.json".to_owned(), "{}".to_owned())]);
        let fake: Shared = Arc::new(Mutex::new(Fake { trees: vec![first], commits: vec![0], ..Default::default() }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(route).with_state(fake.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        http_client().unwrap();
        let client = reqwest::Client::new();
        let repo = Repo { client: &client, base: &base, name: "o/w", token: "tok" };
        let to = Target { server: "survival".into(), target: SINGLE.into(), minecraft: Some("1.21.1".into()) };
        let config = |path: &str, text: &str| Config { path: path.into(), sha256: sha256(text.as_bytes()), text: text.into() };
        let now = |f: &Shared| {
            let f = f.lock().unwrap();
            (f.trees[f.commits[f.head]].clone(), f.commits.len())
        };

        let big = "x".repeat(CHUNK + 1);
        let all = [config("config/a.toml", "a = 1\n"), config("config/big.txt", &big), config("config/한글.yml", "b: 2\n")];
        let left = [LeftConfig { path: "config/hook.json".into(), reason: "secret" }];
        // 다른 커밋이 끼어들면 다시 한다
        fake.lock().unwrap().busy = 1;
        assert_eq!(send(&repo, &to, &all, &left, &Unseen::default(), "t1").await.unwrap(), (3, 0));
        let (files, commits) = now(&fake);
        assert_eq!(files["configs/survival/server/files/config/한글.yml"], "b: 2\n");
        assert!(files.contains_key("work/dot/snapshot.json"), "other files stay");
        let index: Value = serde_json::from_str(&files["configs/survival/server/index.json"]).unwrap();
        assert_eq!((&index["format"], &index["sentAt"]), (&json!(FORMAT), &json!("t1")));
        assert_eq!((index["files"].as_array().unwrap().len(), &index["left"][0]["reason"]), (3, &json!("secret")));

        // 같은 내용이면 커밋하지 않는다
        assert_eq!(send(&repo, &to, &all, &left, &Unseen::default(), "t2").await.unwrap(), (0, 0));
        assert_eq!(now(&fake).1, commits);
        // 바뀐 것과 없어진 것만
        assert_eq!(send(&repo, &to, &[config("config/a.toml", "a = 2\n"), config("config/big.txt", &big)], &[], &Unseen::default(), "t3").await.unwrap(), (1, 1));
        let (files, _) = now(&fake);
        assert_eq!(files["configs/survival/server/files/config/a.toml"], "a = 2\n");
        assert!(!files.contains_key("configs/survival/server/files/config/한글.yml"));

        // 이번에 읽지 못한 파일은 없어진 것이 아니다: 내용과 목록에 그대로 남는다
        let unseen = Unseen { files: vec!["config/big.txt".into()], partial: false };
        assert_eq!(send(&repo, &to, &[config("config/a.toml", "a = 3\n")], &[], &unseen, "t4").await.unwrap(), (1, 0));
        let (files, _) = now(&fake);
        let index: Value = serde_json::from_str(&files["configs/survival/server/index.json"]).unwrap();
        assert!(files.contains_key("configs/survival/server/files/config/big.txt") && index["files"].as_array().unwrap().len() == 2);
        // 비밀값이 생긴 파일은 폴더를 다 못 봤어도 지운다
        let partial = Unseen { files: Vec::new(), partial: true };
        let hidden = [LeftConfig { path: "config/big.txt".into(), reason: "secret" }];
        assert_eq!(send(&repo, &to, &[config("config/a.toml", "a = 3\n")], &hidden, &partial, "t5").await.unwrap(), (0, 1));

        fake.lock().unwrap().public = true;
        assert!(matches!(send(&repo, &to, &all, &[], &Unseen::default(), "t4").await, Err(CoreError::InvalidInput(_))));
    }
}
