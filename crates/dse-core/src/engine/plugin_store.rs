//! 플러그인 설치 도우미 — Modrinth (운영 로드맵 R6)
//!
//! 퍼블리셔 없이 엔진에서 바로 플러그인을 찾아 넣는다.
//! - 찾기: 이 서버의 소프트웨어(Paper → paper·spigot·bukkit, Velocity → velocity)와 게임 버전에 맞는 플러그인만
//! - 넣기: Modrinth가 알려 준 SHA-512·크기로 검사한 파일만, `cdn.modrinth.com`에서만, `plugins/`에 새 파일로
//!   (같은 이름이 있으면 거부). 실행 중이면 다음 시작 때 적용된다.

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
    /// 꼭 함께 있어야 하는 플러그인 (Modrinth 프로젝트 ID와 이름)
    pub required: Vec<(String, String)>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallPlugin {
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
        JavaSoftware::Vanilla => Err(CoreError::Unsupported("a vanilla server has no plugins".into())),
    }
}

async fn get_json(url: &str, query: &[(&str, String)]) -> CoreResult<Value> {
    let url = reqwest::Url::parse_with_params(url, query).map_err(|e| CoreError::Network(format!("Modrinth address: {e}")))?;
    let resp = http_client()?
        .get(url)
        .send()
        .await
        .map_err(|e| CoreError::Network(format!("Modrinth: {e}")))?;
    if !resp.status().is_success() {
        return Err(CoreError::Network(format!("Modrinth answered {}", resp.status())));
    }
    resp.json().await.map_err(|e| CoreError::Network(format!("Modrinth: {e}")))
}

/// 검색 결과 한 줄
fn hit(v: &Value) -> Option<PluginHit> {
    Some(PluginHit {
        project_id: v["project_id"].as_str()?.to_owned(),
        slug: v["slug"].as_str().unwrap_or_default().to_owned(),
        title: v["title"].as_str()?.to_owned(),
        description: v["description"].as_str().unwrap_or_default().to_owned(),
        author: v["author"].as_str().unwrap_or_default().to_owned(),
        downloads: v["downloads"].as_u64().unwrap_or(0),
        icon_url: v["icon_url"].as_str().filter(|u| u.starts_with("https://")).map(str::to_owned),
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

/// 받을 주소가 Modrinth CDN의 https인지
fn cdn_url(url: &str) -> bool {
    url.strip_prefix("https://").and_then(|rest| rest.split('/').next()) == Some(CDN_HOST)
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

impl Engine {
    fn plugin_target(&self, id: &InstanceId) -> CoreResult<(&'static [&'static str], String)> {
        let software = self.java_software(id)?;
        let loaders = loaders(software)?;
        let version = self
            .instances
            .read()
            .expect("instances lock")
            .get(id)
            .and_then(|r| r.manifest.source.version.clone())
            .ok_or_else(|| CoreError::Unsupported("the server version is unknown".into()))?;
        Ok((loaders, version))
    }

    /// 이 서버에 맞는 플러그인 찾기
    pub async fn search_plugins(&self, who: &Principal, id: &InstanceId, query: &str, offset: u32) -> CoreResult<PluginSearch> {
        authorize(who, Access::Manage)?;
        let (loaders, version) = self.plugin_target(id)?;
        // 프록시는 게임 버전과 상관없이 맞는 경우가 많아 버전 조건을 빼다
        let mut facets = vec![json!(["project_type:plugin"]), json!(loaders.iter().map(|l| format!("categories:{l}")).collect::<Vec<_>>())];
        if loaders != ["velocity"] {
            facets.push(json!([format!("versions:{version}")]));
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
            hits: body["hits"].as_array().map(|h| h.iter().filter_map(hit).collect()).unwrap_or_default(),
            total: body["total_hits"].as_u64().unwrap_or(0),
        })
    }

    /// 한 플러그인의 이 서버에 맞는 버전 (최신 10개)
    pub async fn plugin_versions(&self, who: &Principal, id: &InstanceId, project: &str) -> CoreResult<Vec<PluginVersion>> {
        authorize(who, Access::Manage)?;
        if project.is_empty() || project.len() > 64 || !project.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(CoreError::InvalidInput("bad project id".into()));
        }
        let (loaders, version) = self.plugin_target(id)?;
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

    /// 버전 하나의 대표 파일을 검사해 `plugins/`에 넣는다 (사람만)
    pub async fn install_plugin(&self, who: &Principal, id: &InstanceId, req: InstallPlugin) -> CoreResult<InstalledPlugin> {
        authorize(who, Access::Manage)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        if req.version_id.is_empty() || req.version_id.len() > 64 || !req.version_id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(CoreError::InvalidInput("bad version id".into()));
        }
        let (loaders, version) = self.plugin_target(id)?;
        let v = get_json(&format!("{API}/version/{}", req.version_id), &[]).await?;
        // 이 서버에 맞는 버전인지 다시 확인한다
        let has = |field: &str, wanted: &str| v[field].as_array().is_some_and(|a| a.iter().any(|x| x.as_str() == Some(wanted)));
        if !loaders.iter().any(|l| has("loaders", l)) || (loaders != ["velocity"] && !has("game_versions", &version)) {
            return Err(CoreError::Conflict(format!("this version is not for this server ({version})")));
        }
        let (url, file_name, sha512, size) = primary_file(&v).ok_or_else(|| CoreError::Network("Modrinth gave no file".into()))?;
        if !cdn_url(&url) || !safe_jar_name(&file_name) || size > MAX_PLUGIN_BYTES || sha512.len() != 128 {
            return Err(CoreError::Conflict("Modrinth gave a file this engine does not accept".into()));
        }
        let plugins = self.instance_dir(id).join(SERVER_DIR).join("plugins");
        let target = plugins.join(&file_name);
        if target.exists() || plugins.join(format!("{file_name}.disabled")).exists() {
            return Err(CoreError::Conflict(format!("{file_name} is already in plugins")));
        }
        let resp = http_client()?.get(&url).send().await.map_err(|e| CoreError::Network(format!("download: {e}")))?;
        if !resp.status().is_success() {
            return Err(CoreError::Network(format!("download answered {}", resp.status())));
        }
        let bytes = resp.bytes().await.map_err(|e| CoreError::Network(format!("download: {e}")))?;
        if bytes.len() as u64 != size || sha512_hex(&bytes) != sha512 {
            return Err(CoreError::Conflict("the downloaded file does not match Modrinth's size and hash".into()));
        }
        std::fs::create_dir_all(&plugins).map_err(|e| CoreError::io(&plugins, e))?;
        write_atomic(&target, &bytes).map_err(|e| CoreError::io(&target, e))?;
        let runtime = self.runtime(id);
        self.admin_log(
            who,
            id,
            "plugin.install",
            json!({ "file": file_name, "project": v["project_id"], "version": v["version_number"] }),
        );
        Ok(InstalledPlugin { file: file_name, after_restart: runtime.is_active() })
    }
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
}
