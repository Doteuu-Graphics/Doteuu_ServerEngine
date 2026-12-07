//! 플러그인·모드 설치 도우미 — Modrinth·Hangar (운영 로드맵 R6)
//!
//! 퍼블리셔 없이 엔진에서 바로 플러그인을 찾아 넣는다. 모드 서버(Fabric·NeoForge·Forge)는 Modrinth에서
//! 그 로더·게임 버전의 **서버에서 도는** 모드(`server_side`가 required·optional)를 찾아 `mods/`에 넣는다.
//! - 찾기: 이 서버의 소프트웨어(Paper → paper·spigot·bukkit / Hangar `PAPER`, Velocity → velocity / `VELOCITY`)와
//!   게임 버전에 맞는 플러그인만
//! - 넣기: 출처가 알려 준 해시(Modrinth SHA-512, Hangar SHA-256)·크기로 검사한 파일만, 공식 CDN
//!   (`cdn.modrinth.com`, `hangarcdn.papermc.io`)에서만, `plugins/`에 새 파일로 (같은 이름이 있으면 거부).
//!   Hangar에서 외부 주소로만 받는 판은 해시가 없어 넣지 않는다. 실행 중이면 다음 시작 때 적용된다.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Engine;
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    instance::{JavaSoftware, SERVER_DIR},
    provision::http_client,
    util::write_atomic,
};

const API: &str = "https://api.modrinth.com/v2";
const CDN_HOST: &str = "cdn.modrinth.com";
const HANGAR_API: &str = "https://hangar.papermc.io/api/v1";
const HANGAR_CDN_HOST: &str = "hangarcdn.papermc.io";

/// 플러그인을 찾을 곳
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginSource {
    #[default]
    Modrinth,
    /// PaperMC의 플러그인 저장소
    Hangar,
}

impl PluginSource {
    fn label(self) -> &'static str {
        match self {
            PluginSource::Modrinth => "Modrinth",
            PluginSource::Hangar => "Hangar",
        }
    }
}
const MAX_PLUGIN_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginHit {
    pub project_id: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub author: String,
    pub downloads: u64,
    pub icon_url: Option<String>,
    /// 출처 사이트의 플러그인 페이지
    pub page_url: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSearch {
    pub hits: Vec<PluginHit>,
    pub total: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginVersion {
    pub id: String,
    pub name: String,
    pub version_number: String,
    pub published: String,
    /// `release`, `beta`, `alpha`
    pub version_type: String,
    pub file_name: String,
    pub size: u64,
    /// 꼭 함께 있어야 하는 플러그인 (출처의 프로젝트 ID와 이름)
    pub required: Vec<(String, String)>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallPlugin {
    #[serde(default)]
    pub source: PluginSource,
    pub version_id: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledPlugin {
    pub file: String,
    /// 서버가 실행 중이라 다음 시작 때 적용됨
    pub after_restart: bool,
}

/// 서버 소프트웨어가 읽는 Modrinth 로더 이름
fn loaders(software: JavaSoftware) -> CoreResult<&'static [&'static str]> {
    match software {
        JavaSoftware::Paper => Ok(&["paper", "spigot", "bukkit"]),
        JavaSoftware::Velocity => Ok(&["velocity"]),
        JavaSoftware::Fabric => Ok(&["fabric"]),
        JavaSoftware::NeoForge => Ok(&["neoforge"]),
        JavaSoftware::Forge => Ok(&["forge"]),
        JavaSoftware::Vanilla => Err(CoreError::Unsupported("a vanilla server has no plugins".into())),
    }
}

/// 찾을 대상: 로더 이름, 게임 버전, 모드 서버인지
struct Target {
    loaders: &'static [&'static str],
    version: String,
    mods: bool,
}

impl Target {
    /// 넣을 폴더 (`plugins`, `mods`)
    fn folder(&self) -> &'static str {
        if self.mods { "mods" } else { "plugins" }
    }

    /// Modrinth 프로젝트 종류
    fn project_type(&self) -> &'static str {
        if self.mods { "mod" } else { "plugin" }
    }
}

/// Hangar 플랫폼 이름
fn hangar_platform(loaders: &[&str]) -> &'static str {
    if loaders == ["velocity"] { "VELOCITY" } else { "PAPER" }
}

async fn get_json_from(source: PluginSource, url: &str, query: &[(&str, String)]) -> CoreResult<Value> {
    let who = source.label();
    let url = reqwest::Url::parse_with_params(url, query).map_err(|e| CoreError::Network(format!("{who} address: {e}")))?;
    let resp = http_client()?
        .get(url)
        .send()
        .await
        .map_err(|e| CoreError::Network(format!("{who}: {e}")))?;
    if !resp.status().is_success() {
        return Err(CoreError::Network(format!("{who} answered {}", resp.status())));
    }
    resp.json().await.map_err(|e| CoreError::Network(format!("{who}: {e}")))
}

async fn get_json(url: &str, query: &[(&str, String)]) -> CoreResult<Value> {
    get_json_from(PluginSource::Modrinth, url, query).await
}

/// Hangar 검색 결과 한 줄
fn hangar_hit(v: &Value) -> Option<PluginHit> {
    let owner = v["namespace"]["owner"].as_str().unwrap_or_default();
    let slug = v["namespace"]["slug"].as_str()?;
    Some(PluginHit {
        project_id: v["id"].as_u64()?.to_string(),
        slug: slug.to_owned(),
        title: v["name"].as_str()?.to_owned(),
        description: v["description"].as_str().unwrap_or_default().to_owned(),
        author: owner.to_owned(),
        downloads: v["stats"]["downloads"].as_u64().unwrap_or(0),
        icon_url: v["avatarUrl"].as_str().filter(|u| u.starts_with("https://")).map(str::to_owned),
        page_url: format!("https://hangar.papermc.io/{owner}/{slug}"),
    })
}

/// Hangar 판의 이 플랫폼 파일: (주소, 이름, sha256, 크기). 외부 주소로만 받는 판은 없음
fn hangar_file(v: &Value, platform: &str) -> Option<(String, String, String, u64)> {
    let d = &v["downloads"][platform];
    if !d["externalUrl"].is_null() {
        return None;
    }
    Some((
        d["downloadUrl"].as_str()?.to_owned(),
        d["fileInfo"]["name"].as_str()?.to_owned(),
        d["fileInfo"]["sha256Hash"].as_str()?.to_ascii_lowercase(),
        d["fileInfo"]["sizeBytes"].as_u64()?,
    ))
}

/// Hangar 채널 → `release`·`beta`·`alpha`
fn hangar_type(v: &Value) -> &'static str {
    let channel = v["channel"]["name"].as_str().unwrap_or_default().to_ascii_lowercase();
    match channel.as_str() {
        "release" | "stable" => "release",
        c if c.contains("alpha") => "alpha",
        _ => "beta",
    }
}

fn hangar_version(v: &Value, platform: &str) -> Option<PluginVersion> {
    let (_, file_name, _, size) = hangar_file(v, platform)?;
    let name = v["name"].as_str()?.to_owned();
    Some(PluginVersion {
        id: v["id"].as_u64()?.to_string(),
        name: name.clone(),
        version_number: name,
        published: v["createdAt"].as_str().unwrap_or_default().to_owned(),
        version_type: hangar_type(v).to_owned(),
        file_name,
        size,
        required: v["pluginDependencies"][platform]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|d| d["required"] == true)
            .filter_map(|d| {
                let name = d["name"].as_str()?.to_owned();
                Some((d["projectId"].as_u64().map(|n| n.to_string()).unwrap_or_else(|| name.clone()), name))
            })
            .collect(),
    })
}

/// 정식 판을 앞세우되, 그보다 새 시험판도 몇 개 보여 준다 (최신 10개)
fn merge_hangar(releases: &[Value], all: &[Value], platform: &str) -> Vec<PluginVersion> {
    let mut seen = std::collections::HashSet::new();
    let mut list: Vec<(String, PluginVersion)> = Vec::new();
    let has_release = !releases.is_empty();
    let mut others = 0;
    for v in releases.iter().chain(all) {
        let Some(pv) = hangar_version(v, platform) else { continue };
        if !seen.insert(pv.id.clone()) {
            continue;
        }
        if has_release && pv.version_type != "release" {
            if others >= 3 {
                continue;
            }
            others += 1;
        }
        list.push((pv.published.clone(), pv));
    }
    list.sort_by(|a, b| b.0.cmp(&a.0));
    list.into_iter().take(10).map(|(_, v)| v).collect()
}

/// 검색 결과 한 줄 (`kind`는 `plugin`·`mod`, 페이지 주소에 쓴다)
fn hit(v: &Value, kind: &str) -> Option<PluginHit> {
    Some(PluginHit {
        project_id: v["project_id"].as_str()?.to_owned(),
        slug: v["slug"].as_str().unwrap_or_default().to_owned(),
        title: v["title"].as_str()?.to_owned(),
        description: v["description"].as_str().unwrap_or_default().to_owned(),
        author: v["author"].as_str().unwrap_or_default().to_owned(),
        downloads: v["downloads"].as_u64().unwrap_or(0),
        icon_url: v["icon_url"].as_str().filter(|u| u.starts_with("https://")).map(str::to_owned),
        page_url: format!("https://modrinth.com/{kind}/{}", v["slug"].as_str().unwrap_or_default()),
    })
}

/// 버전의 대표 파일 (primary, 없으면 첫 jar): (주소, 이름, sha512, 크기)
fn primary_file(v: &Value) -> Option<(String, String, String, u64)> {
    let files = v["files"].as_array()?;
    let f = files.iter().find(|f| f["primary"] == true).or_else(|| files.iter().find(|f| f["filename"].as_str().is_some_and(|n| n.ends_with(".jar"))))?;
    Some((
        f["url"].as_str()?.to_owned(),
        f["filename"].as_str()?.to_owned(),
        f["hashes"]["sha512"].as_str()?.to_ascii_lowercase(),
        f["size"].as_u64()?,
    ))
}

/// 받을 주소가 그 출처 CDN의 https인지
fn cdn_url_of(url: &str, host: &str) -> bool {
    url.strip_prefix("https://").and_then(|rest| rest.split('/').next()) == Some(host)
}

fn cdn_url(url: &str) -> bool {
    cdn_url_of(url, CDN_HOST)
}

/// 플러그인 파일 이름으로 써도 되는지 (경로·숨김·이상한 글자 없음, .jar)
fn safe_jar_name(name: &str) -> bool {
    name.ends_with(".jar")
        && name.len() <= 128
        && !name.starts_with('.')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'))
}

fn sha512_hex(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA512, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Modrinth 판(`/version/{id}` 응답)이 대상에 맞는지 확인하고 대표 파일을 받아 해시를 검사한다.
/// 반환: (파일 이름, 내용)
async fn fetch_modrinth_file(v: &Value, target: &Target) -> CoreResult<(String, Vec<u8>)> {
    let has = |field: &str, wanted: &str| v[field].as_array().is_some_and(|a| a.iter().any(|x| x.as_str() == Some(wanted)));
    let (loaders, version) = (target.loaders, target.version.as_str());
    if !loaders.iter().any(|l| has("loaders", l)) || (loaders != ["velocity"] && !has("game_versions", version)) {
        return Err(CoreError::Conflict(format!("this version is not for this server ({version})")));
    }
    let (url, file_name, sha512, size) = primary_file(v).ok_or_else(|| CoreError::Network("Modrinth gave no file".into()))?;
    if !cdn_url(&url) || !safe_jar_name(&file_name) || size > MAX_PLUGIN_BYTES || sha512.len() != 128 {
        return Err(CoreError::Conflict("Modrinth gave a file this engine does not accept".into()));
    }
    let bytes = download(&url).await?;
    if bytes.len() as u64 != size || sha512_hex(&bytes) != sha512 {
        return Err(CoreError::Conflict("the downloaded file does not match Modrinth's size and hash".into()));
    }
    Ok((file_name, bytes))
}

/// 받은 파일을 폴더에 새 파일로 넣는다 (같은 이름이 있으면 꺼진 것까지 거부)
fn place_new(dir: &std::path::Path, folder: &str, file_name: &str, bytes: &[u8]) -> CoreResult<()> {
    let target = dir.join(file_name);
    if target.exists() || dir.join(format!("{file_name}.disabled")).exists() {
        return Err(CoreError::Conflict(format!("{file_name} is already in {folder}")));
    }
    std::fs::create_dir_all(dir).map_err(|e| CoreError::io(dir, e))?;
    write_atomic(&target, bytes).map_err(|e| CoreError::io(&target, e))
}

/// 새 Fabric 서버에 Fabric API(거의 모든 Fabric 모드가 필요로 한다)의 이 게임 버전 최신 정식판을 넣는다.
/// 반환: 넣은 파일 이름. 맞는 판이 아직 없으면 없음.
pub(super) async fn add_fabric_api(server_dir: &std::path::Path, game: &str) -> CoreResult<Option<String>> {
    add_mod(server_dir, "fabric-api", "fabric", game).await
}

/// Modrinth 프로젝트의 이 로더·게임 버전 최신 정식판(없으면 가장 새 판). 없으면 없음.
pub(super) async fn mod_version(project: &str, loader: &str, game: &str) -> CoreResult<Option<Value>> {
    let list = get_json(
        &format!("{API}/project/{project}/version"),
        &[("loaders", json!([loader]).to_string()), ("game_versions", json!([game]).to_string())],
    )
    .await?;
    Ok(list
        .as_array()
        .and_then(|a| a.iter().find(|v| v["version_type"] == "release").or(a.first()))
        .cloned())
}

/// 모드 서버에 Modrinth 모드 하나를 넣는다 (해시 확인). 반환: 넣은 파일 이름. 맞는 판이 없으면 없음.
pub(super) async fn add_mod(server_dir: &std::path::Path, project: &str, loader: &'static str, game: &str) -> CoreResult<Option<String>> {
    let loaders: &'static [&'static str] = match loader {
        "fabric" => &["fabric"],
        "neoforge" => &["neoforge"],
        "forge" => &["forge"],
        _ => return Err(CoreError::Internal(format!("unknown mod loader {loader}"))),
    };
    let Some(v) = mod_version(project, loader, game).await? else {
        return Ok(None);
    };
    let target = Target { loaders, version: game.to_owned(), mods: true };
    let (file_name, bytes) = fetch_modrinth_file(&v, &target).await?;
    place_new(&server_dir.join("mods"), "mods", &file_name, &bytes)?;
    Ok(Some(file_name))
}

impl Engine {
    fn plugin_target(&self, id: &InstanceId) -> CoreResult<Target> {
        let software = self.java_software(id)?;
        let loaders = loaders(software)?;
        let version = self
            .instances
            .read()
            .expect("instances lock")
            .get(id)
            .and_then(|r| r.manifest.source.version.clone())
            .ok_or_else(|| CoreError::Unsupported("the server version is unknown".into()))?;
        Ok(Target { loaders, version, mods: software.is_mod_server() })
    }

    /// 이 서버에 맞는 플러그인(모드 서버는 모드) 찾기
    pub async fn search_plugins(&self, who: &Principal, id: &InstanceId, source: PluginSource, query: &str, offset: u32) -> CoreResult<PluginSearch> {
        authorize(who, Access::Manage)?;
        let target = self.plugin_target(id)?;
        let (loaders, version) = (target.loaders, target.version.clone());
        if source == PluginSource::Hangar && target.mods {
            return Err(CoreError::Unsupported("Hangar has plugins only; find mods on Modrinth".into()));
        }
        if source == PluginSource::Hangar {
            let mut q = vec![
                ("q", query.chars().take(100).collect::<String>()),
                ("platform", hangar_platform(loaders).to_owned()),
                ("limit", "20".to_owned()),
                ("offset", offset.min(1000).to_string()),
            ];
            if loaders != ["velocity"] {
                q.push(("version", version));
            }
            if query.trim().is_empty() {
                q.push(("sort", "-downloads".to_owned()));
            }
            let body = get_json_from(source, &format!("{HANGAR_API}/projects"), &q).await?;
            return Ok(PluginSearch {
                hits: body["result"].as_array().map(|h| h.iter().filter_map(hangar_hit).collect()).unwrap_or_default(),
                total: body["pagination"]["count"].as_u64().unwrap_or(0),
            });
        }
        // 프록시는 게임 버전과 상관없이 맞는 경우가 많아 버전 조건을 빼다
        let mut facets = vec![
            json!([format!("project_type:{}", target.project_type())]),
            json!(loaders.iter().map(|l| format!("categories:{l}")).collect::<Vec<_>>()),
        ];
        if loaders != ["velocity"] {
            facets.push(json!([format!("versions:{version}")]));
        }
        if target.mods {
            // 클라이언트 전용 모드(미니맵·셰이더 등)는 서버에 넣어도 소용없다
            facets.push(json!(["server_side:required", "server_side:optional"]));
        }
        let body = get_json(
            &format!("{API}/search"),
            &[
                ("query", query.chars().take(100).collect()),
                ("facets", Value::Array(facets).to_string()),
                ("index", if query.trim().is_empty() { "downloads".into() } else { "relevance".into() }),
                ("limit", "20".into()),
                ("offset", offset.min(1000).to_string()),
            ],
        )
        .await?;
        Ok(PluginSearch {
            hits: body["hits"].as_array().map(|h| h.iter().filter_map(|v| hit(v, target.project_type())).collect()).unwrap_or_default(),
            total: body["total_hits"].as_u64().unwrap_or(0),
        })
    }

    /// 한 플러그인의 이 서버에 맞는 버전 (최신 10개)
    pub async fn plugin_versions(&self, who: &Principal, id: &InstanceId, source: PluginSource, project: &str) -> CoreResult<Vec<PluginVersion>> {
        authorize(who, Access::Manage)?;
        if project.is_empty() || project.len() > 64 || !project.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(CoreError::InvalidInput("bad project id".into()));
        }
        let target = self.plugin_target(id)?;
        let (loaders, version) = (target.loaders, target.version.clone());
        if source == PluginSource::Hangar && target.mods {
            return Err(CoreError::Unsupported("Hangar has plugins only; find mods on Modrinth".into()));
        }
        if source == PluginSource::Hangar {
            if !project.chars().all(|c| c.is_ascii_digit()) {
                return Err(CoreError::InvalidInput("bad project id".into()));
            }
            let platform = hangar_platform(loaders);
            let mut q = vec![("platform", platform.to_owned()), ("limit", "10".to_owned())];
            if loaders != ["velocity"] {
                q.push(("platformVersion", version));
            }
            let url = format!("{HANGAR_API}/projects/{project}/versions");
            let all = get_json_from(source, &url, &q).await?;
            q.push(("channel", "Release".to_owned()));
            let releases = get_json_from(source, &url, &q).await.unwrap_or(Value::Null);
            let list = |v: &Value| v["result"].as_array().cloned().unwrap_or_default();
            return Ok(merge_hangar(&list(&releases), &list(&all), platform));
        }
        let mut query = vec![("loaders", json!(loaders).to_string())];
        if loaders != ["velocity"] {
            query.push(("game_versions", json!([version]).to_string()));
        }
        let body = get_json(&format!("{API}/project/{project}/version"), &query).await?;
        let versions: Vec<&Value> = body.as_array().map(|a| a.iter().take(10).collect()).unwrap_or_default();
        // 필수 의존 플러그인의 이름
        let required_ids: Vec<String> = versions
            .iter()
            .flat_map(|v| v["dependencies"].as_array().into_iter().flatten())
            .filter(|d| d["dependency_type"] == "required")
            .filter_map(|d| d["project_id"].as_str().map(str::to_owned))
            .collect();
        let mut names = std::collections::HashMap::new();
        if !required_ids.is_empty() {
            let mut ids = required_ids.clone();
            ids.sort();
            ids.dedup();
            if let Ok(projects) = get_json(&format!("{API}/projects"), &[("ids", json!(ids).to_string())]).await {
                for p in projects.as_array().into_iter().flatten() {
                    if let (Some(i), Some(t)) = (p["id"].as_str(), p["title"].as_str()) {
                        names.insert(i.to_owned(), t.to_owned());
                    }
                }
            }
        }
        Ok(versions
            .into_iter()
            .filter_map(|v| {
                let (_, file_name, _, size) = primary_file(v)?;
                Some(PluginVersion {
                    id: v["id"].as_str()?.to_owned(),
                    name: v["name"].as_str().unwrap_or_default().to_owned(),
                    version_number: v["version_number"].as_str().unwrap_or_default().to_owned(),
                    published: v["date_published"].as_str().unwrap_or_default().to_owned(),
                    version_type: v["version_type"].as_str().unwrap_or("release").to_owned(),
                    file_name,
                    size,
                    required: v["dependencies"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|d| d["dependency_type"] == "required")
                        .filter_map(|d| d["project_id"].as_str())
                        .map(|p| (p.to_owned(), names.get(p).cloned().unwrap_or_else(|| p.to_owned())))
                        .collect(),
                })
            })
            .collect())
    }

    /// 버전 하나의 대표 파일을 검사해 `plugins/`(모드 서버는 `mods/`)에 넣는다 (사람만)
    pub async fn install_plugin(&self, who: &Principal, id: &InstanceId, req: InstallPlugin) -> CoreResult<InstalledPlugin> {
        authorize(who, Access::Manage)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        if req.version_id.is_empty() || req.version_id.len() > 64 || !req.version_id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(CoreError::InvalidInput("bad version id".into()));
        }
        let target = self.plugin_target(id)?;
        if req.source == PluginSource::Hangar {
            if target.mods {
                return Err(CoreError::Unsupported("Hangar has plugins only; find mods on Modrinth".into()));
            }
            return self.install_hangar(who, id, target.loaders, &target.version, &req.version_id).await;
        }
        let v = get_json(&format!("{API}/version/{}", req.version_id), &[]).await?;
        // 이 서버에 맞는 버전인지 다시 확인하고 받는다
        let (file_name, bytes) = fetch_modrinth_file(&v, &target).await?;
        let folder = target.folder();
        place_new(&self.instance_dir(id).join(SERVER_DIR).join(folder), folder, &file_name, &bytes)?;
        let runtime = self.runtime(id);
        self.admin_log(
            who,
            id,
            if target.mods { "mod.install" } else { "plugin.install" },
            json!({ "source": "modrinth", "file": file_name, "project": v["project_id"], "version": v["version_number"] }),
        );
        Ok(InstalledPlugin { file: file_name, after_restart: runtime.is_active() })
    }

    async fn install_hangar(&self, who: &Principal, id: &InstanceId, loaders: &[&str], version: &str, version_id: &str) -> CoreResult<InstalledPlugin> {
        if !version_id.chars().all(|c| c.is_ascii_digit()) {
            return Err(CoreError::InvalidInput("bad version id".into()));
        }
        let platform = hangar_platform(loaders);
        let v = get_json_from(PluginSource::Hangar, &format!("{HANGAR_API}/versions/{version_id}"), &[]).await?;
        // 이 서버에 맞는 판인지 다시 확인한다
        let fits = v["platformDependencies"][platform].as_array().is_some_and(|a| loaders == ["velocity"] || a.iter().any(|x| x.as_str() == Some(version)));
        if !fits {
            return Err(CoreError::Conflict(format!("this version is not for this server ({version})")));
        }
        let (url, file_name, sha256, size) = hangar_file(&v, platform)
            .ok_or_else(|| CoreError::Conflict("Hangar only links this version from another site; get it there".into()))?;
        if !cdn_url_of(&url, HANGAR_CDN_HOST) || !safe_jar_name(&file_name) || size > MAX_PLUGIN_BYTES || sha256.len() != 64 {
            return Err(CoreError::Conflict("Hangar gave a file this engine does not accept".into()));
        }
        let plugins = self.instance_dir(id).join(SERVER_DIR).join("plugins");
        if plugins.join(&file_name).exists() || plugins.join(format!("{file_name}.disabled")).exists() {
            return Err(CoreError::Conflict(format!("{file_name} is already in plugins")));
        }
        let bytes = download(&url).await?;
        if bytes.len() as u64 != size || sha256_hex(&bytes) != sha256 {
            return Err(CoreError::Conflict("the downloaded file does not match Hangar's size and hash".into()));
        }
        place_new(&plugins, "plugins", &file_name, &bytes)?;
        let runtime = self.runtime(id);
        self.admin_log(
            who,
            id,
            "plugin.install",
            json!({ "source": "hangar", "file": file_name, "project": v["projectId"], "version": v["name"] }),
        );
        Ok(InstalledPlugin { file: file_name, after_restart: runtime.is_active() })
    }
}

async fn download(url: &str) -> CoreResult<Vec<u8>> {
    let resp = http_client()?.get(url).send().await.map_err(|e| CoreError::Network(format!("download: {e}")))?;
    if !resp.status().is_success() {
        return Err(CoreError::Network(format!("download answered {}", resp.status())));
    }
    Ok(resp.bytes().await.map_err(|e| CoreError::Network(format!("download: {e}")))?.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_modrinth_cdn_and_plain_jar_names() {
        assert!(cdn_url("https://cdn.modrinth.com/data/abc/versions/1/LuckPerms.jar"));
        assert!(!cdn_url("http://cdn.modrinth.com/x.jar"));
        assert!(!cdn_url("https://cdn.modrinth.com.example.org/x.jar"));
        assert!(safe_jar_name("LuckPerms-Bukkit-5.4.150.jar"));
        assert!(!safe_jar_name("../evil.jar") && !safe_jar_name(".hidden.jar") && !safe_jar_name("a.zip"));
    }

    #[test]
    fn picks_the_primary_file() {
        let v = json!({ "files": [
            { "url": "https://cdn.modrinth.com/a-sources.jar", "filename": "a-sources.jar", "hashes": { "sha512": "AA" }, "size": 1, "primary": false },
            { "url": "https://cdn.modrinth.com/a.jar", "filename": "a.jar", "hashes": { "sha512": "BB" }, "size": 2, "primary": true }
        ]});
        assert_eq!(primary_file(&v), Some(("https://cdn.modrinth.com/a.jar".into(), "a.jar".into(), "bb".into(), 2)));
        assert_eq!(sha512_hex(b"").len(), 128);
        assert!(loaders(JavaSoftware::Vanilla).is_err());
    }

    fn hangar_v(id: u64, channel: &str, at: &str, external: bool) -> Value {
        json!({
            "id": id, "name": format!("1.{id}"), "createdAt": at, "channel": { "name": channel },
            "downloads": { "PAPER": {
                "fileInfo": { "name": format!("Demo-1.{id}.jar"), "sizeBytes": 10, "sha256Hash": "AB" },
                "externalUrl": if external { json!("https://example.com/x.jar") } else { Value::Null },
                "downloadUrl": if external { Value::Null } else { json!(format!("https://hangarcdn.papermc.io/plugins/o/Demo/versions/1.{id}/PAPER/Demo-1.{id}.jar")) }
            } },
            "pluginDependencies": { "PAPER": [
                { "name": "Vault", "projectId": null, "required": true },
                { "name": "ViaBackwards", "projectId": 12, "required": false }
            ] }
        })
    }

    #[test]
    fn hangar_answers_are_read() {
        let hit = hangar_hit(&json!({
            "id": 31, "name": "ViaVersion", "namespace": { "owner": "ViaVersion", "slug": "ViaVersion" },
            "stats": { "downloads": 5 }, "description": "d", "avatarUrl": "https://hangarcdn.papermc.io/avatars/project/31.webp"
        }))
        .unwrap();
        assert_eq!((hit.project_id.as_str(), hit.page_url.as_str()), ("31", "https://hangar.papermc.io/ViaVersion/ViaVersion"));
        assert_eq!(hangar_platform(&["velocity"]), "VELOCITY");
        assert_eq!(hangar_platform(&["paper", "spigot", "bukkit"]), "PAPER");

        let v = hangar_version(&hangar_v(2, "Release", "2026-01-02", false), "PAPER").unwrap();
        assert_eq!((v.version_type.as_str(), v.file_name.as_str(), v.size), ("release", "Demo-1.2.jar", 10));
        assert_eq!(v.required, [("Vault".to_owned(), "Vault".to_owned())]);
        assert_eq!(hangar_file(&hangar_v(2, "Release", "x", false), "PAPER").unwrap().2, "ab");
        // only linked elsewhere: no hash, not offered
        assert!(hangar_version(&hangar_v(3, "Release", "x", true), "PAPER").is_none());
        assert!(hangar_version(&hangar_v(2, "Release", "x", false), "VELOCITY").is_none());
        assert!(cdn_url_of("https://hangarcdn.papermc.io/plugins/a.jar", HANGAR_CDN_HOST));
        assert!(!cdn_url_of("https://hangarcdn.papermc.io.example.org/a.jar", HANGAR_CDN_HOST));
        assert_eq!(sha256_hex(b"").len(), 64);
    }

    #[test]
    fn hangar_releases_lead_with_a_few_newer_tests() {
        let releases = [hangar_v(1, "Release", "2026-01-01", false), hangar_v(2, "Release", "2026-01-02", false)];
        let all: Vec<Value> = (3..9).rev().map(|n| hangar_v(n, "Snapshot", &format!("2026-02-0{n}"), false)).chain(releases.iter().cloned()).collect();
        let list = merge_hangar(&releases, &all, "PAPER");
        let ids: Vec<&str> = list.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(ids, ["8", "7", "6", "2", "1"]);
        // no release at all: every test build is shown
        assert_eq!(merge_hangar(&[], &all, "PAPER").len(), 8);
    }
}
