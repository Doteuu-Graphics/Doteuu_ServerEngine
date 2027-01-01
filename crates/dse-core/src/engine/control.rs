//! 서버 제어 서비스: 시작/정지/강제 종료/재시작, 콘솔 명령·조회, 엔진 종료 처리

use std::{sync::Arc, time::Duration};

use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::Engine;
use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus, InstanceSummary, Principal,
    authz::{Access, authorize},
    events::EngineEvent,
    instance::{INSTANCE_FILE, JavaSoftware, SERVER_DIR, ServerKind},
    netdiag::{self, NetworkDiagnosis},
    provision::{self, bedrock::BedrockPlatform},
    runtime::{InstanceRuntime, LaunchSpec, PlayerActivity, console::ConsolePage, recovery::RestartPolicy},
};

/// 정지 명령 후 강제 종료까지 기다리는 시간 (M1 명세 §5)
pub const STOP_GRACE: Duration = Duration::from_secs(30);
/// 콘솔 조회 최대 줄 수
pub const CONSOLE_PAGE_MAX: usize = 1_000;

impl Engine {
    /// 엔진 이벤트 구독 (상태 변경, 콘솔 출력)
    pub fn subscribe(&self) -> broadcast::Receiver<EngineEvent> {
        self.events.subscribe()
    }

    pub fn start_instance(&self, who: &Principal, id: &InstanceId) -> CoreResult<InstanceSummary> {
        authorize(who, Access::Operate)?;
        let started = self.launch_spec(id).and_then(|spec| self.runtime(id).start(&spec));
        if started.is_err() {
            self.step_back();
        }
        started?;
        self.admin_log(who, id, "server.start", Value::Null);
        self.get_instance(who, id)
    }

    pub fn stop_instance(&self, who: &Principal, id: &InstanceId) -> CoreResult<InstanceSummary> {
        authorize(who, Access::Operate)?;
        let spec = self.launch_spec(id)?;
        self.runtime(id).stop(&spec.stop_command, STOP_GRACE)?;
        self.admin_log(who, id, "server.stop", Value::Null);
        self.get_instance(who, id)
    }

    /// 강제 종료 — 저장되지 않은 월드 변경이 사라질 수 있어 Admin 권한
    pub fn kill_instance(&self, who: &Principal, id: &InstanceId) -> CoreResult<InstanceSummary> {
        authorize(who, Access::Admin)?;
        self.ensure_exists(id)?;
        self.runtime(id).kill()?;
        self.admin_log(who, id, "server.kill", Value::Null);
        self.get_instance(who, id)
    }

    /// 재시작: 실행 중이면 정상 종료를 기다린 뒤 시작한다 (백그라운드 진행).
    pub fn restart_instance(
        self: &Arc<Self>,
        who: &Principal,
        id: &InstanceId,
    ) -> CoreResult<InstanceSummary> {
        authorize(who, Access::Operate)?;
        let spec = self.launch_spec(id)?;
        let runtime = self.runtime(id);
        if !runtime.is_active() {
            runtime.start(&spec)?;
            self.admin_log(who, id, "server.restart", Value::Null);
            return self.get_instance(who, id);
        }
        if runtime.status() != InstanceStatus::Stopping {
            runtime.stop(&spec.stop_command, STOP_GRACE)?;
        }
        self.admin_log(who, id, "server.restart", Value::Null);
        tokio::spawn(async move {
            let stopped = runtime
                .wait_for(STOP_GRACE + Duration::from_secs(15), |s| {
                    matches!(s, InstanceStatus::Stopped | InstanceStatus::Crashed)
                })
                .await;
            if !stopped {
                tracing::warn!("restart aborted: server did not stop");
                return;
            }
            if let Err(e) = runtime.start(&spec) {
                tracing::warn!("restart failed: {e}");
            }
        });
        self.get_instance(who, id)
    }

    /// 콘솔 명령 전송. 위험 명령 승인(M5)은 서비스 계층의 이 지점에서 처리한다.
    pub fn send_command(&self, who: &Principal, id: &InstanceId, command: &str) -> CoreResult<()> {
        authorize(who, Access::Operate)?;
        self.ensure_exists(id)?;
        // 콘솔에 직접 입력한 stop도 사용자의 정지다. 크래시로 오인해 재시작하지 않게 한다.
        if command.trim().trim_start_matches('/').eq_ignore_ascii_case("stop") {
            let spec = self.launch_spec(id)?;
            self.runtime(id).stop(&spec.stop_command, STOP_GRACE)?;
            self.admin_log(who, id, "server.stop", json!({ "from": "console" }));
            return Ok(());
        }
        let runtime = self.runtime(id);
        runtime.send_command(command)?;
        self.admin_log(who, id, "console.command", json!({ "command": command.trim() }));
        let verb = command.trim().trim_start_matches('/').split_whitespace().next().unwrap_or("");
        if verb.eq_ignore_ascii_case("reload") {
            runtime.regreet_collector();
        }
        Ok(())
    }

    /// 콘솔 조회 (`after` 이후 줄, 최대 `limit`줄)
    pub fn console(
        &self,
        who: &Principal,
        id: &InstanceId,
        after: Option<u64>,
        limit: usize,
    ) -> CoreResult<ConsolePage> {
        authorize(who, Access::Read)?;
        self.ensure_exists(id)?;
        Ok(self.runtime(id).console(after, limit.clamp(1, CONSOLE_PAGE_MAX)))
    }

    /// 엔진 종료 전에 호출: 실행 중인 모든 서버를 정상 종료시키고, 시간 안에 안 끝나면 강제 종료.
    pub async fn shutdown(&self) {
        let all: Vec<(InstanceId, Arc<InstanceRuntime>)> = self
            .runtimes
            .lock()
            .expect("runtimes lock")
            .iter()
            .map(|(id, r)| (id.clone(), Arc::clone(r)))
            .collect();
        for (_, runtime) in &all {
            runtime.block_auto_restart();
        }
        let active: Vec<_> = all.into_iter().filter(|(_, r)| r.is_active()).collect();
        if active.is_empty() {
            self.histories.flush();
            self.logs.flush();
            self.stop_database_quietly().await;
            return;
        }
        tracing::info!("stopping {} running server(s)", active.len());
        for (id, runtime) in &active {
            if let Ok(spec) = self.launch_spec(id) {
                let _ = runtime.stop(&spec.stop_command, STOP_GRACE);
            } else {
                let _ = runtime.kill();
            }
        }
        let done = |s: InstanceStatus| matches!(s, InstanceStatus::Stopped | InstanceStatus::Crashed);
        for (_, runtime) in &active {
            if !runtime.wait_for(STOP_GRACE + Duration::from_secs(5), done).await {
                let _ = runtime.kill();
                runtime.wait_for(Duration::from_secs(5), done).await;
            }
        }
        self.histories.flush();
        self.logs.flush();
        // 서버들이 DB에 쓸 것을 다 쓴 뒤에 끈다
        self.stop_database_quietly().await;
    }

    /// 외부 접속 진단. 공인 IP 조회로 외부 요청이 나가므로 사용자가 요청할 때만 실행한다.
    pub async fn diagnose_network(&self, who: &Principal) -> CoreResult<NetworkDiagnosis> {
        authorize(who, Access::Manage)?;
        let forwarded = self.config.read().expect("config lock").network.block_forwarded;
        Ok(netdiag::diagnose(self.port_block(), self.ports_in_use(), forwarded).await)
    }

    /// 인스턴스 실행 상태 (없으면 만든다)
    pub(super) fn runtime(&self, id: &InstanceId) -> Arc<InstanceRuntime> {
        let mut runtimes = self.runtimes.lock().expect("runtimes lock");
        Arc::clone(runtimes.entry(id.clone()).or_insert_with(|| {
            let instances = Arc::clone(&self.instances);
            let manifest = self.instance_dir(id).join(INSTANCE_FILE);
            let owner = id.clone();
            let history = self.histories.of(id, &self.instance_dir(id));
            let log = self.instance_log(id);
            let events_log = log.clone();
            InstanceRuntime::with_hooks(
                id.clone(),
                self.events.clone(),
                Arc::new(move |activity| match activity {
                    PlayerActivity::Joined(player) => {
                        super::players::remember_player(&instances, &owner, &manifest, player);
                        let kick = super::bans::gate(&instances, &owner, &manifest, player);
                        // 밴된 사람의 접속 시도는 접속 기록에 넣지 않는다
                        let xuid = player.xuid.as_ref().map(|x| serde_json::json!({ "xuid": x }));
                        if kick.is_none() {
                            history.joined(player);
                            events_log.activity("player.join", Some(player.name.clone()), xuid);
                        } else {
                            events_log.activity("ban.blocked", Some(player.name.clone()), xuid);
                        }
                        kick
                    }
                    PlayerActivity::Left(player) => {
                        // 밴으로 막힌 접속은 입장 기록이 없으므로 퇴장도 남기지 않는다
                        if history.left(player) {
                            let xuid = player.xuid.as_ref().map(|x| serde_json::json!({ "xuid": x }));
                            events_log.activity("player.leave", Some(player.name.clone()), xuid);
                        }
                        None
                    }
                    PlayerActivity::ServerStopped => {
                        history.server_stopped();
                        None
                    }
                }),
                log,
            )
        }))
    }

    pub(super) fn ensure_exists(&self, id: &InstanceId) -> CoreResult<()> {
        if self.instances.read().expect("instances lock").contains_key(id) {
            Ok(())
        } else {
            Err(CoreError::InstanceNotFound(id.to_string()))
        }
    }

    /// 인스턴스 종류에 맞는 실행 방법
    pub(super) fn launch_spec(&self, id: &InstanceId) -> CoreResult<LaunchSpec> {
        // 점검 중이라 엔진이 대신 답하고 있었으면 서버가 쓸 포트를 비운다
        self.step_aside(id);
        // 공유 DB에 연결한 플러그인 설정을 지금 값으로 맞춘다 (실패해도 서버는 시작한다)
        if let Err(e) = self.apply_database_links(id) {
            tracing::warn!("database settings for {id} were not applied: {e}");
        }
        let (kind, restart, software, java, source) = self
            .instances
            .read()
            .expect("instances lock")
            .get(id)
            .map(|r| {
                let run = &r.manifest.run;
                (
                    r.manifest.kind,
                    RestartPolicy::new(run.restart_on_crash, run.max_restarts),
                    r.manifest.source.software.unwrap_or(JavaSoftware::Vanilla),
                    r.manifest.java.clone(),
                    r.manifest.source.clone(),
                )
            })
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        let server_dir = self.instance_dir(id).join(SERVER_DIR);
        // Velocity: 파일의 bind 포트도 실제로 쓰는 포트로 (bind를 따르는 플러그인을 위해, 실패해도 시작한다)
        if software == JavaSoftware::Velocity
            && let Some(port) = java.as_ref().and_then(|j| j.port)
        {
            let path = server_dir.join("velocity.toml");
            if let Ok(text) = std::fs::read_to_string(&path) {
                match crate::provision::network::velocity_bind(&text, port) {
                    Ok(Some(next)) => {
                        if let Err(e) = crate::util::write_atomic(&path, next.as_bytes()) {
                            tracing::warn!("velocity.toml bind for {id} was not updated: {e}");
                        }
                    }
                    Ok(None) => {}
                    Err(e) => tracing::warn!("velocity.toml bind for {id} was not updated: {e}"),
                }
            }
        }
        match kind {
            ServerKind::Bedrock => {
                let platform = BedrockPlatform::current().ok_or_else(|| {
                    CoreError::Unsupported("Bedrock server cannot run on this platform".into())
                })?;
                let mut env = Vec::new();
                if platform == BedrockPlatform::Linux {
                    // BDS는 같은 폴더의 공유 라이브러리를 쓴다
                    env.push(("LD_LIBRARY_PATH".to_owned(), ".".to_owned()));
                }
                Ok(LaunchSpec {
                    program: server_dir.join(platform.executable()),
                    args: Vec::new(),
                    working_dir: server_dir,
                    env,
                    ready_marker: "Server started.".into(),
                    stop_command: "stop".into(),
                    ascii_only_input: true,
                    console_input: true,
                    settings_file: Some(self.instance_dir(id).join(SERVER_DIR).join("server.properties")),
                    restart,
                    collector: Some(self.collector_hook(id)),
                })
            }
            ServerKind::Java => {
                let java = java.ok_or_else(|| CoreError::InvalidFile {
                    path: self.instance_dir(id).join(INSTANCE_FILE),
                    message: "missing [java] settings".into(),
                })?;
                let home = provision::java::java_home(&self.data_root.java_runtimes_dir(), java.major);
                if !provision::java::runtime_installed(&home) {
                    return Err(CoreError::Unsupported(format!(
                        "Java {} runtime is not installed; create the server again to install it",
                        java.major
                    )));
                }
                let (version, build) = (source.version.as_deref(), source.build.as_deref());
                if software.is_mod_server() {
                    // 로더가 만든 시작 파일이 없으면 (지웠거나 설치가 덜 됐으면) 실행하지 않는다
                    let file = provision::mod_loader::launch_file(software, version.unwrap_or(""), build.unwrap_or(""));
                    if version.is_none() || build.is_none() || !server_dir.join(&file).is_file() {
                        return Err(CoreError::Unsupported(format!(
                            "the {} loader is not installed ({file} is missing); update or restore the server to install it again",
                            software.as_str()
                        )));
                    }
                }
                let settings = if software.is_proxy() { "velocity.toml" } else { "server.properties" };
                Ok(LaunchSpec {
                    program: provision::java::java_executable(&home),
                    args: provision::java::launch_args(software, &java, version, build),
                    working_dir: server_dir.clone(),
                    env: Vec::new(),
                    // 바닐라·Paper: "Done (12.3s)! For help, type "help"", Velocity: "Done (1.23s)!"
                    ready_marker: "Done (".into(),
                    stop_command: if software.is_proxy() { "end" } else { "stop" }.into(),
                    ascii_only_input: false,
                    console_input: false,
                    settings_file: Some(server_dir.join(settings)),
                    restart,
                    // 활동 수집 애드온은 베드락 전용
                    collector: None,
                })
            }
        }
    }
}
