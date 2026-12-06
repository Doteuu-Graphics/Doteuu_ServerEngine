//! 자바 서버 백업 (M6-c). 명세: docs/specs/M6_JAVA.md §11
//!
//! 실행 중이면 `save-off`(자동 저장 끔) → `save-all flush`(메모리의 청크를 모두 디스크에 쓰고 끝날 때까지 기다림) →
//! 월드 폴더를 임시 폴더로 복사 → `save-on` 순서로 월드를 떠 낸다. 저장을 멈춘 동안에는 복사만 하고,
//! 압축·검증은 재개한 뒤에 한다.
//!
//! 서버 프로그램(`server.jar`과 서버가 그것으로 만든 `libraries/`·`versions/`·`cache/`)은 공식 출처에서 같은 빌드를
//! 다시 받을 수 있으므로 기본으로 뺀다(복원 때 받는다). 모드 서버는 로더 설치 파일이 만든 것(`libraries/`, Fabric의
//! `fabric-server-launch.jar`·`.fabric/`, Forge의 `*-shim.jar`)도 빼고, 복원 때 같은 로더 판으로 다시 설치한다.
//! `mods/`·`config/`·`defaultconfigs/`는 사용자 것이므로 늘 넣는다.

use std::{
    collections::HashMap,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    CoreError, CoreResult,
    backup::{self, BackupManifest, ServerSoftware, SourceFile},
    instance::{INSTANCE_FILE, JavaSoftware, SERVER_DIR, Source},
    provision::java,
    runtime::{InstanceRuntime, ServerReply},
    util::BackgroundPriority,
};

/// 명령 하나의 응답을 기다리는 시간
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// `save-all flush`가 끝날 때까지 (큰 월드는 오래 걸린다)
const FLUSH_TIMEOUT: Duration = Duration::from_secs(300);

/// 서버 프로그램 파일 (뺄 때). 서버가 `server.jar`로 (모드 서버는 로더 설치 파일이) 다시 만든다.
const SOFTWARE_DIRS: [&str; 5] = ["libraries/", "versions/", "cache/", "plugins/.paper-remapped/", ".fabric/"];

/// 서버 폴더 기준 경로가 다시 받을 수 있는 서버 프로그램인지
fn is_software_file(rel: &str) -> bool {
    let top_level = !rel.contains('/');
    rel == "server.jar"
        || rel == "fabric-server-launch.jar"
        // Forge 1.21 이후의 시작용 jar (`forge-26.3-66.1.9-shim.jar`)
        || (top_level && rel.starts_with("forge-") && rel.ends_with("-shim.jar"))
        || SOFTWARE_DIRS.iter().any(|d| rel.starts_with(d))
}

/// 서버 프로그램이 서버 폴더에 다 있는지 (없으면 복원 때 공식 출처에서 채운다)
pub(super) fn software_present(source: &Source, server_dir: &Path) -> bool {
    let software = source.software.unwrap_or(JavaSoftware::Vanilla);
    if !software.is_mod_server() {
        return server_dir.join("server.jar").is_file();
    }
    let (Some(version), Some(loader)) = (source.version.as_deref(), source.build.as_deref()) else {
        return false;
    };
    let launch = server_dir.join(crate::provision::mod_loader::launch_file(software, version, loader));
    launch.is_file() && (software != JavaSoftware::Fabric || server_dir.join("server.jar").is_file())
}

/// 백업할 자바 서버의 정보
#[derive(Debug, Clone)]
pub(super) struct JavaBackupPlan {
    /// 월드 폴더 이름 (`world`, `world_nether`, `world_the_end` 중 있는 것). 프록시는 비어 있다.
    pub worlds: Vec<String>,
    /// 서버 프로그램을 뺀다
    pub exclude_software: bool,
    /// 공식 jar의 캐시 이름 (`paper-26.3-263.jar`) — 복원 때 같은 빌드를 받는 근거
    pub jar_name: Option<String>,
}

impl JavaBackupPlan {
    pub(super) fn new(server_dir: &Path, properties_text: Option<&str>, source: &Source, include_software: bool) -> Self {
        let worlds = match properties_text {
            None => Vec::new(),
            Some(text) => {
                let level = crate::provision::properties::get(text, "level-name")
                    .filter(|l| !l.is_empty())
                    .unwrap_or("world");
                // Paper·Spigot은 차원을 따로 두고, 바닐라는 `world/DIM-1` 안에 둔다
                [level.to_owned(), format!("{level}_nether"), format!("{level}_the_end")]
                    .into_iter()
                    .filter(|w| backup::is_safe_relative(w) && server_dir.join(w).is_dir())
                    .collect()
            }
        };
        let jar_name = jar_cache_name(source);
        Self { worlds, exclude_software: !include_software && jar_name.is_some(), jar_name }
    }
}

/// 이 인스턴스를 설치한 공식 jar의 캐시 이름
pub(super) fn jar_cache_name(source: &Source) -> Option<String> {
    let software = source.software?;
    let version = source.version.as_deref()?;
    Some(java::cache_file_name(software, version, source.build.as_deref()))
}

/// 자바 서버의 월드 폴더를 떠 낸다. 반환: (서버 폴더 기준 경로 → 길이, 저장을 멈춘 시간)
pub(super) async fn snapshot_java(
    runtime: &Arc<InstanceRuntime>,
    server_dir: &Path,
    worlds: &[String],
    staging: &Path,
) -> CoreResult<(HashMap<String, u64>, Duration)> {
    runtime.note("백업: 자동 저장을 잠시 끄고 월드를 디스크에 쓴 뒤 복사합니다");
    match runtime.ask("save-off", is_save_off_reply, true, REPLY_TIMEOUT).await? {
        ServerReply::Ok(_) => {}
        ServerReply::Error(m) => return Err(CoreError::Conflict(format!("the server cannot pause saving now: {m}"))),
        ServerReply::Timeout => {
            save_on(runtime).await;
            return Err(CoreError::Internal("the server did not answer save-off".into()));
        }
    }
    let paused = Instant::now();
    let copied = async {
        match runtime.ask("save-all flush", is_saved_reply, true, FLUSH_TIMEOUT).await? {
            ServerReply::Ok(_) => {}
            ServerReply::Error(m) => return Err(CoreError::Internal(format!("save-all failed: {m}"))),
            ServerReply::Timeout => return Err(CoreError::Internal("the world was not saved in time".into())),
        }
        let (server, staging, worlds) = (server_dir.to_owned(), staging.to_owned(), worlds.to_vec());
        run_blocking(move || copy_worlds(&server, &staging, &worlds)).await
    }
    .await;
    let resumed = save_on(runtime).await;
    let paused = paused.elapsed();
    if !resumed {
        runtime.note("자동 저장을 다시 켜지 못했습니다. 콘솔에 save-on을 입력해 주세요");
    }
    copied.map(|held| (held, paused))
}

/// Paper 26.x는 명령 응답 앞에 `System chat: `을 붙인다 (2026-11-28 실측)
fn reply_text(m: &str) -> &str {
    m.strip_prefix("System chat: ").unwrap_or(m)
}

fn is_save_off_reply(m: &str) -> bool {
    let m = reply_text(m);
    m.starts_with("Automatic saving is now disabled") || m.starts_with("Saving is already turned off")
}

fn is_saved_reply(m: &str) -> bool {
    reply_text(m).starts_with("Saved the game")
}

fn is_save_on_reply(m: &str) -> bool {
    let m = reply_text(m);
    m.starts_with("Automatic saving is now enabled") || m.starts_with("Saving is already turned on")
}

async fn save_on(runtime: &Arc<InstanceRuntime>) -> bool {
    for _ in 0..2 {
        match runtime.ask("save-on", is_save_on_reply, true, REPLY_TIMEOUT).await {
            Ok(ServerReply::Ok(_)) => return true,
            Ok(ServerReply::Error(_)) => return true,
            Ok(ServerReply::Timeout) => continue,
            Err(_) => return false,
        }
    }
    false
}

/// 서버가 잠가 두는 파일 (Windows에서는 읽을 수도 없다). 복원하면 서버가 새로 만든다.
fn is_lock_file(rel: &str) -> bool {
    rel == "session.lock" || rel.ends_with("/session.lock")
}

/// 월드 폴더를 통째로 복사한다
fn copy_worlds(server: &Path, staging: &Path, worlds: &[String]) -> CoreResult<HashMap<String, u64>> {
    let _low = BackgroundPriority::enter();
    let mut files = Vec::new();
    for world in worlds {
        let dir = server.join(world);
        backup::collect_files(&dir, &format!("{world}/"), &mut |rel, _, _| Ok(!is_lock_file(rel)), &mut files)
            .map_err(|e| CoreError::io(&dir, e))?;
    }
    let mut held = HashMap::with_capacity(files.len());
    for file in files {
        let to = staging.join(&file.name);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        let copied = std::fs::copy(&file.path, &to).map_err(|e| CoreError::io(&file.path, e))?;
        held.insert(file.name, copied);
    }
    Ok(held)
}

/// 자바 백업에 넣을 파일 목록
pub(super) fn plan_java_sources(
    instance_dir: &Path,
    staging: &Path,
    plan: &JavaBackupPlan,
    held: Option<HashMap<String, u64>>,
    mut header: BackupManifest,
) -> CoreResult<(Vec<SourceFile>, BackupManifest)> {
    let _low = BackgroundPriority::enter();
    let mut sources = vec![SourceFile {
        name: INSTANCE_FILE.to_owned(),
        path: instance_dir.join(INSTANCE_FILE),
        limit: std::fs::metadata(instance_dir.join(INSTANCE_FILE))
            .map_err(|e| CoreError::io(instance_dir.join(INSTANCE_FILE), e))?
            .len(),
        optional: false,
    }];
    if plan.exclude_software {
        header.server_software = ServerSoftware::Excluded;
        header.official_archive = plan.jar_name.clone();
    }
    let world_prefixes: Vec<String> = plan.worlds.iter().map(|w| format!("{w}/")).collect();
    let mut excluded = 0u64;
    let server = instance_dir.join(SERVER_DIR);
    let start = sources.len();
    let mut keep = |rel: &str, _: &Path, _: u64| -> std::io::Result<bool> {
        if is_lock_file(rel) {
            return Ok(false);
        }
        // 저장을 멈춘 동안 복사한 월드는 따로 넣는다
        if held.is_some() && world_prefixes.iter().any(|p| rel.starts_with(p.as_str())) {
            return Ok(false);
        }
        if plan.exclude_software && is_software_file(rel) {
            excluded += 1;
            return Ok(false);
        }
        Ok(true)
    };
    backup::collect_files(&server, "server/", &mut keep, &mut sources).map_err(|e| CoreError::io(&server, e))?;
    header.excluded_files = excluded;
    // 서버가 쓰고 있는 로그는 그사이 바뀌거나 돌아갈 수 있다
    for source in &mut sources[start..] {
        if source.name.starts_with("server/logs/") {
            source.optional = true;
            source.limit = std::fs::metadata(&source.path).map_or(source.limit, |m| m.len());
        }
    }

    if let Some(held) = held {
        let mut world: Vec<_> = held.into_iter().collect();
        world.sort();
        for (rel, len) in world {
            sources.push(SourceFile {
                name: format!("server/{rel}"),
                path: staging.join(&rel),
                limit: len,
                optional: false,
            });
        }
    }
    for (folder, optional) in [("logs", true)] {
        let dir = instance_dir.join(folder);
        if !dir.is_dir() {
            continue;
        }
        let start = sources.len();
        backup::collect_files(&dir, &format!("{folder}/"), &mut |_, _, _| Ok(true), &mut sources)
            .map_err(|e| CoreError::io(&dir, e))?;
        for source in &mut sources[start..] {
            source.optional = optional;
        }
    }
    Ok((sources, header))
}

/// 백업에서 뺀 서버 프로그램을 채운다: 캐시의 같은 jar, 없으면 공식 출처에서 같은 빌드를 받아 해시를 확인한다.
/// 모드 서버는 같은 로더 판의 설치 파일을 다시 실행한다 (자바 런타임도 이때 설치한다).
pub(super) async fn restore_server_jar(
    engine: &super::Engine,
    task_id: &str,
    source: &Source,
    server_dir: &Path,
) -> CoreResult<()> {
    let software = source.software.unwrap_or(JavaSoftware::Vanilla);
    let version = source.version.as_deref().ok_or_else(|| CoreError::InvalidInput(
        "the backup does not say which server version it needs".into(),
    ))?;
    if software.is_mod_server() && source.build.is_none() {
        return Err(CoreError::InvalidInput("the backup does not say which loader version it needs".into()));
    }
    let release = java::resolve_exact(crate::provision::http_client()?, software, version, source.build.as_deref()).await?;
    let files = engine.server_files_for(task_id, &release).await?;
    engine.tasks.set_step(task_id, crate::task::TaskStep::Install);
    engine.put_server_files(task_id, &release, &files, server_dir).await
}

async fn run_blocking<T: Send + 'static>(f: impl FnOnce() -> CoreResult<T> + Send + 'static) -> CoreResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| CoreError::Internal(format!("background job failed: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies() {
        assert!(is_save_off_reply("Automatic saving is now disabled"));
        assert!(is_saved_reply("Saved the game"));
        assert!(is_save_off_reply("System chat: Automatic saving is now disabled"));
        assert!(is_saved_reply("System chat: Saved the game"));
        assert!(!is_saved_reply("Saving the game (this may take a moment!)"));
        assert!(is_save_on_reply("Saving is already turned on"));
        assert!(is_lock_file("world/session.lock"));
        assert!(!is_lock_file("world/level.dat"));
    }

    #[test]
    fn software_files_are_recognized() {
        for rel in ["server.jar", "fabric-server-launch.jar", "forge-26.3-66.1.9-shim.jar", "libraries/a.jar", ".fabric/remap/x.jar"] {
            assert!(is_software_file(rel), "{rel}");
        }
        for rel in ["mods/forge-26.3-66.1.9-shim.jar", "mods/a.jar", "config/x.toml", "defaultconfigs/y.toml", "world/level.dat"] {
            assert!(!is_software_file(rel), "{rel}");
        }
    }

    #[test]
    fn plan_finds_worlds_and_software() {
        let dir = tempfile::tempdir().unwrap();
        let server = dir.path().join("server");
        for d in ["w", "w_nether", "libraries"] {
            std::fs::create_dir_all(server.join(d)).unwrap();
        }
        let source = Source {
            source_type: crate::instance::SourceType::Vanilla,
            channel: None,
            version: Some("26.3".into()),
            software: Some(JavaSoftware::Paper),
            build: Some("263".into()),
        };
        let plan = JavaBackupPlan::new(&server, Some("level-name=w\n"), &source, false);
        assert_eq!(plan.worlds, ["w", "w_nether"]);
        assert!(plan.exclude_software);
        assert_eq!(plan.jar_name.as_deref(), Some("paper-26.3-263.jar"));
        assert!(software_present(&source, &server) == server.join("server.jar").is_file());
        let fabric = Source { software: Some(JavaSoftware::Fabric), build: Some("0.20.1".into()), ..source.clone() };
        assert!(!software_present(&fabric, &server));
        std::fs::write(server.join("server.jar"), b"x").unwrap();
        std::fs::write(server.join("fabric-server-launch.jar"), b"x").unwrap();
        assert!(software_present(&fabric, &server));
        assert_eq!(JavaBackupPlan::new(&server, None, &fabric, false).jar_name.as_deref(), Some("fabric-26.3-0.20.1-installer.jar"));
        let proxy = JavaBackupPlan::new(&server, None, &source, true);
        assert!(proxy.worlds.is_empty());
        assert!(!proxy.exclude_software);
    }
}
