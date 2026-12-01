//! 도트 서버 엔진 자체 업데이트 (GitHub 릴리스)
//!
//! - 어느 저장소를 볼지는 빌드 때 정한다: `DSE_UPDATE_REPO`(`owner/name`), 없으면 Cargo.toml의 `repository`.
//!   포크가 자기 저장소에서 빌드하면 자기 릴리스를 본다. 비공개 저장소는 읽기 토큰이 필요하다:
//!   빌드 때 `DSE_UPDATE_TOKEN`으로 넣거나, 관리자가 화면에서 넣는다(비밀 저장소, 화면에는 다시 보이지 않음).
//! - 확인은 엔진이 켜지고 1분 뒤, 그 뒤로 12시간마다 한 번(설정에서 끌 수 있음). 그 밖에는 아무 일도 하지 않는다.
//! - 설치는 사람만, 데스크톱 앱에서만: 받은 파일을 해시로 확인 → 도우미(PowerShell)를 띄우고 앱을 끝낸다.
//!   앱이 끝날 때 실행 중인 서버는 평소처럼 저장·정상 종료되고, 도우미가 설치 파일을 조용히 실행하거나
//!   포터블 파일을 바꿔 넣은 뒤 앱을 다시 띄운다 (`dot_update::start_install`).

use std::{sync::Arc, time::Duration};

use dot_update::{Package, Release, Source, Version};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::Engine;
use crate::{
    CoreError, CoreResult, ENGINE_VERSION, Principal,
    authz::{Access, authorize},
    events::EngineEvent,
    provision::{download_request_to, http_client},
    task::{TaskKind, TaskStep},
    util::now_rfc3339,
};

const TOKEN_KEY: &str = "update.githubToken";
const FIRST_CHECK: Duration = Duration::from_secs(60);
const CHECK_EVERY: Duration = Duration::from_secs(12 * 60 * 60);

/// 앱을 끝내는 함수 (데스크톱 셸만 등록). 등록되지 않았으면(헤드리스) 설치하지 않고 릴리스 페이지를 안내한다.
pub type AppExit = Box<dyn Fn() + Send + Sync>;

pub(super) struct AppExitHook(AppExit);

impl std::fmt::Debug for AppExitHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AppExitHook")
    }
}

#[derive(Debug, Default)]
pub(super) struct UpdateState {
    latest: Option<Release>,
    checked_at: Option<String>,
    error: Option<String>,
    task: Option<String>,
}

/// 업데이트 창이 보여 줄 것
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateView {
    pub current: String,
    /// 보는 저장소 (`owner/name`). 빌드에서 정하지 못했으면 없음
    pub repo: Option<String>,
    pub page_url: Option<String>,
    /// 이 실행 파일을 무엇으로 바꾸는지 (`installer`·`portable`·`manual`)
    pub package: Package,
    /// 여기서 받아 설치할 수 있다 (데스크톱 앱 + Windows)
    pub can_install: bool,
    pub auto_check: bool,
    pub prerelease: bool,
    /// 화면에서 넣은 토큰이 있다 (값은 보내지 않는다)
    pub token_set: bool,
    /// 빌드 때 넣은 토큰이 있다
    pub build_token: bool,
    pub checked_at: Option<String>,
    pub latest: Option<Release>,
    pub error: Option<String>,
    /// 받는 중인 작업
    pub task_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAppUpdate {
    pub auto_check: Option<bool>,
    pub prerelease: Option<bool>,
    /// 비공개 저장소 토큰. 빈 문자열이면 지운다
    pub token: Option<String>,
}

fn build_repo() -> Option<String> {
    dot_update::repo_for_build(option_env!("DSE_UPDATE_REPO"), env!("CARGO_PKG_REPOSITORY"))
}

fn build_token() -> Option<String> {
    option_env!("DSE_UPDATE_TOKEN").map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned)
}

fn user_agent() -> String {
    format!("DoteuuServerEngine/{ENGINE_VERSION}")
}

fn current() -> Version {
    Version::parse(ENGINE_VERSION).unwrap_or(Version { major: 0, minor: 0, patch: 0, pre: Vec::new() })
}

impl Engine {
    pub fn set_app_exit(&self, exit: AppExit) {
        let _ = self.app_exit.set(AppExitHook(exit));
    }

    fn update_package(&self) -> Package {
        if self.app_exit.get().is_none() {
            return Package::Manual;
        }
        std::env::current_exe().map(|exe| dot_update::package_for(&exe)).unwrap_or(Package::Manual)
    }

    fn update_source(&self) -> Option<Source> {
        let repo = build_repo()?;
        let token = self.secrets.get(TOKEN_KEY).ok().flatten().or_else(build_token);
        Source::new(&repo, token)
    }

    pub fn app_update(&self, who: &Principal) -> CoreResult<AppUpdateView> {
        authorize(who, Access::Read)?;
        let config = self.config.read().expect("config lock").update;
        let state = self.update.lock().expect("update lock");
        let package = self.update_package();
        let repo = build_repo();
        Ok(AppUpdateView {
            current: ENGINE_VERSION.to_owned(),
            page_url: repo.as_ref().map(|r| format!("https://github.com/{r}/releases")),
            repo,
            can_install: package != Package::Manual,
            package,
            auto_check: config.auto_check,
            prerelease: config.prerelease,
            token_set: self.secrets.get(TOKEN_KEY).ok().flatten().is_some(),
            build_token: build_token().is_some(),
            checked_at: state.checked_at.clone(),
            latest: state.latest.clone(),
            error: state.error.clone(),
            task_id: state.task.clone(),
        })
    }

    pub fn update_app_update(&self, who: &Principal, req: UpdateAppUpdate) -> CoreResult<AppUpdateView> {
        authorize(who, Access::Admin)?;
        if let Some(token) = &req.token {
            // 토큰은 사람만 (에이전트가 업데이트 출처를 바꾸지 못하게)
            if !who.is_human() {
                return Err(CoreError::PermissionDenied);
            }
            let token = token.trim();
            if token.is_empty() {
                self.secrets.remove(TOKEN_KEY)?;
            } else if token.len() > 400 || !token.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(CoreError::InvalidInput("that does not look like a GitHub token".into()));
            } else {
                self.secrets.set(TOKEN_KEY, token)?;
            }
        }
        {
            let mut config = self.config.write().expect("config lock");
            let mut next = config.clone();
            if let Some(v) = req.auto_check {
                next.update.auto_check = v;
            }
            if let Some(v) = req.prerelease {
                next.update.prerelease = v;
            }
            if next != *config {
                next.save(&self.data_root.config_file())?;
                *config = next;
            }
        }
        self.app_update(who)
    }

    /// 지금 확인한다
    pub async fn check_app_update(&self, who: &Principal) -> CoreResult<AppUpdateView> {
        authorize(who, Access::Read)?;
        self.fetch_app_update().await;
        self.app_update(who)
    }

    async fn fetch_app_update(&self) {
        let result = self.find_newest().await;
        let found = {
            let mut state = self.update.lock().expect("update lock");
            state.checked_at = Some(now_rfc3339());
            match result {
                Ok(latest) => {
                    state.latest = latest;
                    state.error = None;
                }
                Err(e) => state.error = Some(e),
            }
            state.latest.as_ref().map(|r| r.version.clone())
        };
        let _ = self.events.send(EngineEvent::AppUpdate { latest: found });
    }

    async fn find_newest(&self) -> Result<Option<Release>, String> {
        let source = self.update_source().ok_or("이 빌드에는 업데이트를 확인할 저장소가 정해져 있지 않아요.")?;
        let client = http_client().map_err(|e| e.to_string())?;
        let mut req = client.get(source.releases_url());
        for (k, v) in source.headers(&user_agent()) {
            req = req.header(k, v);
        }
        let resp = req.send().await.map_err(|_| "GitHub에 연결하지 못했어요. 인터넷 연결을 확인해 주세요.".to_owned())?;
        let status = resp.status().as_u16();
        if !resp.status().is_success() {
            return Err(dot_update::problem_text(dot_update::problem_for(status), source.token.is_some()).to_owned());
        }
        let body = resp.text().await.map_err(|_| "GitHub 응답을 읽지 못했어요.".to_owned())?;
        let releases = dot_update::parse_releases(&body).map_err(|_| "GitHub 응답을 읽지 못했어요.".to_owned())?;
        let prerelease = self.config.read().expect("config lock").update.prerelease;
        Ok(dot_update::newest(&releases, &current(), prerelease).cloned())
    }

    /// 엔진이 켜져 있는 동안: 1분 뒤 한 번, 그 뒤 12시간마다 (자동 확인을 끄면 건너뜀)
    pub async fn run_update_checker(self: Arc<Self>) {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            if self.config.read().expect("config lock").update.auto_check && build_repo().is_some() {
                self.fetch_app_update().await;
            }
            tokio::time::sleep(CHECK_EVERY).await;
        }
    }

    /// 새 판을 받아 확인한 뒤 도우미에 넘기고 앱을 끝낸다. 사람만, 데스크톱 앱에서만.
    pub fn install_app_update(self: &Arc<Self>, who: &Principal) -> CoreResult<AppUpdateView> {
        authorize(who, Access::Admin)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        let package = self.update_package();
        if package == Package::Manual {
            return Err(CoreError::Unsupported("this copy updates by downloading from the release page".into()));
        }
        let (release, source) = {
            let state = self.update.lock().expect("update lock");
            if state.task.is_some() {
                return Err(CoreError::Conflict("the update is already downloading".into()));
            }
            let release = state.latest.clone().ok_or_else(|| CoreError::Conflict("check for an update first".into()))?;
            let source = self.update_source().ok_or_else(|| CoreError::Conflict("no update repository in this build".into()))?;
            (release, source)
        };
        let asset = dot_update::pick(&release, package)
            .cloned()
            .ok_or_else(|| CoreError::Conflict(format!("release {} has no file for this kind of install", release.tag)))?;
        let task = self.tasks.start(TaskKind::AppUpdate, None);
        self.update.lock().expect("update lock").task = Some(task.id.clone());
        let engine = Arc::clone(self);
        let task_id = task.id.clone();
        tokio::spawn(async move {
            let result = engine.download_update(&task_id, &source, &release, &asset, package).await;
            engine.update.lock().expect("update lock").task = None;
            match result {
                Ok(()) => {
                    engine.tasks.update(&task_id, |t| t.detail = Some(release.version.clone()));
                    engine.tasks.succeed(&task_id);
                    tracing::info!("update {} handed to the installer; quitting", release.version);
                    // 작업 완료 알림이 화면에 닿을 시간
                    tokio::time::sleep(Duration::from_millis(800)).await;
                    if let Some(exit) = engine.app_exit.get() {
                        (exit.0)();
                    }
                }
                Err(e) => {
                    tracing::warn!("update failed: {e}");
                    engine.tasks.fail(&task_id, &e);
                }
            }
        });
        let mut view = self.app_update(who)?;
        view.task_id = Some(task.id);
        Ok(view)
    }

    async fn download_update(
        &self,
        task_id: &str,
        source: &Source,
        release: &Release,
        asset: &dot_update::Asset,
        package: Package,
    ) -> CoreResult<()> {
        let client = http_client()?;
        let ua = user_agent();
        let net = |e: reqwest::Error| CoreError::Network(format!("download failed: {e}"));
        // 확인할 해시: GitHub가 기록한 값, 없으면 SHA256SUMS 파일
        self.tasks.set_step(task_id, TaskStep::Resolve);
        let sums = match (asset.digest.is_some(), dot_update::sums_asset(release)) {
            (false, Some(sums)) => {
                let (url, headers) = source.download(sums, &ua);
                let mut req = client.get(url);
                for (k, v) in headers {
                    req = req.header(k, v);
                }
                Some(req.send().await.and_then(reqwest::Response::error_for_status).map_err(net)?.text().await.map_err(net)?)
            }
            _ => None,
        };
        let expected = dot_update::expected_sha256(asset, sums.as_deref())
            .ok_or_else(|| CoreError::InvalidInput("the release has no checksum for this file; it is not installed".into()))?;

        self.tasks.set_step(task_id, TaskStep::Download);
        let dir = dot_update::download_dir("server-engine");
        std::fs::create_dir_all(&dir).map_err(|e| CoreError::io(&dir, e))?;
        let file = dir.join(dot_update::file_name(asset));
        let (url, headers) = source.download(asset, &ua);
        let mut req = client.get(url);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        download_request_to(req, &file, "update", |done, total| {
            self.tasks.update(task_id, |t| {
                t.progress = Some(crate::task::Progress { done, total: total.or(Some(asset.size)) })
            });
        })
        .await?;

        self.tasks.set_step(task_id, TaskStep::Verify);
        let actual = {
            let path = file.clone();
            tokio::task::spawn_blocking(move || dot_update::sha256_file(&path))
                .await
                .map_err(|e| CoreError::Internal(e.to_string()))?
                .map_err(|e| CoreError::io(&file, e))?
        };
        if actual != expected {
            let _ = std::fs::remove_file(&file);
            return Err(CoreError::InvalidInput("the downloaded file does not match its checksum".into()));
        }

        self.tasks.set_step(task_id, TaskStep::Install);
        let exe = std::env::current_exe().map_err(|e| CoreError::Internal(e.to_string()))?;
        let log = dir.join("update.log");
        dot_update::start_install(package, &file, &exe, &log).map_err(|e| CoreError::Internal(format!("cannot start the installer: {e}")))?;
        tracing::info!("update {}", json!({ "from": ENGINE_VERSION, "to": release.version, "package": package }));
        Ok(())
    }
}
