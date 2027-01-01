//! 도트 서버 엔진 코어.
//!
//! 플랫폼·UI·네트워크와 무관한 엔진 기능(인스턴스, 프로세스 감독, 프로비저닝, 백업, 모니터링)을 담는다.
//! HTTP API(`dse-api`)와 MCP(`dse-mcp`)는 이 크레이트의 서비스 함수를 호출하는 얇은 어댑터다.
//! 모든 서비스 함수는 호출 주체([`Principal`])를 받아 [`authz::authorize`]로 검사한다.
//! (docs/planning/ARCHITECTURE.md §1-5, §10.1)

pub mod authz;
pub mod backup;
pub mod cloud;
pub mod config;
pub mod crypto;
mod engine;
mod error;
pub mod events;
pub mod instance;
pub mod logstore;
pub mod maintenance;
pub mod monitor;
pub mod netdiag;
pub mod network;
pub mod paths;
mod principal;
pub mod provision;
pub mod runtime;
pub mod schedule;
pub mod secrets;
pub mod skin;
pub mod task;
pub mod util;
pub mod world;

pub use engine::{
    FailedMail, GameItem, MailEntry, MailItem, MailTo, MailView, SendMail,
    AddonState, MaintenanceView, PutMaintenance, UpdateMaintenance, WindowView,
    ConfigsPreview, ConfigsState, LeftConfig, SentConfigs, LinkRequest, ManifestCheck, PlannedFile, PrivateFilesView, UpdatePrivateFiles,
    AddDiscordWebhook, UpdateCheck, UpdateInstance, CloudBackup, DownloadCloudBackup, FinishGoogleLogin, GoogleLogin, GoogleStatus, BackupEncryptionStatus, SetBackupPassword, BackupEntry, BackupList, BackupScheduleView, UpdateBackupSchedule, RunWorldReset, UpdateWorldReset, WorldResetView, RestartScheduleView, UpdateRestartSchedule, AppExit, AppUpdateView, UpdateAppUpdate, InstalledRuntime, SaveServerFile, ServerFile, ServerFileEntry, CheckServerFile, FileSibling, FileVersion, FileVersionText, NewServerFile, SiblingSave, SyntaxProblem, InstallPlugin, InstalledPlugin, PluginSearch, PluginSource, PluginVersion, CreateBackup, RestoreBackup, RestoreTarget, BanInfo, BanPlayer, BedrockDefaults, DiscordTestResult, DiscordWebhookView,
    UpdateDiscordWebhook, CollectorCategory, CollectorStatus, CONSOLE_PAGE_MAX, ConfigureExternal, ConnectionInfo, CreateBedrockRequest, DatabaseInfo, DatabaseLinks, DatabaseStatus, DbCredentials, QueryResult, RunQuery, SetDatabaseLink, CreateJavaRequest, CreateNetworkRequest, NetworkServerSpec, NetworkView, JavaDefaults, JavaRuntimeStatus, UpdateJavaRuntime, JavaPlayerEntry, JavaPlayersView, SetJavaOp, SetJavaWhitelisted, PluginEntry, PluginsView, DatapackEntry, DatapacksView, LoginOutcome, RemoteAccessView, RemoteAddress, RemoteListen, RemoteSession, UpdateRemoteAccess, is_public,
    DeleteInstance, DeletedInstance, Difficulty, EffectKind, Engine, EngineInfo, EventCategoryState,
    EventItem, EventPage, EventSettingsView, EventSource, EventsGuard, ExternalAccess, ReadEvents,
    UpdateEventSettings,
    ExternalStatus, GameMode, ImportedArchive, InstanceStatus, InstanceSummary, NetworkSettings,
    OpenFolder, PlayerAction, PlayerActionRequest, PlayerActionResult, PlayerEntry, PlayerGameMode,
    PlayerRef, PlayerSkin, PlayersView, RenameInstance, RenamedInstance, RuleGroup, RuleState,
    ExportFormat, ExportLogs, ExportTicket, LogDownload, LogsGuard, ReadLogs, RuleValue, RunSettings, STOP_GRACE, ServerProperties, SetAllowlisted, SetPlayerPermission,
    SkinSettings, SkinSource, SpawnPoint, UnbanPlayer, UpdateCollector, TuningAction, TuningResult, TuningState, UpdateNetworkSettings, UpdateProperties,
    UpdatePropertiesRaw, UpdateUiPreferences, WeatherKind, WorldCopy, WorldGuard, WorldView,
};
pub use error::{CoreError, CoreResult};
pub use instance::InstanceId;
pub use paths::{DataRoot, DataRootMode};
pub use principal::Principal;

/// 제품 이름
pub const ENGINE_NAME: &str = "Doteuu Server Engine";
/// 엔진 버전 (워크스페이스 버전)
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");
