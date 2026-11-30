//! Google Drive 백업 (M3-6, D-056)
//!
//! - 연결: 데스크톱 클라이언트(ID·보안 비밀번호)를 정한 뒤 기본 브라우저에서 로그인한다. 루프백으로 돌아오지 못하면
//!   브라우저 주소를 붙여 넣어 끝낸다. 갱신 토큰은 비밀 저장소에, 접근 토큰은 메모리에만 둔다.
//! - 올리기: 로컬 백업을 백업 암호의 키로 `DSEENC1` 암호화해 전용 폴더에 재개 가능 업로드로 올린다.
//!   어떤 서버의 어떤 백업인지는 파일의 `appProperties`(`dseInstance`, `dseBackup`, `dseReason`)로 찾는다.
//! - 받기: 내려받아 암호를 풀고(이 기기의 키, 아니면 사용자가 입력한 암호) 로컬 백업 목록에 넣는다. 복원은 그다음 평소대로 한다.
//! - 연결·클라이언트 설정은 `Security`(사람만), 올리기·받기는 `Operate`, 삭제는 `Admin`이다.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Engine, backup::PARTIAL_PREFIX, logs::actor};
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    backup::{self, BackupReason},
    cloud::google::{self, ClientCreds, Drive, DriveFile, Endpoints},
    crypto::{self, BackupKey},
    provision::http_client,
    task::{Progress, TaskInfo, TaskKind, TaskStep},
    util::{BackgroundPriority, now_rfc3339},
};

const CLIENT_SECRET: &str = "google/client";
const TOKEN_SECRET: &str = "google/token";
/// Drive에 만드는 전용 폴더 이름
const FOLDER_NAME: &str = "Doteuu Server Engine 백업";
/// 브라우저 로그인을 기다리는 시간
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Google 연결 상태 (엔진 하나에 하나)
#[derive(Default)]
pub(super) struct GoogleState {
    /// 시험용 주소와 http 클라이언트 (없으면 실제 Google)
    test: Mutex<Option<(Endpoints, reqwest::Client)>>,
    access: tokio::sync::Mutex<Option<(String, Instant)>>,
    folder: Mutex<Option<String>>,
    login: Mutex<Option<PendingLogin>>,
}

impl std::fmt::Debug for GoogleState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GoogleState")
    }
}

struct PendingLogin {
    state: String,
    verifier: String,
    redirect: String,
    started: Instant,
    /// 루프백 대기 작업
    waiter: tokio::task::JoinHandle<()>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredToken {
    refresh_token: String,
    connected_at: String,
    account: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoogleStatus {
    /// 데스크톱 클라이언트 ID·보안 비밀번호가 있는지 (직접 정했거나 공식 빌드에 들어 있음)
    pub client_configured: bool,
    /// 공식 빌드에 클라이언트가 들어 있어 "Google로 연결"만 누르면 되는지
    pub built_in_client: bool,
    /// 관리자가 직접 만든 클라이언트를 쓰는지
    pub own_client: bool,
    pub connected: bool,
    pub account: Option<String>,
    pub connected_at: Option<String>,
    /// 브라우저 로그인을 기다리는 중
    pub login_pending: bool,
    /// 백업 암호를 정해 올릴 준비가 됐는지
    pub encryption_ready: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoogleLogin {
    /// 기본 브라우저로 열 로그인 주소
    pub auth_url: String,
    pub status: GoogleStatus,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishGoogleLogin {
    /// 브라우저 주소창에 남은 주소 전체 (또는 `?code=…&state=…`)
    pub redirect_url: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudBackup {
    pub file_id: String,
    /// 원래 로컬 백업 이름
    pub backup: String,
    pub bytes: Option<u64>,
    pub uploaded_at: Option<String>,
    pub reason: BackupReason,
    /// 이 기기에 같은 이름의 로컬 백업이 있는지
    pub local: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadCloudBackup {
    /// 이 기기의 백업 암호와 다른 암호로 올린 백업이면 그 암호
    #[serde(default)]
    pub password: Option<String>,
}

/// The Google desktop client of an official build (`DSE_GOOGLE_CLIENT_ID`/`_SECRET` at build
/// time, never in the repository). A desktop client's "secret" is not secret by Google's own
/// rules for installed apps; it only names the app.
fn built_in_google_client() -> Option<ClientCreds> {
    let creds = ClientCreds {
        client_id: option_env!("DSE_GOOGLE_CLIENT_ID")?.trim().to_owned(),
        client_secret: option_env!("DSE_GOOGLE_CLIENT_SECRET")?.trim().to_owned(),
    };
    creds.validate().ok().map(|()| creds)
}

impl Engine {
    pub fn google_status(&self, who: &Principal) -> CoreResult<GoogleStatus> {
        authorize(who, Access::Read)?;
        self.google_status_now()
    }

    fn google_status_now(&self) -> CoreResult<GoogleStatus> {
        let token = self.stored_google_token()?;
        let pending = self
            .google
            .login
            .lock()
            .expect("login lock")
            .as_ref()
            .is_some_and(|p| p.started.elapsed() < LOGIN_TIMEOUT);
        Ok(GoogleStatus {
            client_configured: self.google_client()?.is_some(),
            built_in_client: built_in_google_client().is_some(),
            own_client: self.own_google_client()?,
            connected: token.is_some(),
            account: token.as_ref().and_then(|t| t.account.clone()),
            connected_at: token.map(|t| t.connected_at),
            login_pending: pending,
            encryption_ready: self.backup_key()?.is_some(),
        })
    }

    /// 데스크톱 클라이언트 ID·보안 비밀번호를 정한다 (바꾸면 연결을 끊는다)
    pub async fn set_google_client(&self, who: &Principal, creds: ClientCreds) -> CoreResult<GoogleStatus> {
        self.require_security(who)?;
        let creds = ClientCreds {
            client_id: creds.client_id.trim().to_owned(),
            client_secret: creds.client_secret.trim().to_owned(),
        };
        creds.validate()?;
        if self.google_client()?.as_ref() != Some(&creds) {
            self.drop_google_connection().await;
        }
        let text = serde_json::to_string(&creds).map_err(|e| CoreError::Internal(e.to_string()))?;
        self.secrets.set(CLIENT_SECRET, &text)?;
        self.engine_admin_log(who, "cloud.google", json!({ "action": "client" }));
        self.google_status_now()
    }

    /// 브라우저 로그인을 시작한다. 돌려준 주소를 이 기기의 기본 브라우저로 연다.
    pub async fn start_google_login(self: &Arc<Self>, who: &Principal) -> CoreResult<GoogleLogin> {
        self.require_security(who)?;
        let creds = self
            .google_client()?
            .ok_or_else(|| CoreError::Conflict("set the Google client ID and secret first".into()))?;
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| CoreError::Network(format!("cannot open a local sign-in port: {e}")))?;
        let port = listener.local_addr().map_err(|e| CoreError::Network(e.to_string()))?.port();
        let redirect = format!("http://127.0.0.1:{port}");
        let state = google::random_token(24)?;
        let pkce = google::Pkce::new()?;
        let (ep, _) = self.google_http()?;
        let auth_url = google::auth_url(&ep, &creds, &redirect, &state, &pkce)?;

        let engine = Arc::clone(self);
        let by = actor(who);
        let waiter = tokio::spawn(async move {
            match tokio::time::timeout(LOGIN_TIMEOUT, google::wait_for_redirect(listener)).await {
                Ok(Ok(target)) => {
                    if let Err(e) = engine.complete_google_login(&target, &by).await.map(drop) {
                        tracing::warn!("Google sign-in failed: {e}");
                    }
                }
                Ok(Err(e)) => tracing::warn!("Google sign-in listener failed: {e}"),
                Err(_) => tracing::info!("Google sign-in timed out"),
            }
        });
        let previous = self.google.login.lock().expect("login lock").replace(PendingLogin {
            state,
            verifier: pkce.verifier,
            redirect,
            started: Instant::now(),
            waiter,
        });
        if let Some(old) = previous {
            old.waiter.abort();
        }
        Ok(GoogleLogin { auth_url, status: self.google_status_now()? })
    }

    /// 루프백으로 돌아오지 못했을 때(엔진이 다른 기기에 있음) 브라우저 주소를 붙여 넣어 끝낸다
    pub async fn finish_google_login(&self, who: &Principal, req: FinishGoogleLogin) -> CoreResult<GoogleStatus> {
        self.require_security(who)?;
        let waiter = self.complete_google_login(&req.redirect_url, &actor(who)).await?;
        // 붙여 넣어 끝냈으니 루프백 대기는 그만둔다
        waiter.abort();
        self.google_status_now()
    }

    /// 로그인을 끝낸다. 돌려준 루프백 대기 작업은 호출 측이 정리한다(루프백에서 부르면 자기 자신이다).
    async fn complete_google_login(&self, redirect_url: &str, by: &str) -> CoreResult<tokio::task::JoinHandle<()>> {
        let (code, state) = google::parse_redirect(redirect_url)?;
        let pending = {
            let mut slot = self.google.login.lock().expect("login lock");
            match slot.as_ref() {
                Some(p) if p.state == state && p.started.elapsed() < LOGIN_TIMEOUT => slot.take(),
                Some(_) => return Err(CoreError::InvalidInput("this sign-in address belongs to another attempt; start again".into())),
                None => return Err(CoreError::Conflict("no Google sign-in is in progress; start again".into())),
            }
        }
        .expect("checked above");
        let creds = self
            .google_client()?
            .ok_or_else(|| CoreError::Conflict("set the Google client ID and secret first".into()))?;
        let (ep, client) = self.google_http()?;
        let tokens = google::exchange_code(&client, &ep, &creds, &code, &pending.verifier, &pending.redirect).await?;
        let refresh_token = tokens
            .refresh_token
            .clone()
            .ok_or_else(|| CoreError::Network("Google did not return a refresh token; try again".into()))?;
        let account = Drive { client: &client, ep: &ep, token: &tokens.access_token }.account_email().await;
        let stored = StoredToken { refresh_token, connected_at: now_rfc3339(), account };
        let text = serde_json::to_string(&stored).map_err(|e| CoreError::Internal(e.to_string()))?;
        self.secrets.set(TOKEN_SECRET, &text)?;
        *self.google.access.lock().await =
            Some((tokens.access_token, Instant::now() + Duration::from_secs(tokens.expires_in.max(60))));
        *self.google.folder.lock().expect("folder lock") = None;
        self.engine_admin_log_by(by, "cloud.google", json!({ "action": "connect" }));
        Ok(pending.waiter)
    }

    /// 연결을 끊는다 (Google 쪽 권한도 거둔다). Drive에 올린 파일은 그대로 남는다.
    pub async fn disconnect_google(&self, who: &Principal) -> CoreResult<GoogleStatus> {
        self.require_security(who)?;
        self.drop_google_connection().await;
        self.engine_admin_log(who, "cloud.google", json!({ "action": "disconnect" }));
        self.google_status_now()
    }

    async fn drop_google_connection(&self) {
        if let Ok(Some(token)) = self.stored_google_token()
            && let Ok((ep, client)) = self.google_http()
        {
            google::revoke(&client, &ep, &token.refresh_token).await;
        }
        let _ = self.secrets.remove_prefix(TOKEN_SECRET);
        *self.google.access.lock().await = None;
        *self.google.folder.lock().expect("folder lock") = None;
        if let Some(p) = self.google.login.lock().expect("login lock").take() {
            p.waiter.abort();
        }
    }

    /// Drive에 있는 이 서버의 백업 (최신순)
    pub async fn list_cloud_backups(&self, who: &Principal, id: &InstanceId) -> CoreResult<Vec<CloudBackup>> {
        authorize(who, Access::Read)?;
        self.ensure_exists(id)?;
        let files = self.cloud_files(id).await?;
        let dir = self.backup_dir(id);
        let mut out: Vec<CloudBackup> = files
            .into_iter()
            .filter_map(|f| {
                let name = f.app_properties.get("dseBackup")?.clone();
                let reason = match f.app_properties.get("dseReason").map(String::as_str) {
                    Some("scheduled") => BackupReason::Scheduled,
                    Some("beforeRestore") => BackupReason::BeforeRestore,
                    Some("beforeUpdate") => BackupReason::BeforeUpdate,
                    Some("beforeReset") => BackupReason::BeforeReset,
                    _ => BackupReason::Manual,
                };
                Some(CloudBackup {
                    file_id: f.id,
                    local: backup::is_backup_name(&name) && dir.join(&name).is_file(),
                    backup: name,
                    bytes: f.size,
                    uploaded_at: f.created_time,
                    reason,
                })
            })
            .collect();
        out.sort_by(|a, b| b.uploaded_at.cmp(&a.uploaded_at));
        Ok(out)
    }

    async fn cloud_files(&self, id: &InstanceId) -> CoreResult<Vec<DriveFile>> {
        let (client, ep, token) = self.google_access().await?;
        let drive = Drive { client: &client, ep: &ep, token: &token };
        let folder = self.drive_folder(&drive).await?;
        let q = format!(
            "{} in parents and appProperties has {{ key='dseInstance' and value={} }}",
            google::quote(&folder),
            google::quote(id.as_str())
        );
        drive.list(&q).await
    }

    /// 로컬 백업 하나를 암호화해 Drive에 올린다
    pub fn upload_backup(self: &Arc<Self>, who: &Principal, id: &InstanceId, name: &str) -> CoreResult<TaskInfo> {
        authorize(who, Access::Operate)?;
        self.ensure_exists(id)?;
        if !backup::is_backup_name(name) || !self.backup_dir(id).join(name).is_file() {
            return Err(CoreError::InvalidInput("backup not found".into()));
        }
        self.cloud_ready()?;
        let task = self.tasks.start(TaskKind::CloudUpload, Some(id.clone()));
        let engine = Arc::clone(self);
        let (id, name, task_id, by) = (id.clone(), name.to_owned(), task.id.clone(), actor(who));
        tokio::spawn(async move {
            match engine.run_upload(&task_id, &id, &name).await {
                Ok(file) => {
                    engine.tasks.update(&task_id, |t| t.detail = Some(file.id.clone()));
                    engine.tasks.succeed(&task_id);
                    engine.admin_log_by(&by, &id, "cloud.upload", json!({ "backup": name, "bytes": file.size }));
                }
                Err(e) => {
                    engine.tasks.fail(&task_id, &e);
                    engine.admin_log_by(&by, &id, "cloud.uploadFail", json!({ "backup": name, "error": e.to_string() }));
                }
            }
        });
        Ok(task)
    }

    fn cloud_ready(&self) -> CoreResult<()> {
        if self.stored_google_token()?.is_none() {
            return Err(CoreError::Conflict("connect a Google account first".into()));
        }
        if self.backup_key()?.is_none() {
            return Err(CoreError::Conflict("set a backup password first; cloud backups are always encrypted".into()));
        }
        Ok(())
    }

    /// 올리기 (예약 업로드도 같은 길을 쓴다). 이미 올린 백업이면 다시 올리지 않는다.
    pub(super) async fn run_upload(&self, task_id: &str, id: &InstanceId, name: &str) -> CoreResult<DriveFile> {
        let key = self
            .backup_key()?
            .ok_or_else(|| CoreError::Conflict("set a backup password first".into()))?;
        let source = self.backup_dir(id).join(name);
        let manifest = backup::read_manifest(&source)?;
        if let Some(existing) = self
            .cloud_files(id)
            .await?
            .into_iter()
            .find(|f| f.app_properties.get("dseBackup").map(String::as_str) == Some(name))
        {
            return Ok(existing);
        }

        self.tasks.set_step(task_id, TaskStep::Encrypt);
        let total = std::fs::metadata(&source).map(|m| m.len()).ok();
        let sealed = self.backup_dir(id).join(format!("{PARTIAL_PREFIX}{name}.{}", crypto::ENCRYPTED_EXT));
        let result = async {
            {
                let (from, to) = (source.clone(), sealed.clone());
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let job = tokio::task::spawn_blocking(move || {
                    let _low = BackgroundPriority::enter();
                    crypto::encrypt_file(&from, &to, &key, &mut |n| {
                        let _ = tx.send(n);
                    })
                });
                while let Some(done) = rx.recv().await {
                    self.tasks.update(task_id, |t| t.progress = Some(Progress { done, total }));
                }
                job.await.map_err(|e| CoreError::Internal(format!("background job failed: {e}")))??;
            }

            self.tasks.set_step(task_id, TaskStep::Upload);
            let (client, ep, token) = self.google_access().await?;
            let drive = Drive { client: &client, ep: &ep, token: &token };
            let folder = self.drive_folder(&drive).await?;
            let server = manifest.instance.name.replace(['/', '\\'], "_");
            let stem = name.trim_end_matches(&format!(".{}", backup::BACKUP_EXT));
            let file_name = format!("{server} {stem}.{}.{}", backup::BACKUP_EXT, crypto::ENCRYPTED_EXT);
            let reason = serde_json::to_value(manifest.reason).ok().and_then(|v| v.as_str().map(str::to_owned));
            let props = json!({
                "dseInstance": id.as_str(),
                "dseBackup": name,
                "dseReason": reason.unwrap_or_else(|| "manual".into()),
                "dseFormat": "DSEENC1",
            });
            let tasks = &self.tasks;
            let mut progress = |done: u64, total: u64| {
                tasks.update(task_id, |t| t.progress = Some(Progress { done, total: Some(total) }));
            };
            drive.upload(&sealed, &file_name, &folder, &props, &mut progress).await
        }
        .await;
        let _ = tokio::fs::remove_file(&sealed).await;
        result
    }

    /// Drive의 백업을 받아 암호를 풀고 로컬 백업 목록에 넣는다
    pub fn download_cloud_backup(
        self: &Arc<Self>,
        who: &Principal,
        id: &InstanceId,
        file_id: &str,
        req: DownloadCloudBackup,
    ) -> CoreResult<TaskInfo> {
        authorize(who, Access::Operate)?;
        self.ensure_exists(id)?;
        if self.stored_google_token()?.is_none() {
            return Err(CoreError::Conflict("connect a Google account first".into()));
        }
        if let Some(p) = &req.password {
            crypto::validate_password(p)?;
        }
        let task = self.tasks.start(TaskKind::CloudDownload, Some(id.clone()));
        let engine = Arc::clone(self);
        let (id, file_id, task_id, by) = (id.clone(), file_id.to_owned(), task.id.clone(), actor(who));
        tokio::spawn(async move {
            match engine.run_download(&task_id, &id, &file_id, req.password).await {
                Ok(name) => {
                    engine.tasks.update(&task_id, |t| t.detail = Some(name.clone()));
                    engine.tasks.succeed(&task_id);
                    engine.admin_log_by(&by, &id, "cloud.download", json!({ "backup": name }));
                }
                Err(e) => engine.tasks.fail(&task_id, &e),
            }
        });
        Ok(task)
    }

    async fn run_download(&self, task_id: &str, id: &InstanceId, file_id: &str, password: Option<String>) -> CoreResult<String> {
        let file = self
            .cloud_files(id)
            .await?
            .into_iter()
            .find(|f| f.id == file_id)
            .ok_or_else(|| CoreError::InvalidInput("this file is not a backup of this server".into()))?;
        let name = file
            .app_properties
            .get("dseBackup")
            .filter(|n| backup::is_backup_name(n))
            .cloned()
            .ok_or_else(|| CoreError::InvalidInput("the cloud file has no valid backup name".into()))?;
        let dir = self.backup_dir(id);
        let done = dir.join(&name);
        if done.exists() {
            return Err(CoreError::Conflict("this backup is already on this computer".into()));
        }
        tokio::fs::create_dir_all(&dir).await.map_err(|e| CoreError::io(&dir, e))?;
        let sealed = dir.join(format!("{PARTIAL_PREFIX}{name}.{}", crypto::ENCRYPTED_EXT));
        let partial = dir.join(format!("{PARTIAL_PREFIX}{name}"));

        let result = async {
            self.tasks.set_step(task_id, TaskStep::Download);
            let (client, ep, token) = self.google_access().await?;
            let drive = Drive { client: &client, ep: &ep, token: &token };
            let total = file.size;
            let tasks = &self.tasks;
            drive
                .download(file_id, &sealed, &mut |done| {
                    tasks.update(task_id, |t| t.progress = Some(Progress { done, total }));
                })
                .await?;

            self.tasks.set_step(task_id, TaskStep::Decrypt);
            let stored = self.backup_key()?;
            let (from, to) = (sealed.clone(), partial.clone());
            tokio::task::spawn_blocking(move || {
                let _low = BackgroundPriority::enter();
                let key_for = |h: &crypto::Header| -> CoreResult<BackupKey> {
                    if let Some(k) = &stored
                        && k.salt == h.salt
                        && k.params == h.params
                    {
                        return Ok(k.clone());
                    }
                    match &password {
                        Some(p) => BackupKey::derive(p, &h.salt, h.params),
                        None => Err(CoreError::InvalidInput(
                            "this backup was encrypted with a different password; enter that password".into(),
                        )),
                    }
                };
                crypto::decrypt_file(&from, &to, &key_for, &mut |_| {})
            })
            .await
            .map_err(|e| CoreError::Internal(format!("background job failed: {e}")))??;

            self.tasks.set_step(task_id, TaskStep::Verify);
            let check = partial.clone();
            let manifest = tokio::task::spawn_blocking(move || backup::verify_archive(&check, &mut |_| {}))
                .await
                .map_err(|e| CoreError::Internal(format!("background job failed: {e}")))??;
            if manifest.instance.id != *id {
                return Err(CoreError::InvalidInput("the downloaded backup belongs to another server".into()));
            }
            tokio::fs::rename(&partial, &done).await.map_err(|e| CoreError::io(&done, e))?;
            Ok(name.clone())
        }
        .await;
        let _ = tokio::fs::remove_file(&sealed).await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&partial).await;
        }
        result
    }

    pub async fn delete_cloud_backup(&self, who: &Principal, id: &InstanceId, file_id: &str) -> CoreResult<()> {
        authorize(who, Access::Admin)?;
        self.ensure_exists(id)?;
        let file = self
            .cloud_files(id)
            .await?
            .into_iter()
            .find(|f| f.id == file_id)
            .ok_or_else(|| CoreError::InvalidInput("this file is not a backup of this server".into()))?;
        let (client, ep, token) = self.google_access().await?;
        Drive { client: &client, ep: &ep, token: &token }.delete(&file.id).await?;
        self.admin_log(who, id, "cloud.delete", json!({ "backup": file.app_properties.get("dseBackup") }));
        Ok(())
    }

    /// 예약 백업 뒤 자동 업로드와 Drive 쪽 보관 정리. 실패는 관리 로그(디스코드)로 알린다.
    pub(super) async fn upload_scheduled(&self, id: &InstanceId, name: &str, keep: u32, by: &str) {
        if self.cloud_ready().is_err() {
            self.admin_log_by(by, id, "cloud.uploadFail", json!({ "backup": name, "error": "Google Drive is not connected or no backup password is set" }));
            return;
        }
        // 진행률은 따로 알리지 않는다 (예약 작업)
        match self.run_upload("", id, name).await {
            Ok(file) => self.admin_log_by(by, id, "cloud.upload", json!({ "backup": name, "bytes": file.size })),
            Err(e) => {
                self.admin_log_by(by, id, "cloud.uploadFail", json!({ "backup": name, "error": e.to_string() }));
                return;
            }
        }
        let Ok(files) = self.cloud_files(id).await else { return };
        let mut scheduled: Vec<DriveFile> = files
            .into_iter()
            .filter(|f| f.app_properties.get("dseReason").map(String::as_str) == Some("scheduled"))
            .collect();
        scheduled.sort_by(|a, b| b.created_time.cmp(&a.created_time));
        let Ok((client, ep, token)) = self.google_access().await else { return };
        let drive = Drive { client: &client, ep: &ep, token: &token };
        let mut removed = Vec::new();
        for old in scheduled.iter().skip(keep.max(1) as usize) {
            if drive.delete(&old.id).await.is_ok() {
                removed.push(old.app_properties.get("dseBackup").cloned().unwrap_or_default());
            }
        }
        if !removed.is_empty() {
            self.admin_log_by(by, id, "cloud.prune", json!({ "names": removed }));
        }
    }

    /// 전용 폴더 ID (처음 한 번 찾거나 만들고 기억한다)
    async fn drive_folder(&self, drive: &Drive<'_>) -> CoreResult<String> {
        if let Some(id) = self.google.folder.lock().expect("folder lock").clone() {
            return Ok(id);
        }
        let id = drive.ensure_folder(FOLDER_NAME).await?;
        *self.google.folder.lock().expect("folder lock") = Some(id.clone());
        Ok(id)
    }

    /// 유효한 접근 토큰 (만료 1분 전이면 갱신)
    async fn google_access(&self) -> CoreResult<(reqwest::Client, Endpoints, String)> {
        let (ep, client) = self.google_http()?;
        let mut cached = self.google.access.lock().await;
        if let Some((token, until)) = cached.as_ref()
            && Instant::now() + Duration::from_secs(60) < *until
        {
            return Ok((client, ep, token.clone()));
        }
        let creds = self
            .google_client()?
            .ok_or_else(|| CoreError::Conflict("set the Google client ID and secret first".into()))?;
        let stored = self
            .stored_google_token()?
            .ok_or_else(|| CoreError::Conflict("connect a Google account first".into()))?;
        let fresh = google::refresh(&client, &ep, &creds, &stored.refresh_token).await?;
        *cached = Some((fresh.access_token.clone(), Instant::now() + Duration::from_secs(fresh.expires_in.max(60))));
        Ok((client, ep, fresh.access_token))
    }

    fn google_http(&self) -> CoreResult<(Endpoints, reqwest::Client)> {
        if let Some((ep, client)) = self.google.test.lock().expect("google test lock").clone() {
            return Ok((ep, client));
        }
        Ok((Endpoints::default(), http_client()?.clone()))
    }

    /// 시험 전용: 가짜 Google 주소(http)를 쓴다
    #[doc(hidden)]
    pub fn use_google_endpoints_for_tests(&self, ep: Endpoints) {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder().build().expect("test http client");
        *self.google.test.lock().expect("google test lock") = Some((ep, client));
    }

    /// The admin's own client if they registered one, else the one built into an official build
    fn google_client(&self) -> CoreResult<Option<ClientCreds>> {
        match self.secrets.get(CLIENT_SECRET)? {
            Some(text) => serde_json::from_str(&text)
                .map(Some)
                .map_err(|_| CoreError::Internal("the stored Google client is damaged".into())),
            None => Ok(built_in_google_client()),
        }
    }

    /// The admin registered their own client (instead of the built-in one)
    fn own_google_client(&self) -> CoreResult<bool> {
        Ok(self.secrets.get(CLIENT_SECRET)?.is_some())
    }

    fn stored_google_token(&self) -> CoreResult<Option<StoredToken>> {
        match self.secrets.get(TOKEN_SECRET)? {
            Some(text) => serde_json::from_str(&text)
                .map(Some)
                .map_err(|_| CoreError::Internal("the stored Google token is damaged".into())),
            None => Ok(None),
        }
    }

    fn require_security(&self, who: &Principal) -> CoreResult<()> {
        authorize(who, Access::Security)?;
        if who.is_human() { Ok(()) } else { Err(CoreError::PermissionDenied) }
    }
}
