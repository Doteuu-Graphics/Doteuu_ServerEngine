//! 자바 네트워크 템플릿 (M6-d): Velocity 프록시 하나와 Paper 서버 여러 대를 한 번에 만들고 잇는다.
//! 명세: docs/specs/M6_JAVA.md §12
//!
//! 순서: 만들기(프록시는 공개 포트, 서버는 비공개 포트) → 한 번씩 실행해 설정 파일 만들기 → 잇기
//! (`velocity.toml` 서버 목록·`modern` 전달, Paper `proxies.velocity`·`online-mode=false`·`server-ip=127.0.0.1`)
//! → (선택) Geyser·Floodgate를 프록시에 설치하고 베드락 포트(포트 쌍의 두 번째 번호)·Floodgate 인증 설정.
//! 서버는 이 PC 안(127.0.0.1)에서만 받으므로 프록시를 거치지 않는 접속은 닿지 않는다.

use std::{sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Engine, control::STOP_GRACE, create::{Difficulty, GameMode}, create_java::CreateJavaRequest};
use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus, Principal,
    authz::{Access, authorize},
    instance::{INSTANCE_FILE, JavaSoftware, NetworkMember, NetworkRole, SERVER_DIR, validate_name},
    provision::{
        download_to, http_client, java, network, properties,
    },
    task::{Progress, TaskInfo, TaskKind, TaskStep},
    util::{new_ulid, write_atomic},
};

/// 처음 실행해 설정 파일을 만들 때 기다리는 최대 시간 (Paper는 월드를 만든다)
const FIRST_RUN_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_SERVERS: usize = 8;

/// 네트워크의 서버 하나
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkServerSpec {
    /// 화면 이름 (예: 로비)
    pub name: String,
    /// Velocity 서버 이름 (영문 소문자, 예: lobby)
    pub key: String,
    #[serde(default)]
    pub memory_mb: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateNetworkRequest {
    pub name: String,
    /// 비우면 로비·생활·야생. 첫 서버가 처음 접속하는 곳이다.
    #[serde(default)]
    pub servers: Vec<NetworkServerSpec>,
    /// Paper 버전 (없으면 최신 정식)
    #[serde(default)]
    pub version: Option<String>,
    /// 프록시를 인터넷에 공개
    #[serde(default)]
    pub external: bool,
    #[serde(default)]
    pub proxy_port: Option<u16>,
    #[serde(default)]
    pub proxy_memory_mb: Option<u32>,
    /// 베드락 접속 (Geyser·Floodgate)
    #[serde(default)]
    pub geyser: bool,
    #[serde(default)]
    pub gamemode: GameMode,
    #[serde(default)]
    pub difficulty: Difficulty,
    /// Paper 서버의 Minecraft EULA에 사용자가 직접 동의했는지
    #[serde(default)]
    pub accept_eula: bool,
}

/// 네트워크 한 개 (인스턴스 기록에서 모은다)
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkView {
    pub id: String,
    pub name: String,
    pub proxy: Option<InstanceId>,
    /// (Velocity 이름, 인스턴스) — 만든 순서
    pub servers: Vec<(String, InstanceId)>,
}

fn default_servers() -> Vec<NetworkServerSpec> {
    [("로비", "lobby", 1024), ("생활", "life", 2048), ("야생", "wild", 2048)]
        .into_iter()
        .map(|(name, key, mem)| NetworkServerSpec { name: name.into(), key: key.into(), memory_mb: Some(mem) })
        .collect()
}

impl Engine {
    /// 네트워크 목록
    pub fn networks(&self, who: &Principal) -> CoreResult<Vec<NetworkView>> {
        authorize(who, Access::Read)?;
        let instances = self.instances.read().expect("instances lock");
        let mut out: Vec<NetworkView> = Vec::new();
        for record in instances.values() {
            let Some(member) = &record.manifest.network else { continue };
            let pos = match out.iter().position(|n| n.id == member.id) {
                Some(i) => i,
                None => {
                    out.push(NetworkView { id: member.id.clone(), name: member.name.clone(), proxy: None, servers: Vec::new() });
                    out.len() - 1
                }
            };
            let view = &mut out[pos];
            match member.role {
                NetworkRole::Proxy => view.proxy = Some(record.manifest.id.clone()),
                NetworkRole::Server => view
                    .servers
                    .push((member.key.clone().unwrap_or_default(), record.manifest.id.clone())),
            }
        }
        // 인스턴스 ID(ULID)는 만든 순서다
        for n in &mut out {
            n.servers.sort_by(|a, b| a.1.cmp(&b.1));
        }
        Ok(out)
    }

    fn network(&self, who: &Principal, id: &str) -> CoreResult<NetworkView> {
        self.networks(who)?
            .into_iter()
            .find(|n| n.id == id)
            .ok_or_else(|| CoreError::InvalidInput("network not found".into()))
    }

    /// 서버들을 먼저, 프록시를 마지막에 시작한다
    pub fn start_network(&self, who: &Principal, id: &str) -> CoreResult<NetworkView> {
        authorize(who, Access::Operate)?;
        let net = self.network(who, id)?;
        for (_, server) in &net.servers {
            if !self.runtime(server).is_active() {
                self.start_instance(who, server)?;
            }
        }
        if let Some(proxy) = &net.proxy
            && !self.runtime(proxy).is_active()
        {
            self.start_instance(who, proxy)?;
        }
        Ok(net)
    }

    /// 프록시를 먼저, 서버들을 나중에 정지한다
    pub fn stop_network(&self, who: &Principal, id: &str) -> CoreResult<NetworkView> {
        authorize(who, Access::Operate)?;
        let net = self.network(who, id)?;
        if let Some(proxy) = &net.proxy
            && self.runtime(proxy).status() == InstanceStatus::Running
        {
            self.stop_instance(who, proxy)?;
        }
        for (_, server) in &net.servers {
            if self.runtime(server).status() == InstanceStatus::Running {
                self.stop_instance(who, server)?;
            }
        }
        Ok(net)
    }

    /// 네트워크 만들기를 시작한다 (작업 하나)
    pub fn create_network(self: &Arc<Self>, who: &Principal, req: CreateNetworkRequest) -> CoreResult<TaskInfo> {
        authorize(who, Access::Manage)?;
        // Paper 서버의 EULA는 사람만 동의할 수 있다
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        if !req.accept_eula {
            return Err(CoreError::InvalidInput("the Minecraft EULA must be accepted by the user".into()));
        }
        let name = validate_name(&req.name)?;
        let servers = if req.servers.is_empty() { default_servers() } else { req.servers.clone() };
        if servers.len() > MAX_SERVERS {
            return Err(CoreError::InvalidInput(format!("a network can have up to {MAX_SERVERS} servers")));
        }
        for (i, s) in servers.iter().enumerate() {
            if !network::is_valid_server_key(&s.key) || s.key == "try" {
                return Err(CoreError::InvalidInput(format!("invalid server key: {}", s.key)));
            }
            if servers[..i].iter().any(|o| o.key == s.key) {
                return Err(CoreError::InvalidInput(format!("duplicate server key: {}", s.key)));
            }
            validate_name(&format!("{name} {}", s.name))?;
        }

        // 모두 검사·예약한 뒤에 시작한다. 하나라도 실패하면 예약을 푼다.
        let java_req = |software, display: String, external, port, memory_mb| CreateJavaRequest {
            name: display,
            software,
            version: if software == JavaSoftware::Paper { req.version.clone() } else { None },
            loader: None,
            with_fabric_api: false,
            memory_mb,
            port,
            external,
            gamemode: req.gamemode,
            difficulty: req.difficulty,
            max_players: 100,
            white_list: false,
            accept_eula: software != JavaSoftware::Velocity,
        };
        let mut prepared = Vec::new();
        let release = |engine: &Engine, list: &Vec<(Option<NetworkServerSpec>, crate::instance::InstanceManifest, super::create_java::JavaSettings)>| {
            for (_, _, s) in list {
                engine.release_ports(s.ports);
            }
        };
        let proxy_name = format!("{name} 프록시");
        match self.prepare_java(
            who,
            java_req(JavaSoftware::Velocity, proxy_name, req.external, req.proxy_port, req.proxy_memory_mb),
        ) {
            Ok((m, s)) => prepared.push((None, m, s)),
            Err(e) => return Err(e),
        }
        for spec in &servers {
            match self.prepare_java(
                who,
                java_req(JavaSoftware::Paper, format!("{name} {}", spec.name), false, None, spec.memory_mb),
            ) {
                Ok((m, s)) => prepared.push((Some(spec.clone()), m, s)),
                Err(e) => {
                    release(self, &prepared);
                    return Err(e);
                }
            }
        }
        let network_id = new_ulid();
        self.engine_admin_log(
            who,
            "network.create",
            json!({ "name": name, "servers": servers.iter().map(|s| &s.key).collect::<Vec<_>>(), "geyser": req.geyser, "external": req.external }),
        );
        let task = self.tasks.start(TaskKind::CreateNetwork, None);
        let (engine, task_id) = (Arc::clone(self), task.id.clone());
        let geyser = req.geyser;
        tokio::spawn(async move {
            match engine.run_network(&task_id, &network_id, &name, prepared, geyser).await {
                Ok(()) => engine.tasks.succeed(&task_id),
                Err(e) => {
                    tracing::warn!("creating network {name} failed: {e}");
                    engine.tasks.fail(&task_id, &e);
                }
            }
        });
        Ok(task)
    }

    async fn run_network(
        &self,
        task_id: &str,
        network_id: &str,
        name: &str,
        prepared: Vec<(Option<NetworkServerSpec>, crate::instance::InstanceManifest, super::create_java::JavaSettings)>,
        geyser: bool,
    ) -> CoreResult<()> {
        let detail = |text: String| self.tasks.update(task_id, |t| t.detail = Some(text));
        // 1. 만들기 (실패하면 아직 만들지 않은 것의 예약을 푼다)
        let mut built: Vec<(Option<NetworkServerSpec>, InstanceId, (u16, u16))> = Vec::new();
        let mut rest = prepared.into_iter();
        while let Some((spec, manifest, settings)) = rest.next() {
            let label = spec.as_ref().map_or_else(|| "프록시".to_owned(), |s| s.name.clone());
            detail(format!("{label} 만드는 중"));
            let ports = settings.ports;
            match self.build_java(task_id, manifest, settings).await {
                Ok(m) => built.push((spec, m.id, ports)),
                Err(e) => {
                    for (_, _, s) in rest {
                        self.release_ports(s.ports);
                    }
                    return Err(e);
                }
            }
        }
        let (_, proxy_id, proxy_ports) = built[0].clone();
        let servers: Vec<(NetworkServerSpec, InstanceId, u16)> = built[1..]
            .iter()
            .map(|(spec, id, ports)| (spec.clone().expect("servers have specs"), id.clone(), ports.0))
            .collect();

        // 2. 한 번씩 실행해 설정 파일을 만든다
        self.tasks.set_step(task_id, TaskStep::Configure);
        for (spec, id, _) in &servers {
            detail(format!("{} 처음 실행 (설정 파일·월드 만들기)", spec.name));
            self.first_run(id).await?;
        }
        detail("프록시 처음 실행 (설정 파일 만들기)".into());
        self.first_run(&proxy_id).await?;

        // 3. 잇기
        detail("프록시와 서버 잇는 중".into());
        let proxy_dir = self.instance_dir(&proxy_id).join(SERVER_DIR);
        let secret_path = proxy_dir.join("forwarding.secret");
        let secret = std::fs::read_to_string(&secret_path).map_err(|e| CoreError::io(&secret_path, e))?;
        let secret = secret.trim();
        let toml_path = proxy_dir.join("velocity.toml");
        let text = std::fs::read_to_string(&toml_path).map_err(|e| CoreError::io(&toml_path, e))?;
        let list: Vec<(String, u16)> = servers.iter().map(|(s, _, port)| (s.key.clone(), *port)).collect();
        let linked = network::velocity_link(&text, &list, &servers[0].0.key)?;
        write_atomic(&toml_path, linked.as_bytes()).map_err(|e| CoreError::io(&toml_path, e))?;
        for (_, id, _) in &servers {
            let dir = self.instance_dir(id).join(SERVER_DIR);
            let yml = dir.join("config").join("paper-global.yml");
            let text = std::fs::read_to_string(&yml).map_err(|e| CoreError::io(&yml, e))?;
            let updated = network::paper_velocity(&text, secret)?;
            write_atomic(&yml, updated.as_bytes()).map_err(|e| CoreError::io(&yml, e))?;
            // 정품 확인은 프록시가 한다. 서버는 이 PC 안에서만 받아 프록시를 거치지 않는 접속을 막는다.
            let props = dir.join("server.properties");
            let text = std::fs::read_to_string(&props).map_err(|e| CoreError::io(&props, e))?;
            let updated = properties::apply(
                &text,
                &[("online-mode", "false".to_owned()), ("server-ip", "127.0.0.1".to_owned())],
            );
            write_atomic(&props, updated.as_bytes()).map_err(|e| CoreError::io(&props, e))?;
        }

        // 4. Geyser·Floodgate
        if geyser {
            self.tasks.set_step(task_id, TaskStep::Install);
            let client = http_client()?;
            let plugins = proxy_dir.join("plugins");
            tokio::fs::create_dir_all(&plugins).await.map_err(|e| CoreError::io(&plugins, e))?;
            for project in ["geyser", "floodgate"] {
                let release = network::resolve_geyser(client, project).await?;
                detail(format!("{} {} #{} 받는 중", release.file_name, release.version, release.build));
                let target = plugins.join(&release.file_name);
                download_to(client, &release.url, &target, task_id, |done, total| {
                    self.tasks.update(task_id, |t| t.progress = Some(Progress { done, total }));
                })
                .await?;
                let (p, h) = (target.clone(), java::FileHash::Sha256(release.sha256.clone()));
                let ok = tokio::task::spawn_blocking(move || java::file_matches(&p, &h, None))
                    .await
                    .map_err(|e| CoreError::Internal(format!("background job failed: {e}")))??;
                if !ok {
                    let _ = tokio::fs::remove_file(&target).await;
                    return Err(CoreError::Network(format!("{} does not match the official checksum", release.file_name)));
                }
            }
            self.tasks.set_step(task_id, TaskStep::Configure);
            detail("Geyser 설정 파일 만들기".into());
            self.first_run(&proxy_id).await?;
            let cfg = plugins.join("Geyser-Velocity").join("config.yml");
            let text = std::fs::read_to_string(&cfg).map_err(|e| CoreError::io(&cfg, e))?;
            // 같은 번호의 TCP는 Velocity가 쓴다 — 베드락은 포트 쌍의 두 번째 번호 (명세 §5.1, §12)
            let updated = network::geyser_configure(&text, proxy_ports.1)?;
            write_atomic(&cfg, updated.as_bytes()).map_err(|e| CoreError::io(&cfg, e))?;
        }

        // 5. 네트워크 기록
        self.tasks.set_step(task_id, TaskStep::Register);
        let mut members = vec![(proxy_id.clone(), NetworkRole::Proxy, None)];
        members.extend(servers.iter().map(|(s, id, _)| (id.clone(), NetworkRole::Server, Some(s.key.clone()))));
        for (id, role, key) in members {
            let mut instances = self.instances.write().expect("instances lock");
            let Some(record) = instances.get_mut(&id) else { continue };
            let mut manifest = record.manifest.clone();
            manifest.network = Some(NetworkMember { id: network_id.to_owned(), name: name.to_owned(), role, key });
            manifest.save(&self.instance_dir(&id).join(INSTANCE_FILE))?;
            record.manifest = manifest;
        }
        detail(format!("{name} 네트워크를 만들었어요"));
        Ok(())
    }

    /// 한 번 실행해 서버가 설정 파일을 만들게 하고 정지한다
    async fn first_run(&self, id: &InstanceId) -> CoreResult<()> {
        let spec = self.launch_spec(id)?;
        let runtime = self.runtime(id);
        runtime.start(&spec)?;
        let ready = runtime
            .wait_for(FIRST_RUN_TIMEOUT, |s| matches!(s, InstanceStatus::Running | InstanceStatus::Crashed | InstanceStatus::Stopped))
            .await;
        if !ready || runtime.status() != InstanceStatus::Running {
            let _ = runtime.kill();
            return Err(CoreError::Internal("the server did not start; see its console".into()));
        }
        runtime.stop(&spec.stop_command, STOP_GRACE)?;
        let stopped = runtime
            .wait_for(STOP_GRACE + Duration::from_secs(15), |s| matches!(s, InstanceStatus::Stopped | InstanceStatus::Crashed))
            .await;
        if !stopped {
            let _ = runtime.kill();
            runtime.wait_for(Duration::from_secs(10), |s| s != InstanceStatus::Stopping).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DataRoot, DataRootMode};

    fn engine() -> (tempfile::TempDir, Arc<Engine>) {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        (tmp, Arc::new(Engine::open(root).unwrap()))
    }

    fn request() -> CreateNetworkRequest {
        CreateNetworkRequest {
            name: "도트".into(),
            servers: Vec::new(),
            version: None,
            external: false,
            proxy_port: None,
            proxy_memory_mb: None,
            geyser: false,
            gamemode: GameMode::Survival,
            difficulty: Difficulty::Normal,
            accept_eula: true,
        }
    }

    #[tokio::test]
    async fn validates_before_reserving() {
        let (_tmp, engine) = engine();
        let who = Principal::LocalUi;
        let mut r = request();
        r.accept_eula = false;
        assert!(engine.create_network(&who, r).is_err());
        let agent = Principal::Agent { token_id: "t".into() };
        assert!(matches!(engine.create_network(&agent, request()), Err(CoreError::PermissionDenied)));
        let mut r = request();
        r.servers = vec![
            NetworkServerSpec { name: "a".into(), key: "lobby".into(), memory_mb: None },
            NetworkServerSpec { name: "b".into(), key: "lobby".into(), memory_mb: None },
        ];
        assert!(engine.create_network(&who, r).is_err());
        let mut r = request();
        r.servers = vec![NetworkServerSpec { name: "a".into(), key: "Lobby Server".into(), memory_mb: None }];
        assert!(engine.create_network(&who, r).is_err());
        let mut r = request();
        r.servers = vec![NetworkServerSpec { name: "a".into(), key: "a".into(), memory_mb: Some(10) }];
        assert!(engine.create_network(&who, r).is_err());
        // 실패한 검증은 포트를 예약한 채로 남기지 않는다
        assert!(engine.reserved_ports.lock().unwrap().is_empty());
    }

    #[test]
    fn default_network_has_three_servers() {
        let d = default_servers();
        assert_eq!(d.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(), ["lobby", "life", "wild"]);
    }
}
