//! 자바 네트워크(Velocity 프록시 + Paper 서버) 설정 파일 편집과 Geyser·Floodgate 받기 (M6-d).
//! 명세: docs/specs/M6_JAVA.md §12
//!
//! - `velocity.toml`: 서버 목록·기본 서버·`modern` 전달 (주석·순서 보존, toml_edit)
//! - Paper `config/paper-global.yml`: `proxies.velocity` (줄 단위 편집 — 서버가 만든 블록 형식만 다룬다)
//! - Geyser `config.yml`: 베드락 포트, 인증 방식
//! - 모드 서버(2026-12-07): Fabric은 FabricProxy-Lite(`config/FabricProxy-Lite.toml`의 `secret`), NeoForge·Forge는
//!   Proxy Compatible Forge(`config/proxy-compatible-forge.toml`의 `[forwarding]` `enabled`·`mode`·`secret`).
//!   키 이름은 두 모드의 jar(FabricProxy-Lite 2.12.0, PCF 1.3.1)에서 확인했다.
//!
//! 전달 비밀값(`forwarding.secret`)은 파일 사이에서만 옮기고 로그·API에 내보내지 않는다 (Core C-3).

use serde::Serialize;
use serde_json::Value;
use toml_edit::{Array, DocumentMut, Item, Table, value};

use crate::{CoreError, CoreResult, instance::JavaSoftware};

const GEYSER_API: &str = "https://download.geysermc.org/v2/projects";

fn invalid(file: &str, why: impl std::fmt::Display) -> CoreError {
    CoreError::InvalidInput(format!("cannot edit {file}: {why}"))
}

/// Velocity 서버 이름: 영문 소문자·숫자·`-`·`_` 1~32자
pub fn is_valid_server_key(key: &str) -> bool {
    (1..=32).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// `velocity.toml`을 네트워크에 맞춘다: `modern` 전달, 서버 목록(모두 이 PC의 127.0.0.1), 처음 접속할 서버,
/// 예시로 들어 있는 forced-hosts 제거. 나머지 설정·주석은 그대로 둔다.
pub fn velocity_link(text: &str, servers: &[(String, u16)], first: &str) -> CoreResult<String> {
    let file = "velocity.toml";
    if servers.is_empty() || !servers.iter().any(|(k, _)| k == first) {
        return Err(invalid(file, "the first server must be one of the servers"));
    }
    if let Some((bad, _)) = servers.iter().find(|(k, _)| !is_valid_server_key(k) || k == "try") {
        return Err(invalid(file, format!("bad server name {bad}")));
    }
    let mut doc: DocumentMut = text.parse().map_err(|e| invalid(file, e))?;
    doc["player-info-forwarding-mode"] = value("modern");
    if doc.get("forwarding-secret-file").is_none() {
        doc["forwarding-secret-file"] = value("forwarding.secret");
    }
    let mut table = Table::new();
    for (key, port) in servers {
        table[key.as_str()] = value(format!("127.0.0.1:{port}"));
    }
    let mut order = Array::new();
    order.push(first);
    for (key, _) in servers.iter().filter(|(k, _)| k != first) {
        order.push(key.as_str());
    }
    table["try"] = value(order);
    // 원래 표의 머리 주석(설명)은 살린다
    if let Some(old) = doc.get("servers").and_then(Item::as_table) {
        *table.decor_mut() = old.decor().clone();
    }
    doc["servers"] = Item::Table(table);
    let mut hosts = Table::new();
    if let Some(old) = doc.get("forced-hosts").and_then(Item::as_table) {
        *hosts.decor_mut() = old.decor().clone();
    }
    doc["forced-hosts"] = Item::Table(hosts);
    Ok(doc.to_string())
}

/// `velocity.toml`의 `bind`가 실제로 쓰는 포트(`--port`)를 가리키게 한다. 주소 부분은 그대로 둔다.
/// 엔진은 Velocity를 `--port`로 띄우지만, `bind`를 읽는 플러그인(예: Simple Voice Chat의 `port=-1`)은
/// 파일에 남은 옛 포트(기본 25565)를 따라가므로 파일도 맞춘다. 이미 맞으면 `None`.
pub fn velocity_bind(text: &str, port: u16) -> CoreResult<Option<String>> {
    let file = "velocity.toml";
    let mut doc: DocumentMut = text.parse().map_err(|e| invalid(file, e))?;
    let current = doc.get("bind").and_then(Item::as_str).unwrap_or("");
    let host = match current.rsplit_once(':') {
        Some((h, _)) if !h.is_empty() => h.to_owned(),
        _ => "0.0.0.0".to_owned(),
    };
    let want = format!("{host}:{port}");
    if current == want {
        return Ok(None);
    }
    let decor = doc.get("bind").and_then(Item::as_value).map(|v| v.decor().clone());
    doc["bind"] = value(want);
    if let (Some(d), Some(v)) = (decor, doc.get_mut("bind").and_then(Item::as_value_mut)) {
        *v.decor_mut() = d;
    }
    Ok(Some(doc.to_string()))
}

/// 들여쓰기 블록 YAML에서 `path`의 스칼라 값을 바꾼다. 서버가 만든 설정 파일(블록 매핑, 공백 들여쓰기)만 다룬다.
/// 경로를 찾지 못하면 오류 — 형식이 바뀐 새 버전이면 고치지 않고 알린다.
pub fn yaml_set(text: &str, path: &[&str], new_value: &str, file: &str) -> CoreResult<String> {
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut out = String::with_capacity(text.len() + 32);
    let mut done = false;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\r', '\n']);
        let trimmed = body.trim_start();
        if done || trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('-') {
            out.push_str(line);
            continue;
        }
        let indent = body.len() - trimmed.len();
        let Some((key, rest)) = trimmed.split_once(':') else {
            out.push_str(line);
            continue;
        };
        let key = key.trim().trim_matches(['\'', '"']).to_owned();
        while stack.last().is_some_and(|(i, _)| *i >= indent) {
            stack.pop();
        }
        let matches = stack.len() + 1 == path.len()
            && stack.iter().zip(path).all(|((_, k), p)| k == p)
            && key == path[path.len() - 1];
        if matches && !rest.trim().is_empty() {
            let ending = &line[body.len()..];
            out.push_str(&body[..indent]);
            out.push_str(&format!("{key}: {new_value}"));
            out.push_str(ending);
            done = true;
            continue;
        }
        stack.push((indent, key));
        out.push_str(line);
    }
    if done {
        Ok(out)
    } else {
        Err(invalid(file, format!("{} not found", path.join("."))))
    }
}

/// [`yaml_set`]과 같은 규칙으로 `path`의 스칼라 값을 읽는다 (따옴표·주석 제외)
pub fn yaml_get(text: &str, path: &[&str]) -> Option<String> {
    let mut stack: Vec<(usize, String)> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('-') {
            continue;
        }
        let indent = line.len() - trimmed.len();
        let Some((key, rest)) = trimmed.split_once(':') else { continue };
        let key = key.trim().trim_matches(['\'', '"']).to_owned();
        while stack.last().is_some_and(|(i, _)| *i >= indent) {
            stack.pop();
        }
        if stack.len() + 1 == path.len() && stack.iter().zip(path).all(|((_, k), p)| k == p) && key == path[path.len() - 1] {
            let value = rest.split(" #").next().unwrap_or("").trim().trim_matches(['\'', '"']);
            return (!value.is_empty()).then(|| value.to_owned());
        }
        stack.push((indent, key));
    }
    None
}

/// Geyser 설정의 베드락 포트
pub fn geyser_port(text: &str) -> Option<u16> {
    yaml_get(text, &["bedrock", "port"])?.parse().ok()
}

/// YAML 작은따옴표 문자열
pub fn yaml_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Paper가 Velocity의 `modern` 전달을 받게 한다 (`config/paper-global.yml`)
pub fn paper_velocity(text: &str, secret: &str) -> CoreResult<String> {
    let file = "paper-global.yml";
    if secret.is_empty() || secret.chars().any(char::is_control) {
        return Err(invalid(file, "bad forwarding secret"));
    }
    let text = yaml_set(text, &["proxies", "velocity", "enabled"], "true", file)?;
    let text = yaml_set(&text, &["proxies", "velocity", "online-mode"], "true", file)?;
    yaml_set(&text, &["proxies", "velocity", "secret"], &yaml_quote(secret), file)
}

/// 모드 서버가 Velocity `modern` 전달을 받게 하는 Modrinth 모드
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxyMod {
    pub project: &'static str,
    pub title: &'static str,
    pub loader: &'static str,
    /// 서버 폴더 기준 설정 파일 (전달 비밀값이 들어간다)
    pub config: &'static str,
}

/// 네트워크 백엔드로 쓸 수 있는 서버 종류의 전달 모드. Paper는 내장이라 없음.
pub fn proxy_mod(software: JavaSoftware) -> Option<ProxyMod> {
    let pcf = |loader| ProxyMod {
        project: "proxy-compatible-forge",
        title: "Proxy Compatible Forge",
        loader,
        config: "config/proxy-compatible-forge.toml",
    };
    match software {
        JavaSoftware::Fabric => Some(ProxyMod {
            project: "fabricproxy-lite",
            title: "FabricProxy-Lite",
            loader: "fabric",
            config: "config/FabricProxy-Lite.toml",
        }),
        JavaSoftware::NeoForge => Some(pcf("neoforge")),
        JavaSoftware::Forge => Some(pcf("forge")),
        _ => None,
    }
}

/// Forge 1.20.1까지는 전달 모드만으로 부족하다: 프록시에도 Ambassador 플러그인이 있어야 모드 클라이언트가
/// 들어온다(Proxy Compatible Forge 안내). 엔진은 넣지 않으므로 이런 네트워크는 만들지 않는다.
pub fn needs_proxy_plugin(software: JavaSoftware, game: &str) -> bool {
    software == JavaSoftware::Forge && dot_loader::compare(game, "1.20.2").is_lt()
}

/// 모드 서버의 전달 모드 설정에 비밀값을 넣는다. 파일이 없거나 비어 있으면 새로 만든다. 다른 값·주석은 그대로.
pub fn mod_velocity(software: JavaSoftware, text: &str, secret: &str) -> CoreResult<String> {
    let Some(m) = proxy_mod(software) else {
        return Err(CoreError::Unsupported(format!("{} has no proxy forwarding mod", software.as_str())));
    };
    let file = m.config;
    if secret.is_empty() || secret.chars().any(char::is_control) {
        return Err(invalid(file, "bad forwarding secret"));
    }
    let mut doc: DocumentMut = text.parse().map_err(|e| invalid(file, e))?;
    if software == JavaSoftware::Fabric {
        doc["secret"] = value(secret);
    } else {
        let table = doc
            .entry("forwarding")
            .or_insert(Item::Table(Table::new()))
            .as_table_mut()
            .ok_or_else(|| invalid(file, "forwarding is not a table"))?;
        table["enabled"] = value(true);
        table["mode"] = value("MODERN");
        table["secret"] = value(secret);
    }
    Ok(doc.to_string())
}

/// Geyser를 프록시에 맞춘다: 베드락 포트, Floodgate 인증
pub fn geyser_configure(text: &str, bedrock_port: u16) -> CoreResult<String> {
    let file = "Geyser config.yml";
    let text = yaml_set(text, &["bedrock", "port"], &bedrock_port.to_string(), file)?;
    yaml_set(&text, &["java", "auth-type"], "floodgate", file)
}

/// GeyserMC 프로젝트의 Velocity용 jar
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRelease {
    pub project: String,
    pub version: String,
    pub build: u64,
    pub file_name: String,
    #[serde(skip)]
    pub sha256: String,
    #[serde(skip)]
    pub url: String,
}

/// 최신 빌드 응답에서 Velocity용 파일
pub fn parse_geyser_build(project: &str, body: &Value) -> CoreResult<PluginRelease> {
    let bad = || CoreError::Network("unexpected response from GeyserMC".into());
    let version = body["version"].as_str().ok_or_else(bad)?;
    let build = body["build"].as_u64().ok_or_else(bad)?;
    let file = &body["downloads"]["velocity"];
    let name = file["name"].as_str().ok_or_else(bad)?;
    let sha256 = file["sha256"]
        .as_str()
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(bad)?;
    let safe = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_+".contains(&b));
    if !safe(version) || !safe(name) || !name.ends_with(".jar") {
        return Err(bad());
    }
    Ok(PluginRelease {
        project: project.to_owned(),
        version: version.to_owned(),
        build,
        file_name: name.to_owned(),
        sha256: sha256.to_ascii_lowercase(),
        url: format!("{GEYSER_API}/{project}/versions/{version}/builds/{build}/downloads/velocity"),
    })
}

/// GeyserMC 공식 API에서 최신 빌드 (네트워크). `project`: `geyser` 또는 `floodgate`
pub async fn resolve_geyser(client: &reqwest::Client, project: &str) -> CoreResult<PluginRelease> {
    if !matches!(project, "geyser" | "floodgate") {
        return Err(CoreError::InvalidInput(format!("unknown GeyserMC project {project}")));
    }
    let url = format!("{GEYSER_API}/{project}/versions/latest/builds/latest");
    let resp = client
        .get(&url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| CoreError::Network(format!("GeyserMC: {e}")))?;
    // 리디렉션은 공식 호스트 안에서만 따른다
    if resp.url().host_str() != Some("download.geysermc.org") {
        return Err(CoreError::Network("GeyserMC redirected to another host".into()));
    }
    let body: Value = resp.json().await.map_err(|_| CoreError::Network("unexpected response from GeyserMC".into()))?;
    parse_geyser_build(project, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mod_servers_receive_velocity_forwarding() {
        // FabricProxy-Lite가 처음 만드는 파일
        let fabric = "hackOnlineMode = true
hackEarlySend = false
hackMessageChain = true
disconnectMessage = \"This server requires you to connect with Velocity.\"
secret = \"\"
";
        let out = mod_velocity(JavaSoftware::Fabric, fabric, "abcDEF123").unwrap();
        assert!(out.contains("secret = \"abcDEF123\""));
        assert!(out.contains("hackOnlineMode = true") && out.contains("disconnectMessage"));
        assert_eq!(mod_velocity(JavaSoftware::Fabric, "", "s1").unwrap().trim(), "secret = \"s1\"");

        // 모드 설정 형식(nightconfig): 들여쓴 절, 주석
        let pcf = "#Config version, DO NOT CHANGE THIS
version = 1.0

#Player Info Forwarding Settings
[forwarding]
	#Enable or disable player info forwarding.
	enabled = false
	#The type of forwarding to use
	mode = \"LEGACY\"
	secret = \"\"

[crossStitch]
	enabled = true
";
        let out = mod_velocity(JavaSoftware::NeoForge, pcf, "abc").unwrap();
        let doc: DocumentMut = out.parse().unwrap();
        assert_eq!(doc["forwarding"]["enabled"].as_bool(), Some(true));
        assert_eq!(doc["forwarding"]["mode"].as_str(), Some("MODERN"));
        assert_eq!(doc["forwarding"]["secret"].as_str(), Some("abc"));
        assert_eq!(doc["crossStitch"]["enabled"].as_bool(), Some(true));
        assert!(out.contains("#The type of forwarding to use"));
        let fresh: DocumentMut = mod_velocity(JavaSoftware::Forge, "", "x").unwrap().parse().unwrap();
        assert_eq!(fresh["forwarding"]["secret"].as_str(), Some("x"));

        assert!(mod_velocity(JavaSoftware::Paper, "", "x").is_err());
        assert!(mod_velocity(JavaSoftware::Fabric, "", "").is_err());
        assert_eq!(proxy_mod(JavaSoftware::Forge).unwrap().loader, "forge");
        assert!(proxy_mod(JavaSoftware::Vanilla).is_none());

        assert!(needs_proxy_plugin(JavaSoftware::Forge, "1.20.1"));
        assert!(needs_proxy_plugin(JavaSoftware::Forge, "1.17.1"));
        assert!(!needs_proxy_plugin(JavaSoftware::Forge, "1.20.2"));
        assert!(!needs_proxy_plugin(JavaSoftware::Forge, "26.2"));
        assert!(!needs_proxy_plugin(JavaSoftware::Fabric, "1.20.1"));
    }

    #[test]
    fn velocity_bind_follows_the_real_port() {
        let text = "# Config version. Do not change this\nconfig-version = \"2.9\"\n\n# What port should the proxy be bound to?\nbind = \"0.0.0.0:25565\"\n\nmotd = \"x\"\n";
        let next = velocity_bind(text, 19132).unwrap().unwrap();
        assert!(next.contains("bind = \"0.0.0.0:19132\""), "{next}");
        assert!(next.contains("# What port should the proxy be bound to?\nbind"), "{next}");
        assert!(next.contains("motd = \"x\""));
        assert_eq!(velocity_bind(&next, 19132).unwrap(), None);
        let v6 = velocity_bind("bind = \"[::]:25577\"\n", 19400).unwrap().unwrap();
        assert!(v6.contains("\"[::]:19400\""), "{v6}");
        let none = velocity_bind("motd = \"x\"\n", 19400).unwrap().unwrap();
        assert!(none.contains("bind = \"0.0.0.0:19400\""), "{none}");
    }

    #[test]
    fn reads_the_geyser_port_back() {
        let text = "# head
bedrock:
  # the port
  address: 0.0.0.0
  port: 19401 # udp
java:
  auth-type: 'floodgate'
";
        assert_eq!(geyser_port(text), Some(19401));
        assert_eq!(yaml_get(text, &["java", "auth-type"]).as_deref(), Some("floodgate"));
        assert_eq!(geyser_port("java:
  port: 1
"), None);
    }
    use serde_json::json;

    const VELOCITY: &str = "# Config version. Do not change this\nconfig-version = \"2.9\"\n\nbind = \"0.0.0.0:25565\"\n\n# How player info is forwarded\nplayer-info-forwarding-mode = \"NONE\"\nforwarding-secret-file = \"forwarding.secret\"\n\n[servers]\n# Configure your servers here.\nlobby = \"127.0.0.1:30066\"\nfactions = \"127.0.0.1:30067\"\n\n# In what order we should try servers\ntry = [\n    \"lobby\"\n]\n\n[forced-hosts]\n# Configure your forced hosts here.\n\"lobby.example.com\" = [\n    \"lobby\"\n]\n\n[advanced]\ncompression-threshold = 256\n";

    #[test]
    fn links_velocity() {
        let servers = vec![("lobby".to_owned(), 19402), ("life".to_owned(), 19404), ("wild".to_owned(), 19406)];
        let out = velocity_link(VELOCITY, &servers, "lobby").unwrap();
        let doc: DocumentMut = out.parse().unwrap();
        assert_eq!(doc["player-info-forwarding-mode"].as_str(), Some("modern"));
        assert_eq!(doc["servers"]["life"].as_str(), Some("127.0.0.1:19404"));
        assert!(doc["servers"].get("factions").is_none());
        let order: Vec<&str> = doc["servers"]["try"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
        assert_eq!(order, ["lobby", "life", "wild"]);
        assert!(doc["forced-hosts"].as_table().unwrap().is_empty());
        assert_eq!(doc["advanced"]["compression-threshold"].as_integer(), Some(256));
        assert!(out.contains("# Config version. Do not change this"));
        assert!(velocity_link(VELOCITY, &servers, "nope").is_err());
        assert!(velocity_link(VELOCITY, &[("Bad Name".into(), 1)], "Bad Name").is_err());
    }

    const PAPER: &str = "proxies:\n  bungee-cord:\n    online-mode: true\n  proxy-protocol: false\n  velocity:\n    enabled: false\n    online-mode: true\n    secret: ''\nscoreboards:\n  save-empty-scoreboard-teams: true\n";

    #[test]
    fn paper_receives_velocity_forwarding() {
        let out = paper_velocity(PAPER, "s3cr'et").unwrap();
        assert!(out.contains("  velocity:\n    enabled: true\n    online-mode: true\n    secret: 's3cr''et'\n"));
        // 다른 블록의 같은 이름 키는 건드리지 않는다
        assert!(out.contains("  bungee-cord:\n    online-mode: true\n"));
        assert!(out.contains("scoreboards:\n  save-empty-scoreboard-teams: true\n"));
        assert!(paper_velocity("proxies:\n  bungee-cord: {}\n", "x").is_err());
        assert!(paper_velocity(PAPER, "a\nb").is_err());
    }

    #[test]
    fn yaml_keeps_crlf_and_comments() {
        let text = "# head\r\nbedrock:\r\n  # the port\r\n  address: 0.0.0.0\r\n  port: 19132\r\njava:\r\n  auth-type: online\r\n";
        let out = geyser_configure(text, 19401).unwrap();
        assert_eq!(out, "# head\r\nbedrock:\r\n  # the port\r\n  address: 0.0.0.0\r\n  port: 19401\r\njava:\r\n  auth-type: floodgate\r\n");
    }

    #[test]
    fn parses_geyser_build() {
        let sha = "8dceb40fccfc70c8b387f7e8f430fdf2fea45e1fa4c431e967cca779e1d5dfb8";
        let body = json!({"version":"2.12.1","build":1313,"downloads":{"velocity":{"name":"Geyser-Velocity.jar","sha256":sha}}});
        let r = parse_geyser_build("geyser", &body).unwrap();
        assert_eq!(r.url, "https://download.geysermc.org/v2/projects/geyser/versions/2.12.1/builds/1313/downloads/velocity");
        assert_eq!(r.file_name, "Geyser-Velocity.jar");
        let evil = json!({"version":"../x","build":1,"downloads":{"velocity":{"name":"a.jar","sha256":sha}}});
        assert!(parse_geyser_build("geyser", &evil).is_err());
        let evil = json!({"version":"1","build":1,"downloads":{"velocity":{"name":"../a.jar","sha256":sha}}});
        assert!(parse_geyser_build("geyser", &evil).is_err());
    }
}
