//! 모드 서버 로더 설치 (Fabric·NeoForge·Forge)
//!
//! 세 로더 모두 공식 Maven의 **설치 파일**을 받아 SHA-256(같은 곳의 `.sha256`)을 확인한 뒤 엔진의 자바 런타임으로
//! 실행한다. 설치 파일이 받는 라이브러리·바닐라 서버는 설치 파일이 스스로 해시를 검사한다. Fabric은 바닐라
//! `server.jar`를 엔진이 Mojang SHA-1로 확인해 넣어 두고, 설치 파일은 실행용 jar만 만든다.
//!
//! - Fabric: `fabric-installer.jar server -dir . -mcversion <mc> -loader <loader>` → `fabric-server-launch.jar`
//! - NeoForge·Forge: `<installer>.jar --installServer .` → `libraries/…/{win,unix}_args.txt` (1.17 이후 형식)
//!
//! 실행은 엔진이 정한 메모리·플래그 뒤에 로더의 시작 방법을 붙인다 (`user_jvm_args.txt`·`run.bat`은 쓰지 않는다).

use std::{collections::HashMap, path::Path, process::Stdio, time::Duration};

use serde::Serialize;
use serde_json::Value;

use super::java::{self, FileHash, JavaRelease, bad_response, compare_versions, get_json, get_text, is_hex, is_official_url};
use crate::{CoreError, CoreResult, instance::JavaSoftware};

const FABRIC_META: &str = "https://meta.fabricmc.net/v2/versions";
const NEOFORGE_VERSIONS: &str = "https://maven.neoforged.net/api/maven/versions/releases/net/neoforged/neoforge";
const NEOFORGE_MAVEN: &str = "https://maven.neoforged.net/releases/net/neoforged/neoforge";
const FORGE_PROMOTIONS: &str = "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json";
const FORGE_MAVEN: &str = "https://maven.minecraftforge.net/net/minecraftforge/forge";
/// Forge는 1.17부터 지금의 설치 형식(인자 파일)을 쓴다
const FORGE_MIN_GAME: &str = "1.17";
/// 설치 파일이 끝날 때까지 (라이브러리를 수십 개 받는다)
const INSTALL_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// 고르는 목록에 보일 로더 버전 수
const LOADER_LIST_LIMIT: usize = 30;

/// 고를 수 있는 로더 버전
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoaderVersion {
    pub version: String,
    /// 정식판 (베타가 아님)
    pub stable: bool,
    /// 기본으로 고를 판 (Forge recommended, 그 밖에는 가장 새 정식판)
    pub recommended: bool,
}

/// 로더 버전 문자열이 안전한지 (파일 이름·경로에 쓰인다)
pub fn is_valid_loader(v: &str) -> bool {
    java::is_valid_version(v)
}

// ---------- Fabric ----------

/// 게임 버전 목록에서 정식판만, 받은 순서(최신부터) 그대로
pub fn parse_fabric_games(json: &Value) -> CoreResult<Vec<String>> {
    Ok(json
        .as_array()
        .ok_or_else(|| bad_response("Fabric"))?
        .iter()
        .filter(|g| g["stable"].as_bool() == Some(true))
        .filter_map(|g| g["version"].as_str())
        .filter(|v| java::is_stable_version(v))
        .map(str::to_owned)
        .collect())
}

/// 로더 목록 (`/versions/loader` 또는 `/versions/loader/<mc>`) → 베타가 아닌 판, 최신부터.
/// Fabric은 가장 새 판 하나에만 `stable`을 붙이므로 그 판을 권한다.
pub fn parse_fabric_loaders(json: &Value) -> CoreResult<Vec<LoaderVersion>> {
    let list = json.as_array().ok_or_else(|| bad_response("Fabric"))?;
    let mut out: Vec<LoaderVersion> = list
        .iter()
        // 게임 버전별 목록은 `{loader: {...}}`, 전체 목록은 `{...}`
        .map(|e| if e["loader"].is_object() { &e["loader"] } else { e })
        .filter_map(|l| Some((l["version"].as_str()?, l["stable"].as_bool() == Some(true))))
        .filter(|(v, _)| is_valid_loader(v) && java::is_stable_version(v))
        .map(|(v, flagged)| LoaderVersion { version: v.to_owned(), stable: true, recommended: flagged })
        .collect();
    out.sort_by(|a, b| compare_versions(&b.version, &a.version));
    out.dedup_by(|a, b| a.version == b.version);
    if !out.iter().any(|l| l.recommended)
        && let Some(first) = out.first_mut()
    {
        first.recommended = true;
    }
    Ok(out)
}

/// 가장 새 정식 설치 파일의 (버전, 주소)
pub fn parse_fabric_installer(json: &Value) -> CoreResult<(String, String)> {
    let what = "Fabric installer";
    let best = json
        .as_array()
        .ok_or_else(|| bad_response(what))?
        .iter()
        .filter(|i| i["stable"].as_bool() == Some(true))
        .filter_map(|i| Some((i["version"].as_str()?, i["url"].as_str()?)))
        .filter(|(v, _)| is_valid_loader(v))
        .max_by(|a, b| compare_versions(a.0, b.0))
        .ok_or_else(|| bad_response(what))?;
    if !is_official_url(best.1, &["maven.fabricmc.net"]) || !best.1.ends_with(".jar") {
        return Err(bad_response(what));
    }
    Ok((best.0.to_owned(), best.1.to_owned()))
}

// ---------- NeoForge ----------

/// 게임 버전 → NeoForge 버전 앞부분 (`1.21.1` → `21.1.`, `1.21` → `21.0.`, `26.3` → `26.3.0.`, `26.1.2` → `26.1.2.`)
pub fn neoforge_prefix(game: &str) -> Option<String> {
    if !java::is_stable_version(game) {
        return None;
    }
    let parts: Vec<&str> = game.split('.').collect();
    match parts.as_slice() {
        ["1", minor] => Some(format!("{minor}.0.")),
        ["1", minor, patch] => Some(format!("{minor}.{patch}.")),
        [year, drop] => Some(format!("{year}.{drop}.0.")),
        [year, drop, hotfix] => Some(format!("{year}.{drop}.{hotfix}.")),
        _ => None,
    }
}

/// NeoForge 버전 → 게임 버전 (`21.1.268` → `1.21.1`, `26.3.0.119` → `26.3`). 알 수 없는 형식은 없음.
pub fn neoforge_game(version: &str) -> Option<String> {
    let base = version.split(['-', '+']).next()?;
    let nums: Vec<u32> = base.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    match nums.as_slice() {
        // 25년 이전 형식: <minor>.<patch>.<build>
        [minor, patch, _] if *minor >= 20 && *minor < 25 => Some(if *patch == 0 {
            format!("1.{minor}")
        } else {
            format!("1.{minor}.{patch}")
        }),
        // 26.1 이후: <year>.<drop>.<hotfix>.<build>
        [year, drop, hotfix, _] if *year >= 25 => Some(if *hotfix == 0 {
            format!("{year}.{drop}")
        } else {
            format!("{year}.{drop}.{hotfix}")
        }),
        _ => None,
    }
}

/// 알파·스냅숏이 아닌 판 (베타는 넣는다 — 새 게임 버전 초기에는 베타뿐이다)
fn neoforge_usable(v: &str) -> bool {
    !v.contains("alpha") && !v.contains("snapshot") && !v.contains('+') && is_valid_loader(v)
}

/// 버전 목록 응답 (`{versions: [...]}`)
pub fn parse_neoforge_versions(json: &Value) -> CoreResult<Vec<String>> {
    Ok(json["versions"]
        .as_array()
        .ok_or_else(|| bad_response("NeoForge"))?
        .iter()
        .filter_map(Value::as_str)
        .filter(|v| neoforge_usable(v) && neoforge_game(v).is_some())
        .map(str::to_owned)
        .collect())
}

/// 이 게임 버전의 NeoForge 판, 최신부터. 정식판이 있으면 가장 새 정식판을 권한다.
pub fn neoforge_loaders(all: &[String], game: &str) -> Vec<LoaderVersion> {
    let Some(prefix) = neoforge_prefix(game) else { return Vec::new() };
    let mut out: Vec<LoaderVersion> = all
        .iter()
        .filter(|v| v.starts_with(&prefix) && neoforge_game(v).as_deref() == Some(game))
        .map(|v| LoaderVersion { version: v.clone(), stable: !v.contains('-'), recommended: false })
        .collect();
    out.sort_by(|a, b| compare_versions(numeric(&b.version), numeric(&a.version)));
    recommend_first_stable(&mut out);
    out
}

/// 정식판 중 첫째, 없으면 맨 앞을 권한다
fn recommend_first_stable(list: &mut [LoaderVersion]) {
    let pick = list.iter().position(|l| l.stable).unwrap_or(0);
    if let Some(l) = list.get_mut(pick) {
        l.recommended = true;
    }
}

/// 비교용 숫자 부분 (`21.0.0-beta` → `21.0.0`)
fn numeric(v: &str) -> &str {
    v.split(['-', '+']).next().unwrap_or(v)
}

// ---------- Forge ----------

/// `maven-metadata.xml`의 `<version>mc-forge</version>` → (게임, Forge) 목록
pub fn parse_forge_metadata(xml: &str) -> Vec<(String, String)> {
    xml.split("<version>")
        .skip(1)
        .filter_map(|s| s.split("</version>").next())
        .filter_map(|v| {
            let (game, forge) = v.trim().split_once('-')?;
            // `1.7.10-10.13.4.1614-1.7.10` 같은 옛 형식은 빼고 정식 숫자 버전만
            (java::is_stable_version(game) && java::is_stable_version(forge)).then(|| (game.to_owned(), forge.to_owned()))
        })
        .collect()
}

/// `promotions_slim.json` → 게임 버전별 (recommended, latest)
pub fn parse_forge_promotions(json: &Value) -> CoreResult<HashMap<String, (Option<String>, Option<String>)>> {
    let promos = json["promos"].as_object().ok_or_else(|| bad_response("Forge"))?;
    let mut out: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
    for (key, value) in promos {
        let (Some((game, kind)), Some(v)) = (key.rsplit_once('-'), value.as_str()) else { continue };
        if !java::is_stable_version(game) || !java::is_stable_version(v) {
            continue;
        }
        let entry = out.entry(game.to_owned()).or_default();
        match kind {
            "recommended" => entry.0 = Some(v.to_owned()),
            "latest" => entry.1 = Some(v.to_owned()),
            _ => {}
        }
    }
    Ok(out)
}

/// 지금 설치 형식을 쓰는 게임 버전인지
fn forge_supported_game(game: &str) -> bool {
    compare_versions(game, FORGE_MIN_GAME) != std::cmp::Ordering::Less
}

/// 이 게임 버전의 Forge 판, 최신부터. recommended(없으면 latest)를 권한다.
pub fn forge_loaders(all: &[(String, String)], promos: Option<&(Option<String>, Option<String>)>, game: &str) -> Vec<LoaderVersion> {
    let pick = promos.and_then(|(r, l)| r.clone().or_else(|| l.clone()));
    let mut out: Vec<LoaderVersion> = all
        .iter()
        .filter(|(g, _)| g == game)
        .map(|(_, f)| LoaderVersion { version: f.clone(), stable: true, recommended: pick.as_deref() == Some(f) })
        .collect();
    out.sort_by(|a, b| compare_versions(&b.version, &a.version));
    out.dedup_by(|a, b| a.version == b.version);
    if !out.iter().any(|l| l.recommended)
        && let Some(first) = out.first_mut()
    {
        first.recommended = true;
    }
    out
}

// ---------- 목록·설치 정보 (네트워크) ----------

/// 이 로더로 만들 수 있는 정식 게임 버전, 최신부터
pub async fn game_versions(client: &reqwest::Client, software: JavaSoftware, limit: usize) -> CoreResult<Vec<String>> {
    let mut games = match software {
        JavaSoftware::Fabric => parse_fabric_games(&get_json(client, &format!("{FABRIC_META}/game"), "Fabric").await?)?,
        JavaSoftware::NeoForge => {
            let all = parse_neoforge_versions(&get_json(client, NEOFORGE_VERSIONS, "NeoForge").await?)?;
            all.iter().filter_map(|v| neoforge_game(v)).collect()
        }
        JavaSoftware::Forge => {
            let promos = parse_forge_promotions(&get_json(client, FORGE_PROMOTIONS, "Forge").await?)?;
            promos.into_keys().filter(|g| forge_supported_game(g)).collect()
        }
        _ => return Err(CoreError::InvalidInput(format!("{} is not a mod loader", software.as_str()))),
    };
    games.retain(|g| java::is_stable_version(g));
    games.sort_by(|a, b| compare_versions(b, a));
    games.dedup();
    games.truncate(limit);
    Ok(games)
}

/// 이 게임 버전에서 고를 수 있는 로더 판, 최신부터 (하나는 `recommended`)
pub async fn loader_versions(client: &reqwest::Client, software: JavaSoftware, game: &str) -> CoreResult<Vec<LoaderVersion>> {
    if !java::is_stable_version(game) {
        return Err(CoreError::InvalidInput(format!("invalid version: {game}")));
    }
    let mut list = match software {
        JavaSoftware::Fabric => {
            // 게임 버전별 목록이 비어 있으면 Fabric이 그 버전을 아직 지원하지 않는 것이다
            let url = format!("{FABRIC_META}/loader/{game}");
            match get_json(client, &url, "Fabric").await {
                Ok(json) => parse_fabric_loaders(&json)?,
                Err(CoreError::InvalidInput(_)) => Vec::new(),
                Err(e) => return Err(e),
            }
        }
        JavaSoftware::NeoForge => {
            let all = parse_neoforge_versions(&get_json(client, NEOFORGE_VERSIONS, "NeoForge").await?)?;
            neoforge_loaders(&all, game)
        }
        JavaSoftware::Forge => {
            if !forge_supported_game(game) {
                return Err(CoreError::Unsupported(format!("Forge servers before {FORGE_MIN_GAME} are not supported")));
            }
            let xml = get_text(client, &format!("{FORGE_MAVEN}/maven-metadata.xml"), "Forge").await?;
            let promos = parse_forge_promotions(&get_json(client, FORGE_PROMOTIONS, "Forge").await?)?;
            forge_loaders(&parse_forge_metadata(&xml), promos.get(game), game)
        }
        _ => return Err(CoreError::InvalidInput(format!("{} is not a mod loader", software.as_str()))),
    };
    list.truncate(LOADER_LIST_LIMIT);
    if list.is_empty() {
        return Err(CoreError::InvalidInput(format!("{} has no version for Minecraft {game} yet", software.as_str())));
    }
    Ok(list)
}

/// `.sha256` 파일의 해시 (앞 64자)
pub fn parse_sha256_file(text: &str) -> Option<String> {
    let h = text.split_whitespace().next()?;
    is_hex(h, 64).then(|| h.to_ascii_lowercase())
}

/// 설치 파일의 (주소, 공식 호스트)
fn installer_url(software: JavaSoftware, game: &str, loader: &str) -> Option<(String, &'static str)> {
    match software {
        JavaSoftware::NeoForge => Some((
            format!("{NEOFORGE_MAVEN}/{loader}/neoforge-{loader}-installer.jar"),
            "maven.neoforged.net",
        )),
        JavaSoftware::Forge => Some((
            format!("{FORGE_MAVEN}/{game}-{loader}/forge-{game}-{loader}-installer.jar"),
            "maven.minecraftforge.net",
        )),
        _ => None,
    }
}

/// 설치할 모드 서버를 정한다 (네트워크). 게임 버전이 없으면 이 로더가 지원하는 최신, 로더 판이 없으면 권하는 판.
///
/// 반환한 [`JavaRelease`]의 주소·해시는 **설치 파일**이고 `build`는 로더 판이다. Fabric은 `vanilla`에
/// 바닐라 서버 jar가 들어 있다.
pub async fn resolve(
    client: &reqwest::Client,
    software: JavaSoftware,
    game: Option<&str>,
    loader: Option<&str>,
) -> CoreResult<JavaRelease> {
    for v in [game, loader].into_iter().flatten() {
        if !is_valid_loader(v) {
            return Err(CoreError::InvalidInput(format!("invalid version: {v}")));
        }
    }
    let game = match game {
        Some(g) => g.to_owned(),
        None => game_versions(client, software, 1)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| CoreError::InvalidInput(format!("{} has no stable version", software.as_str())))?,
    };
    let choices = loader_versions(client, software, &game).await?;
    let loader = match loader {
        Some(l) if choices.iter().any(|c| c.version == l) => l.to_owned(),
        // 목록이 잘린 아주 옛 판도 공식 Maven에 있으면 쓸 수 있다 (복원). 해시 파일이 없으면 아래에서 실패한다.
        Some(l) => l.to_owned(),
        None => choices
            .iter()
            .find(|c| c.recommended)
            .or(choices.first())
            .map(|c| c.version.clone())
            .ok_or_else(|| CoreError::InvalidInput(format!("{} has no version for Minecraft {game}", software.as_str())))?,
    };
    // 자바 버전은 게임 버전이 정한다 (Mojang 버전 정보)
    let vanilla = java::resolve_vanilla(client, Some(&game)).await?;
    let (url, host) = match software {
        JavaSoftware::Fabric => {
            let (_, url) = parse_fabric_installer(&get_json(client, &format!("{FABRIC_META}/installer"), "Fabric").await?)?;
            (url, "maven.fabricmc.net")
        }
        _ => installer_url(software, &game, &loader)
            .ok_or_else(|| CoreError::InvalidInput(format!("{} is not a mod loader", software.as_str())))?,
    };
    if !is_official_url(&url, &[host]) {
        return Err(bad_response("mod loader"));
    }
    let sha256 = parse_sha256_file(&get_text(client, &format!("{url}.sha256"), "mod loader checksum").await?)
        .ok_or_else(|| bad_response("mod loader checksum"))?;
    Ok(JavaRelease {
        software,
        version: game,
        build: Some(loader),
        url,
        hash: FileHash::Sha256(sha256),
        size: None,
        java_major: vanilla.java_major,
        flags: Vec::new(),
        vanilla: (software == JavaSoftware::Fabric).then(|| Box::new(vanilla)),
    })
}

// ---------- 설치·실행 ----------

/// 설치 파일 뒤에 붙일 인자 (작업 폴더는 서버 폴더)
pub fn installer_args(software: JavaSoftware, game: &str, loader: &str) -> Vec<String> {
    match software {
        JavaSoftware::Fabric => ["server", "-dir", ".", "-mcversion", game, "-loader", loader]
            .map(str::to_owned)
            .to_vec(),
        _ => vec!["--installServer".into(), ".".into()],
    }
}

/// 실행에 꼭 있어야 하는 파일 (서버 폴더 기준). 설치가 끝났는지도 이것으로 본다.
pub fn launch_file(software: JavaSoftware, game: &str, loader: &str) -> String {
    let args = if cfg!(windows) { "win_args.txt" } else { "unix_args.txt" };
    match software {
        JavaSoftware::Fabric => "fabric-server-launch.jar".into(),
        JavaSoftware::NeoForge => format!("libraries/net/neoforged/neoforge/{loader}/{args}"),
        _ => format!("libraries/net/minecraftforge/forge/{game}-{loader}/{args}"),
    }
}

/// 엔진의 JVM 인자 뒤에 붙는 시작 방법
pub fn launch_tail(software: JavaSoftware, game: &str, loader: &str) -> Vec<String> {
    let file = launch_file(software, game, loader);
    match software {
        JavaSoftware::Fabric => vec!["-jar".into(), file, "nogui".into()],
        _ => vec![format!("@{file}"), "nogui".into()],
    }
}

/// 설치 파일이 서버 폴더에 남기는, 엔진이 쓰지 않는 파일. 엔진이 메모리·인자를 정하므로
/// `run.bat`·`user_jvm_args.txt`는 고쳐도 소용없어 헷갈리기만 한다.
pub const INSTALLER_LEFTOVERS: [&str; 3] = ["run.bat", "run.sh", "user_jvm_args.txt"];

/// 설치 뒤 남은 파일을 치운다 (설치 파일 로그 `<설치 파일 이름>.log` 포함)
fn remove_leftovers(server_dir: &Path, installer: &Path) {
    let log = installer.file_name().map(|n| format!("{}.log", n.to_string_lossy()));
    for name in INSTALLER_LEFTOVERS.iter().map(|s| (*s).to_owned()).chain(log) {
        let _ = std::fs::remove_file(server_dir.join(name));
    }
}

/// 설치 파일을 실행한다 (낮은 우선순위, 창 없음). 실패하면 출력의 끝부분을 알린다.
pub async fn run_installer(
    java_exe: &Path,
    installer: &Path,
    server_dir: &Path,
    software: JavaSoftware,
    game: &str,
    loader: &str,
) -> CoreResult<()> {
    let mut cmd = tokio::process::Command::new(java_exe);
    cmd.arg("-Dfile.encoding=UTF-8")
        .arg("-jar")
        .arg(installer)
        .args(installer_args(software, game, loader))
        .current_dir(server_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    let child = cmd
        .spawn()
        .map_err(|e| CoreError::Internal(format!("cannot run the {} installer: {e}", software.as_str())))?;
    let out = tokio::time::timeout(INSTALL_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| CoreError::Conflict(format!("the {} installer took too long", software.as_str())))?
        .map_err(|e| CoreError::Internal(format!("{} installer: {e}", software.as_str())))?;
    let target = server_dir.join(launch_file(software, game, loader));
    if !out.status.success() || !target.is_file() {
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let tail: String = {
            let t = text.trim();
            let start = t.char_indices().rev().nth(400).map_or(0, |(i, _)| i);
            t[start..].to_owned()
        };
        return Err(CoreError::Conflict(if out.status.success() {
            format!("the {} installer finished but {} is missing; this version may be too old", software.as_str(), launch_file(software, game, loader))
        } else {
            format!("the {} installer failed: {tail}", software.as_str())
        }));
    }
    remove_leftovers(server_dir, installer);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 실제 공식 설치 파일로 세 로더를 임시 폴더에 설치한다 (네트워크·수백 MB, 서버는 돌리지 않으므로 EULA 없음).
    /// `cargo test -p dse-core --lib -- --ignored real_loader_installs --nocapture`
    /// 이미 설치한 Temurin이 있으면 `DSE_TEST_JAVA_HOME`으로 그 폴더를 알려 준다.
    #[tokio::test]
    #[ignore]
    async fn real_loader_installs() {
        let client = crate::provision::http_client().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let mut java_home = std::env::var_os("DSE_TEST_JAVA_HOME").map(std::path::PathBuf::from);
        for software in [JavaSoftware::Fabric, JavaSoftware::NeoForge, JavaSoftware::Forge] {
            let release = resolve(client, software, None, None).await.unwrap();
            println!("{}: java {}", release.label(), release.java_major);
            if java_home.is_none() {
                let pkg = java::resolve_jre(client, release.java_major).await.unwrap();
                let archive = tmp.path().join(&pkg.name);
                crate::provision::download_to(client, &pkg.url, &archive, "t", |_, _| {}).await.unwrap();
                assert!(java::file_matches(&archive, &FileHash::Sha256(pkg.sha256.clone()), Some(pkg.size)).unwrap());
                java_home = Some(java::install_jre(&archive, &pkg, &tmp.path().join("rt")).unwrap());
            }
            let installer = tmp.path().join(release.cache_file_name());
            crate::provision::download_to(client, &release.url, &installer, "t", |_, _| {}).await.unwrap();
            assert!(java::file_matches(&installer, &release.hash, None).unwrap(), "installer hash");
            let server = tmp.path().join(software.as_str());
            std::fs::create_dir_all(&server).unwrap();
            if let Some(v) = &release.vanilla {
                let jar = server.join("server.jar");
                crate::provision::download_to(client, &v.url, &jar, "t", |_, _| {}).await.unwrap();
                assert!(java::file_matches(&jar, &v.hash, v.size).unwrap(), "vanilla hash");
            }
            let (game, loader) = (release.version.as_str(), release.build.as_deref().unwrap());
            let exe = java::java_executable(java_home.as_ref().unwrap());
            run_installer(&exe, &installer, &server, software, game, loader).await.unwrap();
            let file = server.join(launch_file(software, game, loader));
            assert!(file.is_file(), "{}", file.display());
            let names: Vec<_> = std::fs::read_dir(&server).unwrap().flatten().map(|e| e.file_name()).collect();
            assert!(!server.join("run.bat").exists() && !names.iter().any(|n| n.to_string_lossy().ends_with(".log")));
            println!("  -> {} {:?}", launch_file(software, game, loader), names);
        }
    }

    #[test]
    fn neoforge_versions_map_to_games() {
        assert_eq!(neoforge_prefix("1.21.1").as_deref(), Some("21.1."));
        assert_eq!(neoforge_prefix("1.21").as_deref(), Some("21.0."));
        assert_eq!(neoforge_prefix("26.3").as_deref(), Some("26.3.0."));
        assert_eq!(neoforge_prefix("26.1.2").as_deref(), Some("26.1.2."));
        assert_eq!(neoforge_prefix("26.3-rc-1"), None);
        assert_eq!(neoforge_game("21.1.268").as_deref(), Some("1.21.1"));
        assert_eq!(neoforge_game("21.0.0-beta").as_deref(), Some("1.21"));
        assert_eq!(neoforge_game("26.3.0.119").as_deref(), Some("26.3"));
        assert_eq!(neoforge_game("26.1.2.130").as_deref(), Some("26.1.2"));
        assert_eq!(neoforge_game("0.25w14craftmine.3-beta"), None);

        let json = json!({"isSnapshot":false,"versions":["0.25w14craftmine.3-beta","21.1.1","21.1.268","26.1.0.0-alpha.1+snapshot-1",
            "26.3.0.0-beta","26.3.0.1-beta","26.3.0.2","26.3.0.119","26.3.1.0-beta"]});
        let all = parse_neoforge_versions(&json).unwrap();
        assert!(!all.iter().any(|v| v.contains("alpha") || v.contains("craftmine")));
        let l = neoforge_loaders(&all, "26.3");
        assert_eq!(l.iter().map(|l| l.version.as_str()).collect::<Vec<_>>(), ["26.3.0.119", "26.3.0.2", "26.3.0.1-beta", "26.3.0.0-beta"]);
        assert!(l[0].recommended && l[0].stable && !l[2].stable);
        // 베타뿐이면 가장 새 베타를 권한다
        let l = neoforge_loaders(&all, "26.3.1");
        assert_eq!(l.len(), 1);
        assert!(l[0].recommended && !l[0].stable);
        assert!(neoforge_loaders(&all, "1.20.1").is_empty());
    }

    #[test]
    fn forge_lists_and_promotions() {
        let xml = "<metadata><versioning><versions><version>1.21-51.0.33</version><version>26.3-66.1.9</version>\
                   <version>26.3-66.1.10</version><version>26.3-66.1.8</version>\
                   <version>1.7.10-10.13.4.1614-1.7.10</version></versions></versioning></metadata>";
        let all = parse_forge_metadata(xml);
        assert_eq!(all.len(), 4);
        let promos = parse_forge_promotions(&json!({"homepage":"x","promos":{
            "26.3-latest":"66.1.10","26.3-recommended":"66.1.9","1.21-latest":"51.0.33","1.7.10-latest":"10.13.4.1614"}}))
        .unwrap();
        let l = forge_loaders(&all, promos.get("26.3"), "26.3");
        assert_eq!(l.iter().map(|l| l.version.as_str()).collect::<Vec<_>>(), ["66.1.10", "66.1.9", "66.1.8"]);
        assert!(l[1].recommended && !l[0].recommended);
        let l = forge_loaders(&all, promos.get("1.21"), "1.21");
        assert!(l[0].recommended);
        assert!(forge_supported_game("1.17") && forge_supported_game("26.3") && !forge_supported_game("1.16.5"));
    }

    #[test]
    fn fabric_lists() {
        let games = parse_fabric_games(&json!([{"version":"26.4-rc-1","stable":false},{"version":"26.3","stable":true},
            {"version":"1.21.11","stable":true}]))
        .unwrap();
        assert_eq!(games, ["26.3", "1.21.11"]);
        let loaders = parse_fabric_loaders(&json!([
            {"loader":{"version":"0.20.1","stable":true}},{"loader":{"version":"0.20.0","stable":false}},
            {"loader":{"version":"0.20.2-beta.1","stable":false}},{"loader":{"version":"0.19.2","stable":false}}]))
        .unwrap();
        assert_eq!(loaders.iter().map(|l| l.version.as_str()).collect::<Vec<_>>(), ["0.20.1", "0.20.0", "0.19.2"]);
        assert!(loaders[0].recommended && !loaders[1].recommended);
        let flat = parse_fabric_loaders(&json!([{"version":"0.20.1","stable":true}])).unwrap();
        assert_eq!(flat[0].version, "0.20.1");

        let (v, url) = parse_fabric_installer(&json!([
            {"url":"https://maven.fabricmc.net/net/fabricmc/fabric-installer/1.1.2/fabric-installer-1.1.2.jar","version":"1.1.2","stable":true},
            {"url":"https://maven.fabricmc.net/net/fabricmc/fabric-installer/1.2.0/fabric-installer-1.2.0.jar","version":"1.2.0","stable":false}]))
        .unwrap();
        assert_eq!(v, "1.1.2");
        assert!(url.ends_with("fabric-installer-1.1.2.jar"));
        assert!(parse_fabric_installer(&json!([{"url":"https://example.com/x.jar","version":"1.0.0","stable":true}])).is_err());
    }

    #[test]
    fn hashes_and_launch() {
        let h = "61e035bf7bf70153e127440ce34de47c9036f0a2d0c65d1529454bd35ceefe4f";
        assert_eq!(parse_sha256_file(&format!("{h}  fabric-installer.jar\n")).as_deref(), Some(h));
        assert_eq!(parse_sha256_file("<html>"), None);

        assert_eq!(launch_tail(JavaSoftware::Fabric, "26.3", "0.20.1"), ["-jar", "fabric-server-launch.jar", "nogui"]);
        let neo = launch_tail(JavaSoftware::NeoForge, "26.3", "26.3.0.119");
        assert!(neo[0].starts_with("@libraries/net/neoforged/neoforge/26.3.0.119/") && neo[0].ends_with("_args.txt"));
        let forge = launch_file(JavaSoftware::Forge, "26.3", "66.1.9");
        assert!(forge.starts_with("libraries/net/minecraftforge/forge/26.3-66.1.9/"));
        assert_eq!(installer_args(JavaSoftware::Forge, "26.3", "66.1.9"), ["--installServer", "."]);
        assert_eq!(installer_args(JavaSoftware::Fabric, "26.3", "0.20.1")[4], "26.3");
        assert_eq!(
            installer_url(JavaSoftware::Forge, "26.3", "66.1.9").unwrap().0,
            "https://maven.minecraftforge.net/net/minecraftforge/forge/26.3-66.1.9/forge-26.3-66.1.9-installer.jar"
        );
    }
}
