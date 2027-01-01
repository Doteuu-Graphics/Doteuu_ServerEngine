mod backup;
mod backup_java;
mod backup_schedule;
mod bans;
mod cloud;
mod collector;
mod control;
mod create;
mod create_java;
mod database;
mod database_links;
mod database_scan;
mod datapacks;
mod file_guards;
mod java_players;
mod network;
mod discord;
mod encryption;
pub mod events;
mod external;
mod external_java;
mod logs;
mod mail;
mod maintenance;
mod manage;
mod player_actions;
mod players;
mod plugins;
mod preferences;
mod properties;
mod private_files;
mod publisher;
mod recovery;
mod remote;
mod restore;
mod skins;
mod tuning;
mod update;
mod update_java;
mod world;
mod world_reset;
mod app_update;
mod runtimes;
mod restart_schedule;
mod server_configs;
mod server_files;
mod plugin_store;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, RwLock},
    time::Instant,
};

use serde::Serialize;
use tokio::sync::broadcast;

pub use backup::{BackupEntry, BackupList, CreateBackup};
pub use backup_schedule::{BackupScheduleView, UpdateBackupSchedule};
pub use encryption::{BackupEncryptionStatus, SetBackupPassword};
pub use cloud::{CloudBackup, DownloadCloudBackup, FinishGoogleLogin, GoogleLogin, GoogleStatus};
pub use restore::{RestoreBackup, RestoreTarget};
pub use bans::{BanInfo, BanPlayer, UnbanPlayer};
pub use collector::{CollectorCategory, CollectorStatus, UpdateCollector};
pub use control::{CONSOLE_PAGE_MAX, STOP_GRACE};
pub use create_java::{CreateJavaRequest, JavaDefaults, JavaRuntimeStatus, UpdateJavaRuntime};
pub use network::{CreateNetworkRequest, NetworkServerSpec, NetworkView};
pub use database::{DatabaseInfo, DatabaseStatus, DbCredentials, QueryResult, RunQuery};
pub use database_links::{DatabaseLinks, SetDatabaseLink};
pub use publisher::{LinkRequest, ManifestCheck, PlannedFile};
pub use java_players::{JavaPlayerEntry, JavaPlayersView, SetJavaOp, SetJavaWhitelisted};
pub use discord::{AddDiscordWebhook, DiscordTestResult, DiscordWebhookView, UpdateDiscordWebhook};
pub use events::{
    EventCategoryState, EventItem, EventPage, EventSettingsView, EventSource, EventsGuard, ReadEvents,
    UpdateEventSettings,
};
pub use update::{UpdateCheck, UpdateInstance};
pub use world::{WorldGuard, WorldView};
pub use world_reset::{RunWorldReset, UpdateWorldReset, WorldResetView};
pub use mail::{FailedMail, GameItem, MailEntry, MailItem, MailTo, MailView, SendMail};
pub use maintenance::{AddonState, MaintenanceView, PutMaintenance, UpdateMaintenance, WindowView};
pub use restart_schedule::{RestartScheduleView, UpdateRestartSchedule};
pub use app_update::{AppExit, AppUpdateView, UpdateAppUpdate};
pub use private_files::{PrivateFilesView, UpdatePrivateFiles};
pub use server_configs::{ConfigsPreview, ConfigsState, LeftConfig, SentConfigs};
pub use runtimes::InstalledRuntime;
pub use server_files::{
    CheckServerFile, FileSibling, FileVersion, FileVersionText, NewServerFile, SaveServerFile, ServerFile, ServerFileEntry, SiblingSave,
    SyntaxProblem,
};
pub use plugin_store::{InstallPlugin, InstalledPlugin, PluginSearch, PluginSource, PluginVersion};
pub use logs::{ExportFormat, ExportLogs, ExportTicket, LogDownload, LogsGuard, ReadLogs};
pub use manage::{
    DeleteInstance, DeletedInstance, OpenFolder, RenameInstance, RenamedInstance, WorldCopy,
};
pub use player_actions::{EffectKind, PlayerAction, PlayerActionRequest, PlayerActionResult};
pub use remote::{LoginOutcome, RemoteAccessView, RemoteAddress, RemoteListen, RemoteSession, UpdateRemoteAccess, is_public};
pub use datapacks::{DatapackEntry, DatapacksView};
pub use plugins::{PluginEntry, PluginsView};
pub use players::{PlayerEntry, PlayerRef, PlayersView, SetAllowlisted, SetPlayerPermission};
pub use preferences::UpdateUiPreferences;
pub use properties::{ServerProperties, UpdateProperties, UpdatePropertiesRaw};
pub use recovery::RunSettings;
pub use skins::{PlayerSkin, SkinSettings, SkinSource};
pub use tuning::{
    PlayerGameMode, RuleGroup, RuleState, RuleValue, SpawnPoint, TuningAction, TuningResult,
    TuningState, WeatherKind,
};
pub use external::{
    ConfigureExternal, ExternalAccess, ExternalStatus, NetworkSettings, UpdateNetworkSettings,
};
pub use create::{
    BedrockDefaults, ConnectionInfo, CreateBedrockRequest, Difficulty, GameMode, ImportedArchive,
};

use crate::{
    CoreError, CoreResult, ENGINE_NAME, ENGINE_VERSION, Principal,
    authz::{Access, authorize},
    config::EngineConfig,
    events::{EVENT_CAPACITY, EngineEvent},
    instance::{INSTANCE_FILE, InstanceId, InstanceManifest, ServerKind, SourceType},
    logstore::LogStore,
    secrets::SecretStore,
    monitor::{StatsGuard, StatsHub},
    paths::{DataRoot, DataRootMode},
    runtime::{InstanceRuntime, history::PlayerHistories, recovery::RecoveryStatus},
    task::TaskManager,
};

/// 엔진 루트 객체. 셸(데스크톱/Headless/모바일)이 `Arc`로 하나 만들어 API·MCP 계층과 공유한다.
#[derive(Debug)]
pub struct Engine {
    started_at: Instant,
    data_root: DataRoot,
    config: RwLock<EngineConfig>,
    instances: Arc<RwLock<BTreeMap<InstanceId, InstanceRecord>>>,
    tasks: TaskManager,
    /// 생성 중인 인스턴스가 예약한 포트
    reserved_ports: Mutex<HashSet<u16>>,
    /// 인스턴스별 실행 상태 (처음 제어할 때 만든다)
    runtimes: Arc<Mutex<HashMap<InstanceId, Arc<InstanceRuntime>>>>,
    /// 플레이어 접속 기록 (서버를 처음 제어할 때 불러온다)
    histories: PlayerHistories,
    /// 서버·관리 로그 (쓰기 스레드는 처음 기록할 때 만든다)
    logs: Arc<LogStore>,
    /// 스킨 파일과 색인을 한 번에 하나씩 바꾼다
    skin_ops: tokio::sync::Mutex<()>,
    /// 외부 스킨을 받는 중인 서버
    skin_syncing: Mutex<HashSet<InstanceId>>,
    /// 외부 스킨 서비스에 한 번에 하나의 조회만 보낸다
    skin_lookup_lane: tokio::sync::Mutex<()>,
    events: broadcast::Sender<EngineEvent>,
    /// 이벤트 화면을 연 구독자 수 (서버별). 0이면 실시간 이벤트를 만들지 않는다.
    event_watchers: Arc<Mutex<HashMap<InstanceId, usize>>>,
    /// 로그 화면을 연 구독자 수 (서버별). 0이면 실시간 로그를 보내지 않는다.
    log_watchers: Arc<Mutex<HashMap<InstanceId, usize>>>,
    /// 내려받기를 기다리는 로그 내보내기 (표 → 조건)
    log_exports: Mutex<HashMap<String, logs::PendingExport>>,
    /// 서버별 마지막 청크 집계 (`db` 폴더가 바뀌면 다시 센다)
    world_census: Mutex<HashMap<InstanceId, world::CachedCensus>>,
    /// 청크를 세는 중인 서버
    world_counting: Mutex<HashSet<InstanceId>>,
    /// 월드 화면을 연 구독자와 애드온에 켠 상태를 다시 알리는 작업
    world_watchers: Arc<Mutex<world::WorldWatchers>>,
    world_wake: Arc<tokio::sync::Notify>,
    /// 웹훅 주소 같은 비밀값 (D-035)
    secrets: Arc<SecretStore>,
    /// 디스코드 웹훅 전송 (보낼 것이 생길 때 시작)
    discord: Arc<discord::DiscordHub>,
    /// 자원 사용량 샘플링 (구독 중일 때만)
    stats: Arc<StatsHub>,
    /// 외부 공개 변경을 한 번에 하나씩 처리
    external_ops: tokio::sync::Mutex<()>,
    /// 서버 폴더 열기 (데스크톱 셸만 등록)
    folder_opener: OnceLock<manage::FolderOpener>,
    /// 앱 끝내기 (데스크톱 셸만 등록, 업데이트 설치 때)
    app_exit: OnceLock<app_update::AppExitHook>,
    /// 엔진 업데이트 확인 결과
    update: Mutex<app_update::UpdateState>,
    /// 백업 중인 서버 → 작업 ID
    backups_running: Mutex<HashMap<InstanceId, String>>,
    /// 공식 파일 비교용 CRC 캐시
    crc_cache: backup::CrcCache,
    /// 예약 백업 실행기를 깨운다 (예약 변경·서버 추가)
    backup_wake: Arc<tokio::sync::Notify>,
    /// 서버가 바빠 미룬 예약 백업 → 다시 시도할 시각
    backup_retry: Mutex<HashMap<InstanceId, u64>>,
    /// 월드 초기화 실행기를 깨운다 (예약 변경·실행 끝)
    reset_wake: Arc<tokio::sync::Notify>,
    /// 예약 초기화의 예약 버전과 진행 중인 것
    reset_state: Mutex<world_reset::ResetState>,
    /// 예약 재시작 실행기를 깨운다
    restart_wake: Arc<tokio::sync::Notify>,
    restart_state: Mutex<restart_schedule::RestartState>,
    /// 점검: 꺼진 서버 대신 답하는 포트와 실행기를 깨우는 것
    maintenance: maintenance::MaintenanceState,
    /// 공유 데이터베이스(MariaDB) 프로세스
    database: tokio::sync::Mutex<database::DbProcess>,
    /// Google Drive 연결 (로그인 대기, 접근 토큰, 폴더)
    google: cloud::GoogleState,
    /// 다른 기기의 브라우저 접속 (M4)
    remote: remote::RemoteState,
}

#[derive(Debug, Clone)]
struct InstanceRecord {
    manifest: InstanceManifest,
}

/// 엔진 기본 정보
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineInfo {
    pub name: &'static str,
    pub version: &'static str,
    pub os: &'static str,
    pub arch: &'static str,
    pub uptime_secs: u64,
    pub data_root: PathBuf,
    pub data_root_mode: DataRootMode,
    pub instance_count: usize,
    /// 이 호출자가 서버 폴더를 열 수 있는지 (데스크톱 앱의 로컬 사용자만)
    pub can_open_folder: bool,
    /// 다른 기기에서 로그인해 보고 있는지
    pub remote_user: bool,
    /// 다른 기기의 접속을 허용해 두었는지
    pub remote_enabled: bool,
}

/// 서버 실행 상태 (runtime 모듈이 갱신)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InstanceStatus {
    Stopped,
    Starting,
    Running,
    Stopping,
    Crashed,
}

/// UI·API·MCP에 보여주는 인스턴스 요약
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceSummary {
    pub id: InstanceId,
    pub name: String,
    pub kind: ServerKind,
    pub source_type: SourceType,
    pub version: Option<String>,
    /// 자바 서버 소프트웨어 (베드락은 없음)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub software: Option<crate::instance::JavaSoftware>,
    /// Paper·Velocity 빌드 번호
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// 속한 네트워크
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<crate::instance::NetworkMember>,
    /// 연결한 배포 (M7)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher: Option<crate::instance::PublisherLink>,
    pub created_at: String,
    pub status: InstanceStatus,
    pub pid: Option<u32>,
    /// 현재 실행이 시작된 시각
    pub started_at: Option<String>,
    pub last_exit_code: Option<i32>,
    /// 지금 접속 중인 플레이어 수
    pub players_online: usize,
    /// 자동 재시작 대기 또는 중단 상태
    pub recovery: Option<RecoveryStatus>,
}

impl Engine {
    /// DataRoot를 열어 엔진을 준비한다: 폴더 구조 보장 → 설정 로드 → 인스턴스 스캔.
    pub fn open(data_root: DataRoot) -> CoreResult<Self> {
        data_root
            .ensure_layout()
            .map_err(|e| CoreError::io(data_root.path(), e))?;
        let config = EngineConfig::load_or_create(&data_root.config_file())?;
        cleanup_leftovers(&data_root);
        let instances = scan_instances(&data_root.instances_dir())?;
        tracing::info!(
            "data root {} ({:?}), {} instance(s)",
            data_root.path().display(),
            data_root.mode(),
            instances.len()
        );
        let events = broadcast::channel(EVENT_CAPACITY).0;
        let instances = Arc::new(RwLock::new(instances));
        let secrets = Arc::new(SecretStore::new(data_root.path().join("secrets.bin")));
        let discord = Arc::new(discord::DiscordHub::new(
            Arc::clone(&secrets),
            Arc::clone(&instances),
            data_root.instances_dir(),
        ));
        let runtimes: Arc<Mutex<HashMap<InstanceId, Arc<InstanceRuntime>>>> = Arc::default();
        let pid_of = {
            let runtimes = Arc::clone(&runtimes);
            Arc::new(move |id: &InstanceId| {
                runtimes
                    .lock()
                    .expect("runtimes lock")
                    .get(id)
                    .and_then(|r| r.snapshot().pid)
            })
        };
        Ok(Self {
            started_at: Instant::now(),
            data_root,
            config: RwLock::new(config),
            instances,
            tasks: TaskManager::new(events.clone()),
            reserved_ports: Mutex::new(HashSet::new()),
            runtimes,
            histories: PlayerHistories::default(),
            logs: Arc::new(LogStore::default()),
            skin_ops: tokio::sync::Mutex::new(()),
            skin_syncing: Mutex::new(HashSet::new()),
            skin_lookup_lane: tokio::sync::Mutex::new(()),
            stats: StatsHub::new(events.clone(), pid_of),
            external_ops: tokio::sync::Mutex::new(()),
            folder_opener: OnceLock::new(),
            app_exit: OnceLock::new(),
            update: Mutex::default(),
            backups_running: Mutex::default(),
            crc_cache: Arc::default(),
            backup_wake: Arc::default(),
            backup_retry: Mutex::default(),
            reset_wake: Arc::default(),
            reset_state: Mutex::default(),
            restart_wake: Arc::default(),
            restart_state: Mutex::default(),
            maintenance: maintenance::MaintenanceState::default(),
            database: tokio::sync::Mutex::default(),
            google: cloud::GoogleState::default(),
            remote: remote::RemoteState::default(),
            event_watchers: Arc::default(),
            log_watchers: Arc::default(),
            log_exports: Mutex::default(),
            world_census: Mutex::default(),
            world_counting: Mutex::default(),
            world_watchers: Arc::default(),
            world_wake: Arc::default(),
            secrets,
            discord,
            events,
        })
    }

    /// 인스턴스 자원 사용량 구독. 가드를 버리면 해제되고, 구독자가 없으면 샘플링이 멈춘다.
    pub fn watch_instance_stats(&self, who: &Principal, id: &InstanceId) -> CoreResult<StatsGuard> {
        authorize(who, Access::Read)?;
        if !self.instances.read().expect("instances lock").contains_key(id) {
            return Err(CoreError::InstanceNotFound(id.to_string()));
        }
        Ok(self.stats.watch_instance(id.clone()))
    }

    /// 호스트 자원 사용량 구독
    pub fn watch_host_stats(&self, who: &Principal) -> CoreResult<StatsGuard> {
        authorize(who, Access::Read)?;
        Ok(self.stats.watch_host())
    }

    pub fn data_root(&self) -> &DataRoot {
        &self.data_root
    }

    /// 셸이 시작할 때 쓰는 설정 사본 (API 포트 등)
    pub fn config(&self) -> EngineConfig {
        self.config.read().expect("config lock").clone()
    }

    /// 엔진 정보
    pub fn info(&self, who: &Principal) -> CoreResult<EngineInfo> {
        authorize(who, Access::Read)?;
        Ok(EngineInfo {
            name: ENGINE_NAME,
            version: ENGINE_VERSION,
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            uptime_secs: self.started_at.elapsed().as_secs(),
            data_root: self.data_root.path().to_owned(),
            data_root_mode: self.data_root.mode(),
            instance_count: self.instances.read().expect("instances lock").len(),
            can_open_folder: self.can_open_folder(who),
            remote_user: matches!(who, Principal::RemoteUser { .. }),
            remote_enabled: self.config.read().expect("config lock").remote.enabled,
        })
    }

    /// 인스턴스 목록 (생성 순)
    pub fn list_instances(&self, who: &Principal) -> CoreResult<Vec<InstanceSummary>> {
        authorize(who, Access::Read)?;
        let instances = self.instances.read().expect("instances lock");
        let runtimes = self.runtimes.lock().expect("runtimes lock");
        Ok(instances
            .values()
            .map(|r| summarize(r, runtimes.get(&r.manifest.id).map(Arc::as_ref)))
            .collect())
    }

    /// 인스턴스 하나
    pub fn get_instance(&self, who: &Principal, id: &InstanceId) -> CoreResult<InstanceSummary> {
        authorize(who, Access::Read)?;
        let instances = self.instances.read().expect("instances lock");
        let runtimes = self.runtimes.lock().expect("runtimes lock");
        instances
            .get(id)
            .map(|r| summarize(r, runtimes.get(id).map(Arc::as_ref)))
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))
    }

    /// 인스턴스 폴더 경로
    pub fn instance_dir(&self, id: &InstanceId) -> PathBuf {
        self.data_root.instances_dir().join(id.as_str())
    }
}

fn summarize(record: &InstanceRecord, runtime: Option<&InstanceRuntime>) -> InstanceSummary {
    let m = &record.manifest;
    let (status, snap) = runtime.map_or_else(
        || (InstanceStatus::Stopped, Default::default()),
        |r| (r.status(), r.snapshot()),
    );
    InstanceSummary {
        id: m.id.clone(),
        name: m.name.clone(),
        kind: m.kind,
        source_type: m.source.source_type,
        version: m.source.version.clone(),
        software: m.source.software,
        build: m.source.build.clone(),
        network: m.network.clone(),
        publisher: m.publisher.clone(),
        created_at: m.created_at.clone(),
        status,
        pid: snap.pid,
        started_at: snap.started_at,
        last_exit_code: snap.last_exit_code,
        players_online: runtime.map_or(0, InstanceRuntime::online_count),
        recovery: snap.recovery,
    }
}

/// 이전 실행이 중단되며 남긴 생성 중·삭제 중 폴더, 만들다 만 월드 사본, 받다 만 파일(`*.part`)을 지운다.
fn cleanup_leftovers(root: &DataRoot) {
    if let Ok(entries) = std::fs::read_dir(root.instances_dir()) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(create::STAGING_PREFIX)
                || name.starts_with(manage::DELETING_PREFIX)
                || name.starts_with(restore::RESTORING_PREFIX)
            {
                tracing::info!("removing leftover {}", entry.path().display());
                let _ = std::fs::remove_dir_all(entry.path());
            } else if InstanceId::parse(&name).is_ok() {
                // 업데이트가 중간에 멈춰 남은 서버 폴더
                update::recover_interrupted(&entry.path());
            } else if let Some(id) = name.strip_prefix(restore::REPLACED_PREFIX)
                && InstanceId::parse(id).is_ok()
            {
                // 덮어쓰기 복원 중 비켜 둔 원래 폴더: 새 폴더를 넣지 못했으면 되돌리고, 넣었으면 지운다
                let original = root.instances_dir().join(id);
                if original.exists() {
                    let _ = std::fs::remove_dir_all(entry.path());
                } else {
                    tracing::warn!("restoring interrupted server folder {id}");
                    let _ = std::fs::rename(entry.path(), &original);
                }
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(root.backups_dir().join(manage::WORLD_COPIES_DIR)) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(manage::PARTIAL_PREFIX) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    // 만들다 만 백업 파일과 임시 복사 폴더 (backups/<id>/.partial-*)
    if let Ok(dirs) = std::fs::read_dir(root.backups_dir()) {
        for dir in dirs.flatten() {
            if !dir.file_name().to_str().is_some_and(|n| InstanceId::parse(n).is_ok()) {
                continue;
            }
            for entry in std::fs::read_dir(dir.path()).into_iter().flatten().flatten() {
                if entry.file_name().to_string_lossy().starts_with(backup::PARTIAL_PREFIX) {
                    let path = entry.path();
                    let _ = if path.is_dir() {
                        std::fs::remove_dir_all(&path)
                    } else {
                        std::fs::remove_file(&path)
                    };
                }
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(root.downloads_dir()) {
        for entry in entries.flatten() {
            if entry.path().extension().is_some_and(|e| e == "part") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// `instances/` 아래의 `<ULID>/instance.toml`을 읽는다.
/// 형식이 틀린 폴더·파일은 경고만 남기고 건너뛴다 (엔진 시작을 막지 않음).
fn scan_instances(dir: &Path) -> CoreResult<BTreeMap<InstanceId, InstanceRecord>> {
    let mut found = BTreeMap::new();
    let entries = std::fs::read_dir(dir).map_err(|e| CoreError::io(dir, e))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(folder) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Ok(id) = InstanceId::parse(folder) else {
            tracing::warn!("skipping non-instance folder {}", path.display());
            continue;
        };
        let manifest_path = path.join(INSTANCE_FILE);
        match InstanceManifest::load(&manifest_path) {
            Ok(manifest) if manifest.id == id => {
                found.insert(id, InstanceRecord { manifest });
            }
            Ok(manifest) => tracing::warn!(
                "skipping {}: id {} does not match folder name",
                manifest_path.display(),
                manifest.id
            ),
            Err(e) => tracing::warn!("skipping instance: {e}"),
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance::{Channel, Source};

    fn temp_engine() -> (tempfile::TempDir, DataRoot) {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        (tmp, root)
    }

    fn write_instance(root: &DataRoot, name: &str) -> InstanceManifest {
        let m = InstanceManifest::new(
            name,
            ServerKind::Bedrock,
            Source {
                source_type: SourceType::Vanilla,
                channel: Some(Channel::Release),
                version: Some("1.21.120.4".into()),
                software: None,
                build: None,
            },
        )
        .unwrap();
        let dir = root.instances_dir().join(m.id.as_str());
        std::fs::create_dir_all(&dir).unwrap();
        m.save(&dir.join(INSTANCE_FILE)).unwrap();
        m
    }

    #[test]
    fn open_creates_layout_and_config() {
        let (_tmp, root) = temp_engine();
        let engine = Engine::open(root.clone()).unwrap();
        assert!(root.config_file().is_file());
        let info = engine.info(&Principal::LocalUi).unwrap();
        assert_eq!(info.version, ENGINE_VERSION);
        assert_eq!(info.instance_count, 0);
    }

    #[test]
    fn lists_valid_instances_and_skips_broken() {
        let (_tmp, root) = temp_engine();
        root.ensure_layout().unwrap();
        let a = write_instance(&root, "첫 서버");
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = write_instance(&root, "둘째 서버");
        // 잘못된 폴더들
        std::fs::create_dir_all(root.instances_dir().join("not-an-id")).unwrap();
        let broken = root.instances_dir().join(InstanceId::generate().as_str());
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join(INSTANCE_FILE), "garbage = [").unwrap();

        let engine = Engine::open(root).unwrap();
        let list = engine.list_instances(&Principal::LocalUi).unwrap();
        let names: Vec<_> = list.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["첫 서버", "둘째 서버"]);
        assert_eq!(list[0].status, InstanceStatus::Stopped);

        let got = engine.get_instance(&Principal::LocalUi, &b.id).unwrap();
        assert_eq!(got.id, b.id);
        assert!(engine.get_instance(&Principal::LocalUi, &a.id).is_ok());
        assert!(matches!(
            engine.get_instance(&Principal::LocalUi, &InstanceId::generate()),
            Err(CoreError::InstanceNotFound(_))
        ));
    }

    #[test]
    fn agents_are_denied_until_scopes_exist() {
        let (_tmp, root) = temp_engine();
        let engine = Engine::open(root).unwrap();
        let agent = Principal::Agent {
            token_id: "t".into(),
        };
        assert!(matches!(
            engine.list_instances(&agent),
            Err(CoreError::PermissionDenied)
        ));
    }
}
