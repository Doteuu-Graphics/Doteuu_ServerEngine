//! 도트 서버 엔진 HTTP/WebSocket API.
//!
//! 로컬 데스크톱 WebView와 원격 브라우저가 같은 API와 같은 웹 UI를 사용한다. (DECISIONS D-003, D-009)
//! 핸들러는 인증 미들웨어가 넣어 준 [`Principal`]과 함께 코어 서비스 함수를 호출하기만 한다.

mod auth;
mod error;
mod remote;
mod ui;
mod ws;

use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    body::Bytes,
    http::{StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::{delete, get},
};
use axum::{
    extract::DefaultBodyLimit,
    routing::{post, put},
};
use dse_core::{
    LinkRequest, ManifestCheck,
    AddDiscordWebhook, UpdateCheck, UpdateInstance, CloudBackup, DownloadCloudBackup, FinishGoogleLogin, GoogleLogin, GoogleStatus, BackupEncryptionStatus, SetBackupPassword, BackupList, BackupScheduleView, RunWorldReset, UpdateWorldReset, WorldResetView, RestartScheduleView, UpdateRestartSchedule, SaveServerFile, ServerFile, ServerFileEntry, CheckServerFile, FileSibling, FileVersion, FileVersionText, NewServerFile, SyntaxProblem, InstallPlugin, InstalledPlugin, PluginSearch, PluginVersion, BanPlayer, CreateBackup, RestoreBackup, UpdateBackupSchedule, BedrockDefaults, DiscordTestResult, DiscordWebhookView,
    UpdateDiscordWebhook, CollectorStatus, ConfigureExternal, ConnectionInfo, CoreError, CreateBedrockRequest, DatabaseInfo, DatabaseLinks, DatabaseStatus, DbCredentials, QueryResult, RunQuery, SetDatabaseLink, CreateJavaRequest, JavaDefaults,
    DeleteInstance, DeletedInstance, Engine, EngineInfo, EventPage, EventSettingsView, ExportLogs, ExternalStatus,
    ImportedArchive, ReadEvents, UpdateEventSettings,
    InstanceId, InstanceSummary, NetworkSettings, PlayerActionRequest, PlayerActionResult,
    PlayerRef, PlayerSkin, PlayersView, Principal, ReadLogs, RenameInstance,
    RenamedInstance, RunSettings, ServerProperties, SetAllowlisted, SetPlayerPermission,
    SkinSettings, TuningAction, TuningResult, TuningState, UnbanPlayer, UpdateCollector,
    UpdateNetworkSettings, UpdateProperties, UpdatePropertiesRaw, UpdateUiPreferences, WorldView,
    config::UiPreferences,
    instance::Channel,
    logstore::LogPage,
    netdiag::NetworkDiagnosis,
    provision::bedrock::BedrockRelease,
    runtime::{console::ConsolePage, history::PlayerSession},
    skin::{MAX_SKIN_BYTES, SkinModel},
    task::TaskInfo,
};
use serde::Deserialize;
use serde_json::json;
use tokio::net::TcpListener;

pub use auth::generate_token;
pub use remote::run_remote;
use error::ApiResult;

/// 엔진 API 기본 포트. (마인크래프트 25565 근처, Windows Hyper-V/WSL 예약 포트 범위에 자주 걸리는 8xxx대 회피)
pub const DEFAULT_PORT: u16 = dse_core::config::DEFAULT_API_PORT;

/// 바인딩 실패 원인에 대한 사용자용 힌트
pub fn bind_error_hint(err: &std::io::Error) -> Option<&'static str> {
    match err.kind() {
        std::io::ErrorKind::AddrInUse => Some("다른 프로그램이 이 포트를 사용 중입니다. 다른 포트를 지정하세요."),
        std::io::ErrorKind::PermissionDenied => Some(
            "Windows가 예약한 포트일 수 있습니다 (Hyper-V/WSL). \
             `netsh int ipv4 show excludedportrange protocol=tcp`로 확인 후 다른 포트를 지정하세요.",
        ),
        _ => None,
    }
}

/// API 계층이 공유하는 상태
#[derive(Clone)]
pub struct ApiState {
    engine: Arc<Engine>,
    entrance: Entrance,
}

/// 어느 입구로 들어왔는지. 입구마다 받는 인증이 다르다.
#[derive(Clone)]
enum Entrance {
    /// 이 기기의 화면 (실행할 때 만든 토큰)
    Local(Arc<str>),
    /// 다른 기기의 브라우저 (로그인 세션, `remote.rs`)
    Remote,
}

impl ApiState {
    /// `local_token`: 이번 실행에서만 유효한 로컬 UI 토큰 ([`generate_token`])
    pub fn new(engine: Arc<Engine>, local_token: impl Into<Arc<str>>) -> Self {
        Self {
            engine,
            entrance: Entrance::Local(local_token.into()),
        }
    }

    fn remote(engine: Arc<Engine>) -> Self {
        Self { engine, entrance: Entrance::Remote }
    }
}

/// 전체 라우터: `/api/v1/*` + 그 외 경로는 내장 웹 UI
pub fn router(state: ApiState) -> Router {
    Router::new()
        .nest("/api/v1", api_routes(state.clone()))
        .fallback(ui::static_handler)
        .with_state(state)
}

/// 두 입구가 함께 쓰는 API 경로
fn api_routes(state: ApiState) -> Router<ApiState> {
    Router::new()
        .route("/engine", get(engine_info))
        .route("/engine/open-folder", post(open_data_folder))
        .route("/remote", get(remote_access).put(update_remote_access))
        .route("/remote/sessions", delete(end_all_sessions))
        .route("/remote/sessions/{session}", delete(end_session))
        .route("/instances", get(list_instances).post(create_instance))
        .route("/instances/{id}", get(get_instance))
        .route("/instances/{id}/start", post(start_instance))
        .route("/instances/{id}/stop", post(stop_instance))
        .route("/instances/{id}/kill", post(kill_instance))
        .route("/instances/{id}/restart", post(restart_instance))
        .route("/instances/{id}/command", post(send_command))
        .route("/instances/{id}/console", get(console))
        .route("/instances/{id}/logs", get(read_logs))
        .route("/instances/{id}/logs/export", post(prepare_log_export))
        .route("/instances/{id}/collector", get(collector_status).put(update_collector))
        .route("/instances/{id}/events", get(read_events))
        .route("/instances/{id}/events/settings", get(event_settings).put(update_event_settings))
        .route("/instances/{id}/discord", get(discord_webhooks).post(add_discord_webhook))
        .route(
            "/instances/{id}/discord/{webhook}",
            put(update_discord_webhook).delete(remove_discord_webhook),
        )
        .route("/instances/{id}/discord/{webhook}/test", post(test_discord_webhook))
        .route("/instances/{id}/world", get(world_info))
        .route("/instances/{id}/world/chunks", post(count_chunks))
        .route("/instances/{id}/connection", get(connection))
        .route("/instances/{id}/properties", get(server_properties).put(update_properties))
        .route("/instances/{id}/properties/raw", put(update_properties_raw))
        .route("/instances/{id}/tuning", get(tuning_state).post(apply_tuning))
        .route("/instances/{id}/run", get(run_settings).put(update_run_settings))
        .route("/instances/{id}/recovery/cancel", post(cancel_recovery))
        .route("/instances/{id}/name", put(rename_instance))
        .route("/instances/{id}/delete", post(delete_instance))
        .route("/instances/{id}/open-folder", post(open_server_folder))
        .route("/instances/{id}/update", get(check_update).post(update_instance))
        .route("/instances/{id}/publisher", axum::routing::put(set_publisher))
        .route("/instances/{id}/publisher/check", get(check_publisher))
        .route("/instances/{id}/publisher/apply", post(apply_publisher))
        .route("/instances/{id}/publisher/configs", get(configs_state).post(send_configs))
        .route("/instances/{id}/publisher/configs/preview", get(preview_configs))
        .route("/distribution/inspect", post(inspect_distribution))
        .route("/instances/{id}/backups", get(list_backups).post(create_backup))
        .route("/instances/{id}/backups/open-folder", post(open_backup_folder))
        .route("/instances/{id}/backups/schedule", get(backup_schedule).put(update_backup_schedule))
        .route("/instances/{id}/world-reset", get(world_reset).put(update_world_reset))
        .route("/instances/{id}/world-reset/run", post(run_world_reset))
        .route("/instances/{id}/restart-schedule", get(restart_schedule).put(update_restart_schedule))
        .route("/instances/{id}/mail", get(mail).post(send_mail))
        .route("/instances/{id}/mail/items", get(mail_items))
        .route("/instances/{id}/mail/sent/{mail}", delete(cancel_mail))
        .route("/instances/{id}/maintenance", get(maintenance).put(update_maintenance))
        .route("/instances/{id}/maintenance/windows", post(put_maintenance))
        .route("/instances/{id}/maintenance/windows/{window}", delete(close_maintenance))
        .route("/instances/{id}/files", get(server_files))
        .route("/database", get(database_status))
        .route("/database/install", post(install_database))
        .route("/database/start", post(start_database))
        .route("/database/stop", post(stop_database))
        .route("/database/auto-start", put(database_auto_start))
        .route("/database/credentials", get(database_credentials))
        .route("/database/db/{db}", delete(drop_database))
        .route("/database/db/{db}/password", post(database_password))
        .route("/database/db/{db}/tables", get(database_tables))
        .route("/database/db/{db}/query", post(database_query))
        .route("/database/db/{db}/dump", post(database_dump))
        .route("/database/db/{db}/dumps", get(database_dumps))
        .route("/database/db/{db}/restore", post(database_restore))
        .route("/instances/{id}/database", post(create_server_database))
        .route(
            "/instances/{id}/database/links",
            get(database_links).put(set_database_link),
        )
        .route("/instances/{id}/plugin-store/search", get(search_plugins))
        .route("/instances/{id}/plugin-store/projects/{project}/versions", get(plugin_versions))
        .route("/instances/{id}/plugin-store/install", post(install_plugin))
        .route("/instances/{id}/files/content", get(server_file).put(save_server_file))
        .route("/instances/{id}/files/check", post(check_server_file))
        .route("/instances/{id}/files/new", post(create_server_file))
        .route("/instances/{id}/files/siblings", get(server_file_siblings))
        .route("/instances/{id}/files/history", get(server_file_history))
        .route("/instances/{id}/files/history/content", get(server_file_version))
        .route("/instances/{id}/backups/{name}", delete(delete_backup))
        .route("/instances/{id}/backups/{name}/restore", post(restore_backup))
        .route("/instances/{id}/players", get(players))
        .route("/instances/{id}/java/players", get(java_players))
        .route("/networks", get(networks).post(create_network))
        .route("/networks/{id}/start", post(start_network))
        .route("/networks/{id}/stop", post(stop_network))
        .route("/instances/{id}/java/whitelist", put(set_java_whitelisted))
        .route("/instances/{id}/java/whitelist/enabled", put(set_java_whitelist_enabled))
        .route("/instances/{id}/java/datapacks", get(datapacks).put(set_datapack))
        .route("/instances/{id}/java/plugins", get(java_plugins))
        .route("/instances/{id}/java/plugins/{file}", put(set_plugin_enabled))
        .route("/instances/{id}/java/plugins/{file}/remove", post(remove_plugin))
        .route("/instances/{id}/java/op", put(set_java_op))
        .route("/instances/{id}/java/runtime", get(java_runtime).put(update_java_runtime))
        .route("/instances/{id}/java/runtime/install", post(install_java_runtime))
        .route("/instances/{id}/players/allowlist", put(set_allowlisted))
        .route("/instances/{id}/players/permission", put(set_player_permission))
        .route("/instances/{id}/players/sessions", get(player_sessions))
        .route("/instances/{id}/players/action", post(apply_player_action))
        .route("/instances/{id}/players/ban", post(ban_player))
        .route("/instances/{id}/players/unban", post(unban_player))
        .route(
            "/instances/{id}/players/skin",
            get(player_skin_image)
                .put(set_player_skin)
                .delete(remove_player_skin)
                .layer(DefaultBodyLimit::max(MAX_SKIN_BYTES)),
        )
        .route("/instances/{id}/players/skin/model", put(set_player_skin_model))
        .route("/instances/{id}/players/skins/sync", post(sync_player_skins))
        .route("/skins/settings", get(skin_settings).put(update_skin_settings))
        .route("/distribution/private", get(private_files).put(update_private_files))
        .route(
            "/provision/bedrock/archive",
            post(upload_bedrock_archive).layer(DefaultBodyLimit::max(MAX_ARCHIVE_BYTES)),
        )
        .route("/network/diagnose", post(diagnose_network))
        .route("/network/settings", get(network_settings).put(update_network_settings))
        .route("/instances/{id}/external", get(external_status).put(configure_external))
        .route("/ui/preferences", get(ui_preferences).put(update_ui_preferences))
        .route("/app/update", get(app_update).put(update_app_update))
        .route("/runtimes/java", get(java_runtimes))
        .route("/runtimes/java/{major}", delete(remove_java_runtime))
        .route("/app/update/check", post(check_app_update))
        .route("/app/update/install", post(install_app_update))
        .route("/tasks/{id}", get(get_task))
        .route("/backup/encryption", get(backup_encryption).put(set_backup_password).delete(clear_backup_password))
        .route("/backup/encryption/verify", post(verify_backup_password))
        .route("/cloud/google", get(google_status).delete(disconnect_google))
        .route("/cloud/google/client", put(set_google_client))
        .route("/cloud/google/login", post(start_google_login))
        .route("/cloud/google/login/finish", post(finish_google_login))
        .route("/instances/{id}/cloud/backups", get(list_cloud_backups))
        .route("/instances/{id}/cloud/backups/{file}", delete(delete_cloud_backup))
        .route("/instances/{id}/cloud/backups/{file}/download", post(download_cloud_backup))
        .route("/instances/{id}/backups/{name}/upload", post(upload_backup))
        .route("/provision/bedrock/defaults", get(bedrock_defaults))
        .route("/provision/bedrock/latest", get(bedrock_latest))
        .route("/provision/java/defaults", get(java_defaults))
        .route("/provision/java/latest", get(java_latest))
        .route("/provision/java/versions", get(java_versions))
        .route("/provision/java/loaders", get(java_loaders))
        // 위 경로들은 인증 필요. 아래에 추가하는 경로는 인증 없이 접근 가능.
        .route_layer(middleware::from_fn_with_state(
            state,
            auth::require_token,
        ))
        .route("/health", get(health))
        // 로그 내보내기: 한 번만 쓰는 표가 권한이다 (브라우저 내려받기는 헤더를 못 붙인다)
        .route("/downloads/{ticket}", get(download))
        // WebSocket은 헤더 대신 하위 프로토콜로 토큰을 받으므로 자체 인증 (ws.rs)
        .route("/events", get(ws::events))
        .fallback(api_not_found)
}

/// 리스너에서 API·웹 UI 서빙 (종료될 때까지 대기)
pub async fn serve(listener: TcpListener, state: ApiState) -> std::io::Result<()> {
    axum::serve(listener, router(state)).await
}

/// `login`이면 로그인 화면을 보여 준다
async fn health(State(state): State<ApiState>) -> impl IntoResponse {
    Json(json!({ "status": "ok", "login": matches!(state.entrance, Entrance::Remote) }))
}

async fn remote_access(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<dse_core::RemoteAccessView>> {
    Ok(Json(state.engine.remote_access(&who)?))
}

async fn update_remote_access(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Json(body): Json<dse_core::UpdateRemoteAccess>,
) -> ApiResult<Json<dse_core::RemoteAccessView>> {
    Ok(Json(state.engine.update_remote_access(&who, body).await?))
}

async fn end_all_sessions(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<dse_core::RemoteAccessView>> {
    Ok(Json(state.engine.end_remote_sessions(&who, None)?))
}

async fn end_session(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(session): Path<String>,
) -> ApiResult<Json<dse_core::RemoteAccessView>> {
    Ok(Json(state.engine.end_remote_sessions(&who, Some(&session))?))
}

async fn engine_info(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<EngineInfo>> {
    Ok(Json(state.engine.info(&who)?))
}

async fn list_instances(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<Vec<InstanceSummary>>> {
    Ok(Json(state.engine.list_instances(&who)?))
}

async fn get_instance(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<InstanceSummary>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.get_instance(&who, &id)?))
}

async fn start_instance(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<InstanceSummary>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.start_instance(&who, &id)?))
}

async fn stop_instance(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<InstanceSummary>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.stop_instance(&who, &id)?))
}

async fn kill_instance(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<InstanceSummary>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.kill_instance(&who, &id)?))
}

async fn restart_instance(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<InstanceSummary>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.restart_instance(&who, &id)?))
}

#[derive(Deserialize)]
struct CommandBody {
    command: String,
}

async fn send_command(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<CommandBody>,
) -> ApiResult<StatusCode> {
    let id = InstanceId::parse(&id)?;
    state.engine.send_command(&who, &id, &body.command)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ConsoleQuery {
    after: Option<u64>,
    limit: Option<usize>,
}

async fn console(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Query(q): Query<ConsoleQuery>,
) -> ApiResult<Json<ConsolePage>> {
    let id = InstanceId::parse(&id)?;
    let limit = q.limit.unwrap_or(500);
    Ok(Json(state.engine.console(&who, &id, q.after, limit)?))
}

/// 외부 접속 진단 (공인 IP 조회·공유기 읽기). 외부 요청이 나가므로 POST로 명시적으로 실행한다.
async fn diagnose_network(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<NetworkDiagnosis>> {
    Ok(Json(state.engine.diagnose_network(&who).await?))
}

async fn network_settings(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<NetworkSettings>> {
    Ok(Json(state.engine.network_settings(&who)?))
}

async fn update_network_settings(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Json(body): Json<UpdateNetworkSettings>,
) -> ApiResult<Json<NetworkSettings>> {
    Ok(Json(state.engine.update_network_settings(&who, body)?))
}

async fn java_runtimes(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<Vec<dse_core::InstalledRuntime>>> {
    Ok(Json(state.engine.java_runtimes(&who)?))
}

async fn remove_java_runtime(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(major): Path<u32>,
) -> ApiResult<Json<Vec<dse_core::InstalledRuntime>>> {
    Ok(Json(state.engine.remove_java_runtime(&who, major)?))
}

async fn app_update(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<dse_core::AppUpdateView>> {
    Ok(Json(state.engine.app_update(&who)?))
}

async fn update_app_update(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Json(body): Json<dse_core::UpdateAppUpdate>,
) -> ApiResult<Json<dse_core::AppUpdateView>> {
    Ok(Json(state.engine.update_app_update(&who, body)?))
}

async fn check_app_update(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<dse_core::AppUpdateView>> {
    Ok(Json(state.engine.check_app_update(&who).await?))
}

async fn install_app_update(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<dse_core::AppUpdateView>> {
    Ok(Json(state.engine.install_app_update(&who)?))
}

async fn ui_preferences(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<UiPreferences>> {
    Ok(Json(state.engine.ui_preferences(&who)?))
}

async fn update_ui_preferences(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Json(body): Json<UpdateUiPreferences>,
) -> ApiResult<Json<UiPreferences>> {
    Ok(Json(state.engine.update_ui_preferences(&who, body)?))
}

async fn external_status(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<ExternalStatus>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.external_status(&who, &id)?))
}

/// 외부 공개 변경. 포트·접속 범위가 바뀌면 실행 중인 서버를 저장·재시작한다.
async fn configure_external(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<ConfigureExternal>,
) -> ApiResult<Json<ExternalStatus>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.configure_external(&who, &id, body).await?))
}

async fn server_properties(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<ServerProperties>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.server_properties(&who, &id)?))
}

async fn update_properties(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<UpdateProperties>,
) -> ApiResult<Json<ServerProperties>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.update_server_properties(&who, &id, body).await?))
}

async fn update_properties_raw(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<UpdatePropertiesRaw>,
) -> ApiResult<Json<ServerProperties>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.update_server_properties_raw(&who, &id, body).await?))
}

async fn tuning_state(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<TuningState>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.tuning_state(&who, &id).await?))
}

async fn apply_tuning(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<TuningAction>,
) -> ApiResult<Json<TuningResult>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.apply_tuning(&who, &id, body).await?))
}

async fn run_settings(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<RunSettings>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.run_settings(&who, &id)?))
}

async fn update_run_settings(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<RunSettings>,
) -> ApiResult<Json<RunSettings>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.update_run_settings(&who, &id, body)?))
}

async fn cancel_recovery(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let id = InstanceId::parse(&id)?;
    state.engine.cancel_recovery(&who, &id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn rename_instance(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<RenameInstance>,
) -> ApiResult<Json<RenamedInstance>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.rename_instance(&who, &id, body).await?))
}

/// 본문에 확인용 이름을 실어야 해서 DELETE 대신 POST를 쓴다.
async fn delete_instance(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<DeleteInstance>,
) -> ApiResult<Json<DeletedInstance>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.delete_instance(&who, &id, body).await?))
}

async fn open_server_folder(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let id = InstanceId::parse(&id)?;
    state.engine.open_server_folder(&who, &id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_backups(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<BackupList>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.list_backups(&who, &id).await?))
}

/// 백업 작업을 시작하고 202 + 작업 정보를 반환한다. 진행 상황은 작업 이벤트와 `/tasks/{id}`로 본다.
async fn create_backup(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<CreateBackup>,
) -> ApiResult<(StatusCode, Json<TaskInfo>)> {
    let id = InstanceId::parse(&id)?;
    Ok((StatusCode::ACCEPTED, Json(state.engine.create_backup(&who, &id, body)?)))
}

async fn delete_backup(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path((id, name)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let id = InstanceId::parse(&id)?;
    state.engine.delete_backup(&who, &id, &name).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// 복원 작업을 시작하고 202 + 작업 정보를 반환한다. 원래 서버를 지운 뒤에도 그 서버의 백업을 새 서버로 복원할 수 있다.
async fn restore_backup(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path((id, name)): Path<(String, String)>,
    Json(body): Json<RestoreBackup>,
) -> ApiResult<(StatusCode, Json<TaskInfo>)> {
    let id = InstanceId::parse(&id)?;
    Ok((StatusCode::ACCEPTED, Json(state.engine.restore_backup(&who, &id, &name, body)?)))
}

async fn open_data_folder(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<StatusCode> {
    state.engine.open_data_folder(&who)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize)]
struct InspectDistribution {
    url: String,
}

/// 배포 파일의 서버·채널·대상 목록 (M7 연결 화면)
async fn inspect_distribution(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Json(body): Json<InspectDistribution>,
) -> ApiResult<Json<Vec<dse_core::provision::manifest::DistServer>>> {
    Ok(Json(state.engine.inspect_distribution(&who, &body.url).await?))
}

/// 배포에 연결(본문 객체)하거나 끊는다(본문 null) (M7)
async fn set_publisher(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<Option<LinkRequest>>,
) -> ApiResult<StatusCode> {
    let id = InstanceId::parse(&id)?;
    state.engine.set_publisher_link(&who, &id, body).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// 연결한 배포를 받아 미리 보기 (읽기만)
async fn check_publisher(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<ManifestCheck>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.check_publisher(&who, &id).await?))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApplyPublisher {
    #[serde(default)]
    allow_hosts: Vec<String>,
}

/// 배포 적용 작업 (정지 상태, 사람만)
async fn apply_publisher(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<ApplyPublisher>,
) -> ApiResult<(StatusCode, Json<TaskInfo>)> {
    let id = InstanceId::parse(&id)?;
    Ok((StatusCode::ACCEPTED, Json(state.engine.apply_publisher(&who, &id, body.allow_hosts)?)))
}

/// 설정 파일을 보낼 비공개 저장소와 마지막으로 보낸 시각 (H-008)
async fn configs_state(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<dse_core::ConfigsState>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.configs_state(&who, &id)?))
}

/// 지금 보내면 올라갈 설정 파일 (보내지 않고 살펴보기만)
async fn preview_configs(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<dse_core::ConfigsPreview>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.preview_configs(&who, &id).await?))
}

/// 설정 파일을 비공개 저장소에 보내기 (사람만)
async fn send_configs(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<dse_core::SentConfigs>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.send_configs(&who, &id).await?))
}

/// 공식 최신 버전 확인 (네트워크, 사용자가 요청할 때만)
async fn check_update(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<UpdateCheck>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.check_update(&who, &id).await?))
}

async fn update_instance(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<UpdateInstance>,
) -> ApiResult<(StatusCode, Json<TaskInfo>)> {
    let id = InstanceId::parse(&id)?;
    Ok((StatusCode::ACCEPTED, Json(state.engine.update_instance(&who, &id, body)?)))
}

async fn google_status(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<GoogleStatus>> {
    Ok(Json(state.engine.google_status(&who)?))
}

async fn set_google_client(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Json(body): Json<dse_core::cloud::google::ClientCreds>,
) -> ApiResult<Json<GoogleStatus>> {
    Ok(Json(state.engine.set_google_client(&who, body).await?))
}

async fn start_google_login(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<GoogleLogin>> {
    Ok(Json(state.engine.start_google_login(&who).await?))
}

async fn finish_google_login(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Json(body): Json<FinishGoogleLogin>,
) -> ApiResult<Json<GoogleStatus>> {
    Ok(Json(state.engine.finish_google_login(&who, body).await?))
}

async fn disconnect_google(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<GoogleStatus>> {
    Ok(Json(state.engine.disconnect_google(&who).await?))
}

async fn list_cloud_backups(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<CloudBackup>>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.list_cloud_backups(&who, &id).await?))
}

async fn upload_backup(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path((id, name)): Path<(String, String)>,
) -> ApiResult<(StatusCode, Json<TaskInfo>)> {
    let id = InstanceId::parse(&id)?;
    Ok((StatusCode::ACCEPTED, Json(state.engine.upload_backup(&who, &id, &name)?)))
}

async fn download_cloud_backup(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path((id, file)): Path<(String, String)>,
    Json(body): Json<DownloadCloudBackup>,
) -> ApiResult<(StatusCode, Json<TaskInfo>)> {
    let id = InstanceId::parse(&id)?;
    Ok((StatusCode::ACCEPTED, Json(state.engine.download_cloud_backup(&who, &id, &file, body)?)))
}

async fn delete_cloud_backup(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path((id, file)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let id = InstanceId::parse(&id)?;
    state.engine.delete_cloud_backup(&who, &id, &file).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn backup_encryption(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<BackupEncryptionStatus>> {
    Ok(Json(state.engine.backup_encryption(&who)?))
}

async fn set_backup_password(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Json(body): Json<SetBackupPassword>,
) -> ApiResult<Json<BackupEncryptionStatus>> {
    Ok(Json(state.engine.set_backup_password(&who, body).await?))
}

async fn verify_backup_password(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Json(body): Json<SetBackupPassword>,
) -> ApiResult<Json<serde_json::Value>> {
    let ok = state.engine.verify_backup_password(&who, body).await?;
    Ok(Json(json!({ "ok": ok })))
}

async fn clear_backup_password(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<BackupEncryptionStatus>> {
    Ok(Json(state.engine.clear_backup_password(&who)?))
}

async fn backup_schedule(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<BackupScheduleView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.backup_schedule(&who, &id)?))
}

async fn update_backup_schedule(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<UpdateBackupSchedule>,
) -> ApiResult<Json<BackupScheduleView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.update_backup_schedule(&who, &id, body)?))
}

async fn world_reset(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<WorldResetView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.world_reset(&who, &id)?))
}

async fn update_world_reset(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<UpdateWorldReset>,
) -> ApiResult<Json<WorldResetView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.update_world_reset(&who, &id, body)?))
}

async fn mail(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<dse_core::MailView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.mail(&who, &id)?))
}

async fn mail_items(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<dse_core::GameItem>>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.mail_items(&who, &id)?))
}

async fn send_mail(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<dse_core::SendMail>,
) -> ApiResult<Json<dse_core::MailView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.send_mail(&who, &id, body)?))
}

async fn cancel_mail(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path((id, mail)): Path<(String, String)>,
) -> ApiResult<Json<dse_core::MailView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.cancel_mail(&who, &id, &mail)?))
}

async fn maintenance(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<dse_core::MaintenanceView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.maintenance(&who, &id)?))
}

async fn update_maintenance(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<dse_core::UpdateMaintenance>,
) -> ApiResult<Json<dse_core::MaintenanceView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.update_maintenance(&who, &id, body)?))
}

async fn put_maintenance(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<dse_core::PutMaintenance>,
) -> ApiResult<Json<dse_core::MaintenanceView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.put_maintenance(&who, &id, body)?))
}

async fn close_maintenance(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path((id, window)): Path<(String, String)>,
) -> ApiResult<Json<dse_core::MaintenanceView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.close_maintenance(&who, &id, &window)?))
}

async fn restart_schedule(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<RestartScheduleView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.restart_schedule(&who, &id)?))
}

async fn update_restart_schedule(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<UpdateRestartSchedule>,
) -> ApiResult<Json<RestartScheduleView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.update_restart_schedule(&who, &id, body)?))
}

#[derive(serde::Deserialize)]
struct DbQuery {
    #[serde(default)]
    db: Option<String>,
}

#[derive(serde::Deserialize)]
struct DumpFile {
    file: String,
}

#[derive(serde::Deserialize)]
struct Toggle {
    enabled: bool,
}

async fn database_status(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<DatabaseStatus>> {
    Ok(Json(state.engine.database_status(&who).await?))
}

async fn install_database(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<(StatusCode, Json<TaskInfo>)> {
    Ok((
        StatusCode::ACCEPTED,
        Json(state.engine.install_database(&who)?),
    ))
}

async fn start_database(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<DatabaseStatus>> {
    Ok(Json(state.engine.start_database(&who).await?))
}

async fn stop_database(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<DatabaseStatus>> {
    Ok(Json(state.engine.stop_database(&who).await?))
}

async fn database_auto_start(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Json(body): Json<Toggle>,
) -> ApiResult<StatusCode> {
    state.engine.set_database_auto_start(&who, body.enabled)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn database_credentials(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Query(q): Query<DbQuery>,
) -> ApiResult<Json<DbCredentials>> {
    Ok(Json(
        state.engine.database_credentials(&who, q.db.as_deref())?,
    ))
}

async fn database_password(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(db): Path<String>,
) -> ApiResult<StatusCode> {
    state.engine.reset_database_password(&who, &db).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn drop_database(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(db): Path<String>,
) -> ApiResult<StatusCode> {
    state.engine.drop_database(&who, &db).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn database_tables(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(db): Path<String>,
) -> ApiResult<Json<QueryResult>> {
    Ok(Json(state.engine.database_tables(&who, &db).await?))
}

async fn database_query(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(db): Path<String>,
    Json(body): Json<RunQuery>,
) -> ApiResult<Json<QueryResult>> {
    Ok(Json(
        state.engine.run_database_query(&who, &db, body).await?,
    ))
}

async fn database_dump(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(db): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let file = state.engine.dump_database(&who, &db).await?;
    Ok(Json(serde_json::json!({ "file": file })))
}

async fn database_dumps(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(db): Path<String>,
) -> ApiResult<Json<Vec<(String, u64)>>> {
    Ok(Json(state.engine.database_dumps(&who, &db)?))
}

async fn database_restore(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(db): Path<String>,
    Json(body): Json<DumpFile>,
) -> ApiResult<StatusCode> {
    state
        .engine
        .restore_database_dump(&who, &db, &body.file)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn create_server_database(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<DatabaseInfo>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.create_server_database(&who, &id).await?))
}

async fn database_links(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<DatabaseLinks>> {
    let id = InstanceId::parse(&id)?;
    // jar와 설정 파일을 모두 훑어 조금 걸린다
    let engine = state.engine.clone();
    Ok(Json(tokio::task::spawn_blocking(move || engine.database_links(&who, &id)).await.expect("scan does not panic")?))
}

async fn set_database_link(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<SetDatabaseLink>,
) -> ApiResult<Json<DatabaseLinks>> {
    let id = InstanceId::parse(&id)?;
    let engine = state.engine.clone();
    Ok(Json(tokio::task::spawn_blocking(move || engine.set_database_link(&who, &id, body)).await.expect("scan does not panic")?))
}

#[derive(serde::Deserialize)]
struct PluginQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    offset: u32,
    #[serde(default)]
    source: dse_core::PluginSource,
}

#[derive(serde::Deserialize)]
struct PluginSourceQuery {
    #[serde(default)]
    source: dse_core::PluginSource,
}

async fn search_plugins(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Query(q): Query<PluginQuery>,
) -> ApiResult<Json<PluginSearch>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.search_plugins(&who, &id, q.source, &q.q, q.offset).await?))
}

async fn plugin_versions(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path((id, project)): Path<(String, String)>,
    Query(q): Query<PluginSourceQuery>,
) -> ApiResult<Json<Vec<PluginVersion>>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.plugin_versions(&who, &id, q.source, &project).await?))
}

async fn install_plugin(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<InstallPlugin>,
) -> ApiResult<Json<InstalledPlugin>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.install_plugin(&who, &id, body).await?))
}

#[derive(serde::Deserialize)]
struct FileQuery {
    path: String,
}

async fn server_files(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<ServerFileEntry>>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.server_files(&who, &id)?))
}

async fn server_file(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Query(q): Query<FileQuery>,
) -> ApiResult<Json<ServerFile>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.server_file(&who, &id, &q.path)?))
}

#[derive(serde::Deserialize)]
struct FileVersionQuery {
    path: String,
    version: String,
}

async fn check_server_file(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<CheckServerFile>,
) -> ApiResult<Json<Option<SyntaxProblem>>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.check_server_file(&who, &id, &body)?))
}

async fn create_server_file(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<NewServerFile>,
) -> ApiResult<Json<ServerFile>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.create_server_file(&who, &id, body)?))
}

async fn server_file_siblings(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Query(q): Query<FileQuery>,
) -> ApiResult<Json<Vec<FileSibling>>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.server_file_siblings(&who, &id, &q.path)?))
}

async fn server_file_history(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Query(q): Query<FileQuery>,
) -> ApiResult<Json<Vec<FileVersion>>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.server_file_history(&who, &id, &q.path)?))
}

async fn server_file_version(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Query(q): Query<FileVersionQuery>,
) -> ApiResult<Json<FileVersionText>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.server_file_version(&who, &id, &q.path, &q.version)?))
}

async fn save_server_file(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<SaveServerFile>,
) -> ApiResult<Json<ServerFile>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.save_server_file(&who, &id, body)?))
}

async fn run_world_reset(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<RunWorldReset>,
) -> ApiResult<(StatusCode, Json<TaskInfo>)> {
    let id = InstanceId::parse(&id)?;
    Ok((StatusCode::ACCEPTED, Json(state.engine.run_world_reset(&who, &id, body)?)))
}

async fn open_backup_folder(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let id = InstanceId::parse(&id)?;
    state.engine.open_backup_folder(&who, &id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn players(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<PlayersView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.players(&who, &id)?))
}

async fn networks(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<Vec<dse_core::NetworkView>>> {
    Ok(Json(state.engine.networks(&who)?))
}

/// 네트워크 만들기를 시작하고 202 + 작업 정보를 반환한다
async fn create_network(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Json(body): Json<dse_core::CreateNetworkRequest>,
) -> ApiResult<(StatusCode, Json<TaskInfo>)> {
    Ok((StatusCode::ACCEPTED, Json(state.engine.create_network(&who, body)?)))
}

async fn start_network(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<dse_core::NetworkView>> {
    Ok(Json(state.engine.start_network(&who, &id)?))
}

async fn stop_network(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<dse_core::NetworkView>> {
    Ok(Json(state.engine.stop_network(&who, &id)?))
}

async fn java_players(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<dse_core::JavaPlayersView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.java_players(&who, &id)?))
}

async fn set_java_whitelisted(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<dse_core::SetJavaWhitelisted>,
) -> ApiResult<Json<dse_core::JavaPlayersView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.set_java_whitelisted(&who, &id, body).await?))
}

#[derive(serde::Deserialize)]
struct WhitelistEnabled {
    enabled: bool,
}

async fn datapacks(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<dse_core::DatapacksView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.datapacks(&who, &id).await?))
}

#[derive(serde::Deserialize)]
struct SetDatapack {
    pack: String,
    enabled: bool,
}

async fn set_datapack(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<SetDatapack>,
) -> ApiResult<Json<dse_core::DatapacksView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.set_datapack(&who, &id, &body.pack, body.enabled).await?))
}

async fn java_plugins(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<dse_core::PluginsView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.java_plugins(&who, &id)?))
}

async fn set_plugin_enabled(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path((id, file)): Path<(String, String)>,
    Json(body): Json<WhitelistEnabled>,
) -> ApiResult<Json<dse_core::PluginsView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.set_plugin_enabled(&who, &id, &file, body.enabled)?))
}

async fn remove_plugin(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path((id, file)): Path<(String, String)>,
) -> ApiResult<Json<dse_core::PluginsView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.remove_plugin(&who, &id, &file)?))
}

async fn set_java_whitelist_enabled(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<WhitelistEnabled>,
) -> ApiResult<Json<dse_core::JavaPlayersView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.set_java_whitelist_enabled(&who, &id, body.enabled).await?))
}

async fn java_runtime(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<dse_core::JavaRuntimeStatus>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.java_runtime(&who, &id)?))
}

async fn update_java_runtime(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<dse_core::UpdateJavaRuntime>,
) -> ApiResult<Json<dse_core::JavaRuntimeStatus>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.update_java_runtime(&who, &id, body)?))
}

async fn install_java_runtime(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<(StatusCode, Json<TaskInfo>)> {
    let id = InstanceId::parse(&id)?;
    Ok((StatusCode::ACCEPTED, Json(state.engine.install_java_runtime(&who, &id)?)))
}

async fn set_java_op(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<dse_core::SetJavaOp>,
) -> ApiResult<Json<dse_core::JavaPlayersView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.set_java_op(&who, &id, body).await?))
}

async fn set_allowlisted(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<SetAllowlisted>,
) -> ApiResult<Json<PlayersView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.set_allowlisted(&who, &id, body).await?))
}

async fn set_player_permission(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<SetPlayerPermission>,
) -> ApiResult<Json<PlayersView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.set_player_permission(&who, &id, body).await?))
}

async fn player_sessions(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Query(player): Query<PlayerRef>,
) -> ApiResult<Json<Vec<PlayerSession>>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.player_sessions(&who, &id, player)?))
}

async fn apply_player_action(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<PlayerActionRequest>,
) -> ApiResult<Json<PlayerActionResult>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.apply_player_action(&who, &id, body).await?))
}

async fn collector_status(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<CollectorStatus>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.collector_status(&who, &id)?))
}

async fn update_collector(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<UpdateCollector>,
) -> ApiResult<Json<CollectorStatus>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.update_collector(&who, &id, body).await?))
}

async fn read_events(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Query(query): Query<ReadEvents>,
) -> ApiResult<Json<EventPage>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.read_events(&who, &id, query).await?))
}

async fn discord_webhooks(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<DiscordWebhookView>>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.discord_webhooks(&who, &id)?))
}

async fn add_discord_webhook(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<AddDiscordWebhook>,
) -> ApiResult<Json<Vec<DiscordWebhookView>>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.add_discord_webhook(&who, &id, body).await?))
}

async fn update_discord_webhook(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path((id, webhook)): Path<(String, String)>,
    Json(body): Json<UpdateDiscordWebhook>,
) -> ApiResult<Json<Vec<DiscordWebhookView>>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.update_discord_webhook(&who, &id, &webhook, body).await?))
}

async fn remove_discord_webhook(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path((id, webhook)): Path<(String, String)>,
) -> ApiResult<Json<Vec<DiscordWebhookView>>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.remove_discord_webhook(&who, &id, &webhook).await?))
}

async fn test_discord_webhook(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path((id, webhook)): Path<(String, String)>,
) -> ApiResult<Json<DiscordTestResult>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.test_discord_webhook(&who, &id, &webhook).await?))
}

async fn event_settings(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<EventSettingsView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.event_settings(&who, &id)?))
}

async fn update_event_settings(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<UpdateEventSettings>,
) -> ApiResult<Json<EventSettingsView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.update_event_settings(&who, &id, body).await?))
}

async fn read_logs(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Query(query): Query<ReadLogs>,
) -> ApiResult<Json<LogPage>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.read_logs(&who, &id, query).await?))
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportLink {
    url: String,
    file_name: String,
}

async fn prepare_log_export(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<ExportLogs>,
) -> ApiResult<Json<ExportLink>> {
    let id = InstanceId::parse(&id)?;
    let ticket = state.engine.prepare_log_export(&who, &id, body)?;
    Ok(Json(ExportLink { url: format!("/api/v1/downloads/{}", ticket.ticket), file_name: ticket.file_name }))
}

async fn download(State(state): State<ApiState>, Path(ticket): Path<String>) -> ApiResult<Response> {
    let Some(download) = state.engine.take_log_export(&ticket)? else {
        return Ok((StatusCode::NOT_FOUND, Json(json!({ "error": "not_found", "message": "download link expired" })))
            .into_response());
    };
    let stream = futures_util::stream::unfold(download.chunks, |mut chunks| async move {
        chunks.recv().await.map(|chunk| (chunk, chunks))
    });
    Ok((
        [
            (header::CONTENT_TYPE, download.content_type.to_owned()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{}\"", download.file_name)),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response())
}

async fn world_info(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<WorldView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.world_info(&who, &id).await?))
}

async fn count_chunks(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<WorldView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.count_chunks(&who, &id).await?))
}

async fn ban_player(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<BanPlayer>,
) -> ApiResult<Json<PlayersView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.ban_player(&who, &id, body).await?))
}

async fn unban_player(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<UnbanPlayer>,
) -> ApiResult<Json<PlayersView>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.unban_player(&who, &id, body).await?))
}

#[derive(Deserialize)]
struct SkinTarget {
    xuid: String,
    #[serde(default)]
    model: Option<SkinModel>,
}

async fn player_skin_image(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Query(target): Query<SkinTarget>,
) -> ApiResult<Response> {
    let id = InstanceId::parse(&id)?;
    Ok(match state.engine.player_skin_image(&who, &id, &target.xuid)? {
        Some(png) => (
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CACHE_CONTROL, "private, no-cache"),
            ],
            png,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    })
}

async fn set_player_skin(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Query(target): Query<SkinTarget>,
    body: Bytes,
) -> ApiResult<Json<PlayerSkin>> {
    let id = InstanceId::parse(&id)?;
    let model = target.model.unwrap_or_default();
    Ok(Json(state.engine.set_player_skin(&who, &id, &target.xuid, model, &body).await?))
}

async fn remove_player_skin(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Query(target): Query<SkinTarget>,
) -> ApiResult<StatusCode> {
    let id = InstanceId::parse(&id)?;
    state.engine.remove_player_skin(&who, &id, &target.xuid).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct SetSkinModel {
    xuid: String,
    model: SkinModel,
}

async fn set_player_skin_model(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<SetSkinModel>,
) -> ApiResult<Json<PlayerSkin>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.set_player_skin_model(&who, &id, &body.xuid, body.model).await?))
}

async fn sync_player_skins(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let id = InstanceId::parse(&id)?;
    let started = state.engine.sync_player_skins(&who, &id)?;
    Ok(Json(json!({ "started": started })))
}

/// 비공개 배포 파일을 받는 저장소 (토큰 값은 보내지 않는다)
async fn private_files(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<dse_core::PrivateFilesView>> {
    Ok(Json(state.engine.private_files(&who)?))
}

async fn update_private_files(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Json(body): Json<dse_core::UpdatePrivateFiles>,
) -> ApiResult<Json<dse_core::PrivateFilesView>> {
    Ok(Json(state.engine.update_private_files(&who, body).await?))
}

async fn skin_settings(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<SkinSettings>> {
    Ok(Json(state.engine.skin_settings(&who)?))
}

async fn update_skin_settings(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Json(body): Json<SkinSettings>,
) -> ApiResult<Json<SkinSettings>> {
    Ok(Json(state.engine.update_skin_settings(&who, body).await?))
}

async fn connection(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<ConnectionInfo>> {
    let id = InstanceId::parse(&id)?;
    Ok(Json(state.engine.connection_info(&who, &id)?))
}

/// 직접 받은 서버 zip 최대 크기
const MAX_ARCHIVE_BYTES: usize = 512 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveQuery {
    file_name: String,
    channel: Option<Channel>,
}

/// `POST /provision/bedrock/archive?fileName=bedrock-server-<버전>.zip` (본문: zip 바이트)
/// 자동 다운로드가 안 될 때 사용자가 직접 받은 BDS zip을 올리는 대체 경로. 디스크로 바로 스트리밍한다.
async fn upload_bedrock_archive(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Query(q): Query<ArchiveQuery>,
    body: axum::body::Body,
) -> ApiResult<Json<ImportedArchive>> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;

    // 큰 파일을 받기 전에 권한부터 확인
    dse_core::authz::authorize(&who, dse_core::authz::Access::Manage)?;
    let path = state.engine.upload_temp_path();
    let io_err = |e: std::io::Error| CoreError::Io {
        path: path.clone(),
        source: e,
    };
    let write = async {
        let mut file = tokio::fs::File::create(&path).await.map_err(io_err)?;
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| CoreError::InvalidInput(format!("upload failed: {e}")))?;
            file.write_all(&chunk).await.map_err(io_err)?;
        }
        file.sync_all().await.map_err(io_err)
    }
    .await;
    if let Err(e) = write {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(e.into());
    }
    let channel = q.channel.unwrap_or(Channel::Release);
    Ok(Json(
        state
            .engine
            .import_bedrock_archive(&who, &q.file_name, &path, channel)
            .await?,
    ))
}

/// `POST /instances` 본문: `{ "kind": "bedrock", ...생성 마법사 입력값 }`
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum CreateInstanceBody {
    Bedrock(CreateBedrockRequest),
    Java(CreateJavaRequest),
}

/// 생성 작업을 시작하고 202 + 작업 정보를 반환한다. 진행 상황은 `/tasks/{id}`로 조회.
async fn create_instance(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Json(body): Json<CreateInstanceBody>,
) -> ApiResult<(StatusCode, Json<TaskInfo>)> {
    let task = match body {
        CreateInstanceBody::Bedrock(req) => state.engine.create_bedrock_instance(&who, req)?,
        CreateInstanceBody::Java(req) => state.engine.create_java_instance(&who, req)?,
    };
    Ok((StatusCode::ACCEPTED, Json(task)))
}

async fn get_task(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<TaskInfo>> {
    Ok(Json(state.engine.get_task(&who, &id)?))
}

async fn bedrock_defaults(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<BedrockDefaults>> {
    Ok(Json(state.engine.bedrock_defaults(&who)?))
}

#[derive(Deserialize)]
struct ChannelQuery {
    channel: Option<Channel>,
}

async fn bedrock_latest(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Query(q): Query<ChannelQuery>,
) -> ApiResult<Json<BedrockRelease>> {
    let channel = q.channel.unwrap_or(Channel::Release);
    Ok(Json(state.engine.bedrock_latest(&who, channel).await?))
}

async fn java_defaults(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
) -> ApiResult<Json<JavaDefaults>> {
    Ok(Json(state.engine.java_defaults(&who)?))
}

#[derive(Deserialize)]
struct SoftwareQuery {
    software: dse_core::instance::JavaSoftware,
}

/// `GET /provision/java/latest?software=paper` — 공식 최신 정식 버전 (네트워크)
async fn java_latest(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Query(q): Query<SoftwareQuery>,
) -> ApiResult<Json<dse_core::provision::java::JavaRelease>> {
    Ok(Json(state.engine.java_latest(&who, q.software).await?))
}

/// `GET /provision/java/versions?software=paper` — 고를 수 있는 정식 버전, 최신부터 (네트워크)
async fn java_versions(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Query(q): Query<SoftwareQuery>,
) -> ApiResult<Json<Vec<String>>> {
    Ok(Json(state.engine.java_versions(&who, q.software).await?))
}

#[derive(Deserialize)]
struct LoaderQuery {
    software: dse_core::instance::JavaSoftware,
    version: String,
}

/// `GET /provision/java/loaders?software=fabric&version=26.3` — 이 게임 버전의 로더 판, 최신부터 (네트워크)
async fn java_loaders(
    State(state): State<ApiState>,
    Extension(who): Extension<Principal>,
    Query(q): Query<LoaderQuery>,
) -> ApiResult<Json<Vec<dse_core::provision::mod_loader::LoaderVersion>>> {
    Ok(Json(state.engine.mod_loader_versions(&who, q.software, &q.version).await?))
}

async fn api_not_found() -> impl IntoResponse {
    (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{Body, to_bytes},
        http::Request,
        response::Response,
    };
    use dse_core::{DataRoot, DataRootMode};
    use tower::ServiceExt;

    struct TestApp {
        _tmp: tempfile::TempDir,
        router: Router,
    }

    fn app() -> TestApp {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        let engine = Engine::open(root).unwrap();
        TestApp {
            _tmp: tmp,
            router: router(ApiState::new(Arc::new(engine), "secret")),
        }
    }

    async fn call(app: &TestApp, path: &str, token: Option<&str>) -> Response {
        let mut req = Request::get(path);
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        app.router
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn json_body(res: Response) -> serde_json::Value {
        let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn health_is_public() {
        let app = app();
        assert_eq!(call(&app, "/api/v1/health", None).await.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn engine_requires_token() {
        let app = app();
        let s = |r: Response| r.status();
        assert_eq!(s(call(&app, "/api/v1/engine", None).await), StatusCode::UNAUTHORIZED);
        assert_eq!(s(call(&app, "/api/v1/engine", Some("wrong")).await), StatusCode::UNAUTHORIZED);
        let res = call(&app, "/api/v1/engine", Some("secret")).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(json_body(res).await["dataRootMode"], "custom");
    }

    #[tokio::test]
    async fn instances_list_and_errors() {
        let app = app();
        let res = call(&app, "/api/v1/instances", Some("secret")).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(json_body(res).await, serde_json::json!([]));

        let res = call(&app, "/api/v1/instances/not-an-id", Some("secret")).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert_eq!(json_body(res).await["error"], "invalid_input");

        let res = call(&app, "/api/v1/instances/01JD0000000000000000000000", Some("secret")).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert_eq!(json_body(res).await["error"], "instance_not_found");
    }

    #[tokio::test]
    async fn create_requires_eula_and_unknown_task_is_404() {
        let app = app();
        let req = Request::post("/api/v1/instances")
            .header("authorization", "Bearer secret")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"kind":"bedrock","name":"x","acceptEula":false}"#))
            .unwrap();
        let res = app.router.clone().oneshot(req).await.unwrap();
        // 베드락 미지원 플랫폼(예: macOS CI)에서는 501
        assert!(matches!(res.status(), StatusCode::BAD_REQUEST | StatusCode::NOT_IMPLEMENTED));

        let res = call(&app, "/api/v1/tasks/nope", Some("secret")).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);

        let res = call(&app, "/api/v1/provision/bedrock/defaults", Some("secret")).await;
        assert_eq!(res.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn log_export_link_works_once_without_token() {
        use dse_core::instance::{INSTANCE_FILE, InstanceManifest, ServerKind, Source, SourceType};
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        root.ensure_layout().unwrap();
        let source = Source { source_type: SourceType::Vanilla, channel: Some(Channel::Release), version: Some("1.0.0".into()), software: None, build: None };
        let manifest = InstanceManifest::new("logs", ServerKind::Bedrock, source).unwrap();
        let dir = root.instances_dir().join(manifest.id.as_str());
        std::fs::create_dir_all(&dir).unwrap();
        manifest.save(&dir.join(INSTANCE_FILE)).unwrap();
        let app = TestApp { router: router(ApiState::new(Arc::new(Engine::open(root).unwrap()), "secret")), _tmp: tmp };

        let path = format!("/api/v1/instances/{}/logs/export", manifest.id.as_str());
        let post = |token: Option<&str>| {
            let mut req = Request::post(&path).header("content-type", "application/json");
            if let Some(t) = token {
                req = req.header("authorization", format!("Bearer {t}"));
            }
            req.body(Body::from(r#"{"kind":"admin","format":"text","offsetMinutes":540}"#)).unwrap()
        };
        let res = app.router.clone().oneshot(post(None)).await.unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        let res = app.router.clone().oneshot(post(Some("secret"))).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let link = json_body(res).await;
        let url = link["url"].as_str().unwrap().to_owned();
        assert!(link["fileName"].as_str().unwrap().ends_with(".txt"));

        let res = call(&app, &url, None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let disposition = res.headers()[header::CONTENT_DISPOSITION].to_str().unwrap().to_owned();
        assert!(disposition.starts_with("attachment; filename=\"dse-admin-"));
        let body = to_bytes(res.into_body(), 1 << 20).await.unwrap();
        assert!(String::from_utf8(body.to_vec()).unwrap().starts_with("# 도트 서버 엔진 로그"));
        assert_eq!(call(&app, &url, None).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(call(&app, "/api/v1/downloads/nope", None).await.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn unknown_api_path_is_404_not_ui() {
        let app = app();
        assert_eq!(call(&app, "/api/v1/nope", None).await.status(), StatusCode::NOT_FOUND);
    }
}
