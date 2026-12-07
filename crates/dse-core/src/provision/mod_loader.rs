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

use std::{path::Path, process::Stdio, time::Duration};

use dot_loader::{fabric, forge, neoforge};

use super::java::{self, FileHash, JavaRelease, bad_response, compare_versions, get_json, get_text, is_official_url};
use crate::{CoreError, CoreResult, instance::JavaSoftware};

/// 고를 수 있는 로더 버전 (Doteuu_Core `dot-loader` — 퍼블리셔·런처와 같은 규칙으로 고른다)
pub use dot_loader::LoaderVersion;

/// 설치 파일이 끝날 때까지 (라이브러리를 수십 개 받는다)
const INSTALL_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// 고르는 목록에 보일 로더 버전 수
const LOADER_LIST_LIMIT: usize = 30;

/// 로더 버전 문자열이 안전한지 (파일 이름·경로에 쓰인다)
pub fn is_valid_loader(v: &str) -> bool {
    java::is_valid_version(v) && dot_loader::is_safe_version(v)
}

// ---------- 목록·설치 정보 (네트워크). 어떤 판을 고르는지는 dot-loader가 정한다 ----------

/// 이 로더로 만들 수 있는 정식 게임 버전, 최신부터
pub async fn game_versions(client: &reqwest::Client, software: JavaSoftware, limit: usize) -> CoreResult<Vec<String>> {
    let mut games = match software {
        JavaSoftware::Fabric => {
            let json = get_json(client, &format!("{}/game", fabric::META_URL), "Fabric").await?;
            fabric::games(&json).ok_or_else(|| bad_response("Fabric"))?
        }
        JavaSoftware::NeoForge => {
            let json = get_json(client, neoforge::VERSIONS_URL, "NeoForge").await?;
            let all = neoforge::versions(&json).ok_or_else(|| bad_response("NeoForge"))?;
            all.iter().filter_map(|v| neoforge::game_of(v)).collect()
        }
        JavaSoftware::Forge => {
            let json = get_json(client, forge::PROMOTIONS_URL, "Forge").await?;
            let promos = forge::promotions(&json).ok_or_else(|| bad_response("Forge"))?;
            promos.into_keys().filter(|g| forge::supported(g)).collect()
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
            match get_json(client, &fabric::loaders_url(game), "Fabric").await {
                Ok(json) => fabric::loaders(&json).ok_or_else(|| bad_response("Fabric"))?,
                Err(CoreError::InvalidInput(_)) => Vec::new(),
                Err(e) => return Err(e),
            }
        }
        JavaSoftware::NeoForge => {
            let json = get_json(client, neoforge::VERSIONS_URL, "NeoForge").await?;
            neoforge::loaders(&neoforge::versions(&json).ok_or_else(|| bad_response("NeoForge"))?, game)
        }
        JavaSoftware::Forge => {
            if !forge::supported(game) {
                return Err(CoreError::Unsupported(format!("Forge servers before {} are not supported", forge::MIN_GAME)));
            }
            let xml = get_text(client, forge::METADATA_URL, "Forge").await?;
            let json = get_json(client, forge::PROMOTIONS_URL, "Forge").await?;
            let promos = forge::promotions(&json).ok_or_else(|| bad_response("Forge"))?;
            forge::loaders(&forge::metadata(&xml), promos.get(game), game)
        }
        _ => return Err(CoreError::InvalidInput(format!("{} is not a mod loader", software.as_str()))),
    };
    list.truncate(LOADER_LIST_LIMIT);
    if list.is_empty() {
        return Err(CoreError::InvalidInput(format!("{} has no version for Minecraft {game} yet", software.as_str())));
    }
    Ok(list)
}

/// 설치 파일의 (주소, 공식 호스트)
fn installer_url(software: JavaSoftware, game: &str, loader: &str) -> Option<(String, &'static str)> {
    match software {
        JavaSoftware::NeoForge => Some((neoforge::installer_url(loader), neoforge::HOST)),
        JavaSoftware::Forge => Some((forge::installer_url(game, loader), forge::HOST)),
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
            let json = get_json(client, &format!("{}/installer", fabric::META_URL), "Fabric").await?;
            let (_, url) = fabric::installer(&json).ok_or_else(|| bad_response("Fabric installer"))?;
            (url, fabric::HOST)
        }
        _ => installer_url(software, &game, &loader)
            .ok_or_else(|| CoreError::InvalidInput(format!("{} is not a mod loader", software.as_str())))?,
    };
    if !is_official_url(&url, &[host]) {
        return Err(bad_response("mod loader"));
    }
    let sha256 = dot_loader::checksum_file(&get_text(client, &format!("{url}.sha256"), "mod loader checksum").await?, 64)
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
    fn launch_and_installer() {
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
