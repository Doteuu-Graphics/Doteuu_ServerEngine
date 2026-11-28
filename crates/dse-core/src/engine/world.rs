//! 월드 관리 (M2.6-6): 용량·구성, `level.dat` 정보, 생성된 청크 집계
//!
//! 모두 화면을 열 때만 낮은 우선순위로 계산한다. 청크 집계는 LevelDB를 직접 읽으므로
//! 서버가 꺼져 있을 때만 하고, 서버가 시작되면 멈춘다. 결과는 `db` 폴더가 바뀔 때까지 기억한다.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use tokio::sync::Notify;

use serde::Serialize;

use super::{Engine, InstanceStatus};
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    instance::SERVER_DIR,
    provision::{properties, settings},
    util::BackgroundPriority,
    world::{self, ChunkSummary, LevelInfo, WorldDisk, leveldb},
};

/// 월드 화면에 보여 주는 값
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldView {
    /// `server.properties`의 `level-name`
    pub level_name: String,
    /// 월드 폴더가 있는지 (서버를 한 번도 시작하지 않았으면 없다)
    pub exists: bool,
    /// 서버가 실행 중이면 청크를 새로 셀 수 없다
    pub running: bool,
    pub disk: Option<WorldDisk>,
    pub level: Option<LevelInfo>,
    /// 마지막 청크 집계
    pub chunks: Option<ChunkSummary>,
    /// 집계한 뒤 월드가 바뀌었다
    pub chunks_stale: bool,
    pub counting: bool,
}

#[derive(Debug)]
pub(super) struct CachedCensus {
    signature: u64,
    summary: ChunkSummary,
}

/// 위치 조회를 켠 상태를 다시 알리는 간격. 애드온은 15초 동안 소식이 없으면 스스로 멈춘다.
const WATCH_RENEW: Duration = Duration::from_secs(5);

/// 월드 화면을 연 구독자
#[derive(Debug, Default)]
pub(super) struct WorldWatchers {
    counts: HashMap<InstanceId, usize>,
    /// 켠 상태를 다시 알리는 작업이 도는 서버
    renewing: HashSet<InstanceId>,
}

/// 월드 실시간 구독. 버리면 해제되고, 마지막 구독자가 나가면 애드온의 조회를 끈다.
#[derive(Debug)]
pub struct WorldGuard {
    watchers: Arc<Mutex<WorldWatchers>>,
    wake: Arc<Notify>,
    id: InstanceId,
}

impl Drop for WorldGuard {
    fn drop(&mut self) {
        let mut watchers = self.watchers.lock().expect("world watchers");
        if let Some(count) = watchers.counts.get_mut(&self.id) {
            *count -= 1;
            if *count == 0 {
                watchers.counts.remove(&self.id);
            }
        }
        drop(watchers);
        self.wake.notify_waiters();
    }
}

fn unix_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn is_idle(status: InstanceStatus) -> bool {
    matches!(status, InstanceStatus::Stopped | InstanceStatus::Crashed)
}

impl Engine {
    /// (월드 이름, 월드 폴더)
    fn world_dir(&self, id: &InstanceId) -> CoreResult<(String, PathBuf)> {
        let server = self.instance_dir(id).join(SERVER_DIR);
        let path = server.join("server.properties");
        let text = std::fs::read_to_string(&path).map_err(|e| CoreError::io(&path, e))?;
        let level = settings::validate_level_name(properties::get(&text, "level-name").unwrap_or("Bedrock level"))?;
        let dir = server.join("worlds").join(&level);
        Ok((level, dir))
    }

    fn world_idle(&self, id: &InstanceId) -> bool {
        self.runtimes.lock().expect("runtimes lock").get(id).is_none_or(|r| is_idle(r.status()))
    }

    /// 월드 실시간 구독 (`Read`). 구독자가 있는 동안만 수집 애드온이 1초마다 위치를 보낸다.
    pub fn watch_world(&self, who: &Principal, id: &InstanceId) -> CoreResult<WorldGuard> {
        authorize(who, Access::Read)?;
        if !self.instances.read().expect("instances lock").contains_key(id) {
            return Err(CoreError::InstanceNotFound(id.to_string()));
        }
        let start = {
            let mut watchers = self.world_watchers.lock().expect("world watchers");
            *watchers.counts.entry(id.clone()).or_insert(0) += 1;
            watchers.renewing.insert(id.clone())
        };
        if start {
            let watchers = Arc::clone(&self.world_watchers);
            let wake = Arc::clone(&self.world_wake);
            let runtimes = Arc::clone(&self.runtimes);
            let owner = id.clone();
            tokio::spawn(async move {
                loop {
                    let runtime = runtimes.lock().expect("runtimes lock").get(&owner).cloned();
                    let watching = watchers.lock().expect("world watchers").counts.contains_key(&owner);
                    if !watching {
                        if let Some(runtime) = &runtime {
                            runtime.set_world_watch(false).await;
                        }
                        let mut guard = watchers.lock().expect("world watchers");
                        // 끄는 사이에 다시 연 사람이 있으면 계속한다
                        if !guard.counts.contains_key(&owner) {
                            guard.renewing.remove(&owner);
                            return;
                        }
                        continue;
                    }
                    if let Some(runtime) = runtime.filter(|r| r.status() == InstanceStatus::Running) {
                        runtime.set_world_watch(true).await;
                    }
                    tokio::select! {
                        () = tokio::time::sleep(WATCH_RENEW) => {}
                        () = wake.notified() => {}
                    }
                }
            });
        }
        Ok(WorldGuard {
            watchers: Arc::clone(&self.world_watchers),
            wake: Arc::clone(&self.world_wake),
            id: id.clone(),
        })
    }

    /// 월드 용량·정보와 마지막 청크 집계 (`Read`)
    pub async fn world_info(&self, who: &Principal, id: &InstanceId) -> CoreResult<WorldView> {
        authorize(who, Access::Read)?;
        self.get_instance(who, id)?;
        let (level_name, dir) = self.world_dir(id)?;
        let running = !self.world_idle(id);
        let read_dir = dir.clone();
        let (disk, level, signature) = tokio::task::spawn_blocking(move || {
            let _low = BackgroundPriority::enter();
            if !read_dir.is_dir() {
                return (None, None, None);
            }
            (
                world::disk_usage(&read_dir).ok(),
                world::read_level(&read_dir).ok(),
                world::db_signature(&read_dir.join("db")).ok(),
            )
        })
        .await
        .map_err(|e| CoreError::Internal(format!("world read failed: {e}")))?;
        let (chunks, chunks_stale) = match self.world_census.lock().expect("world census").get(id) {
            Some(cached) => (Some(cached.summary.clone()), signature != Some(cached.signature)),
            None => (None, false),
        };
        Ok(WorldView {
            level_name,
            exists: disk.is_some(),
            running,
            disk,
            level,
            chunks,
            chunks_stale,
            counting: self.world_counting.lock().expect("world counting").contains(id),
        })
    }

    /// 생성된 청크를 센다 (`Read`). 서버가 꺼져 있을 때만 하고, 도중에 서버가 시작되면 멈춘다.
    pub async fn count_chunks(&self, who: &Principal, id: &InstanceId) -> CoreResult<WorldView> {
        authorize(who, Access::Read)?;
        self.get_instance(who, id)?;
        if !self.world_idle(id) {
            return Err(CoreError::Conflict("stop the server to count chunks".into()));
        }
        let (_, dir) = self.world_dir(id)?;
        let db = dir.join("db");
        if !db.is_dir() {
            return Err(CoreError::Conflict("the world has not been created yet".into()));
        }
        if !self.world_counting.lock().expect("world counting").insert(id.clone()) {
            return Err(CoreError::Conflict("chunks are already being counted".into()));
        }
        let runtimes = Arc::clone(&self.runtimes);
        let owner = id.clone();
        let result = tokio::task::spawn_blocking(move || {
            let _low = BackgroundPriority::enter();
            let started = Instant::now();
            let signature = world::db_signature(&db)?;
            let keep_going =
                || runtimes.lock().expect("runtimes lock").get(&owner).is_none_or(|r| is_idle(r.status()));
            let census = leveldb::census(&db, &keep_going)?;
            let summary = world::summarize(&census, unix_secs(), started.elapsed().as_millis() as u64);
            Ok::<_, std::io::Error>(CachedCensus { signature, summary })
        })
        .await;
        self.world_counting.lock().expect("world counting").remove(id);
        let cached = result
            .map_err(|e| CoreError::Internal(format!("chunk count failed: {e}")))?
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::Interrupted => CoreError::Conflict("the server started while counting".into()),
                _ => CoreError::io(dir.join("db"), e),
            })?;
        self.world_census.lock().expect("world census").insert(id.clone(), cached);
        self.world_info(who, id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DataRoot, DataRootMode,
        instance::{Channel, INSTANCE_FILE, InstanceManifest, ServerKind, Source, SourceType},
        world::leveldb::tests::{chunk_version_key, write_manifest, write_table},
    };

    #[tokio::test]
    async fn world_view_and_chunk_count_are_cached_until_the_world_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        root.ensure_layout().unwrap();
        let source = Source { source_type: SourceType::Vanilla, channel: Some(Channel::Release), version: Some("1.0.0".into()), software: None, build: None };
        let manifest = InstanceManifest::new("world", ServerKind::Bedrock, source).unwrap();
        let dir = root.instances_dir().join(manifest.id.as_str());
        let server = dir.join(SERVER_DIR);
        std::fs::create_dir_all(&server).unwrap();
        manifest.save(&dir.join(INSTANCE_FILE)).unwrap();
        std::fs::write(server.join("server.properties"), "level-name=도트 월드\r\n").unwrap();
        let engine = Engine::open(root).unwrap();
        let who = Principal::LocalUi;
        let id = manifest.id.clone();

        let view = engine.world_info(&who, &id).await.unwrap();
        assert_eq!(view.level_name, "도트 월드");
        assert!(!view.exists);
        assert!(engine.count_chunks(&who, &id).await.is_err(), "no world yet");

        let db = server.join("worlds").join("도트 월드").join("db");
        std::fs::create_dir_all(&db).unwrap();
        write_table(&db.join("000005.ldb"), &[(chunk_version_key(0, 1, 2), 1, true), (chunk_version_key(1, 0, 0), 2, true)]);
        write_manifest(&db, &[(0, 5)], &[], 6);
        let view = engine.count_chunks(&who, &id).await.unwrap();
        let chunks = view.chunks.unwrap();
        assert_eq!(chunks.total, 2);
        assert_eq!(chunks.dimensions.iter().map(|d| d.id).collect::<Vec<_>>(), ["overworld", "nether"]);
        assert!(view.exists && !view.chunks_stale && !view.counting);
        assert!(view.disk.unwrap().db_bytes > 0);

        std::fs::write(db.join("000006.log"), b"").unwrap();
        assert!(engine.world_info(&who, &id).await.unwrap().chunks_stale);
        let agent = Principal::Agent { token_id: "t".into() };
        assert!(engine.world_info(&agent, &id).await.is_err());
    }

    #[test]
    fn only_stopped_or_crashed_servers_are_idle() {
        assert!(is_idle(InstanceStatus::Stopped));
        assert!(is_idle(InstanceStatus::Crashed));
        assert!(!is_idle(InstanceStatus::Running));
        assert!(!is_idle(InstanceStatus::Starting));
        assert!(!is_idle(InstanceStatus::Stopping));
    }
}
