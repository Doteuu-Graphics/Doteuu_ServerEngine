//! 서버별 외부 공개와 포트 묶음 설정 (M1.5 명세 §3)
//!
//! 공유기는 포트 묶음 전체를 이 PC로 포워딩한다. 그래서 **서버 포트가 묶음 안에 있으면 인터넷에 공개된 것**이고,
//! 비공개 서버는 묶음 밖의 내부 전용 범위를 쓴다. 공개 여부를 별도 값으로 저장하지 않아 실제 상태와 어긋나지 않는다.

use std::{path::Path, sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};

use super::{Engine, control::STOP_GRACE};
use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus, Principal,
    authz::{Access, authorize},
    config::DEFAULT_API_PORT,
    instance::SERVER_DIR,
    provision::{
        allowlist,
        ports::{LOCAL_ONLY_BLOCK, PortBlock},
        properties,
    },
    util::write_atomic,
};

/// 외부 공개 서버의 접속 범위
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExternalAccess {
    /// 허용 목록의 사람만
    Allowlist,
    /// 주소를 아는 Xbox 계정 사용자 누구나
    Anyone,
}

/// 포트 묶음 설정
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkSettings {
    pub port_block: PortBlock,
    pub port_capacity: u16,
    /// 사용자가 공유기에 이 묶음을 포워딩했다고 확인했는지
    pub block_forwarded: bool,
    /// 비공개 서버가 쓰는 범위 (포워딩하면 안 됨)
    pub local_block: PortBlock,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateNetworkSettings {
    pub port_block_start: u16,
    pub port_block_end: u16,
    pub block_forwarded: bool,
}

/// 서버 하나의 외부 공개 상태
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalStatus {
    pub exposed: bool,
    pub port: Option<u16>,
    pub access: ExternalAccess,
    pub players: Vec<String>,
    pub block_forwarded: bool,
    pub port_block: PortBlock,
    /// 네트워크 안의 서버 (프록시를 거쳐 접속하므로 따로 공개하지 않는다)
    pub backend: bool,
    /// 프록시에 Geyser가 있을 때 베드락 포트 (UDP)
    pub bedrock_port: Option<u16>,
}

/// 외부 공개 변경 요청
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigureExternal {
    pub enabled: bool,
    #[serde(default)]
    pub access: Option<ExternalAccess>,
    /// 허용 목록에 추가할 게이머태그
    #[serde(default)]
    pub players: Vec<String>,
}

impl Engine {
    pub fn network_settings(&self, who: &Principal) -> CoreResult<NetworkSettings> {
        authorize(who, Access::Read)?;
        let config = self.config.read().expect("config lock");
        let block = config.network.port_block();
        Ok(NetworkSettings {
            port_block: block,
            port_capacity: block.capacity(),
            block_forwarded: config.network.block_forwarded,
            local_block: LOCAL_ONLY_BLOCK,
        })
    }

    /// 포트 묶음 변경. 어떤 포트를 인터넷에 여는지 정하는 설정이라 사람만 바꿀 수 있다.
    pub fn update_network_settings(
        &self,
        who: &Principal,
        req: UpdateNetworkSettings,
    ) -> CoreResult<NetworkSettings> {
        authorize(who, Access::Security)?;
        let block = PortBlock::new(req.port_block_start, req.port_block_end).ok_or_else(|| {
            CoreError::InvalidInput("port block must be within 1024-65535 and hold 2+ ports".into())
        })?;
        if block.overlaps(LOCAL_ONLY_BLOCK) {
            return Err(CoreError::InvalidInput(format!(
                "port block must not overlap the private range {}-{}",
                LOCAL_ONLY_BLOCK.start, LOCAL_ONLY_BLOCK.end
            )));
        }
        {
            let mut config = self.config.write().expect("config lock");
            let api_port = config.api.port.unwrap_or(DEFAULT_API_PORT);
            if block.contains(api_port) {
                return Err(CoreError::InvalidInput(format!(
                    "port block must not include the admin port {api_port}"
                )));
            }
            let mut next = config.clone();
            next.network.port_block_start = block.start;
            next.network.port_block_end = block.end;
            next.network.block_forwarded = req.block_forwarded;
            next.save(&self.data_root.config_file())?;
            *config = next;
        }
        self.engine_admin_log(
            who,
            "network.settings",
            serde_json::json!({ "start": block.start, "end": block.end, "forwarded": req.block_forwarded }),
        );
        self.network_settings(who)
    }

    pub fn external_status(&self, who: &Principal, id: &InstanceId) -> CoreResult<ExternalStatus> {
        authorize(who, Access::Read)?;
        self.get_instance(who, id)?;
        if self.java_source(id).is_some() {
            return self.java_external_status(id);
        }
        let server_dir = self.instance_dir(id).join(SERVER_DIR);
        let text = read_properties(&server_dir)?;
        let port = properties::get(&text, "server-port").and_then(|v| v.parse().ok());
        let (block, block_forwarded) = {
            let config = self.config.read().expect("config lock");
            (config.network.port_block(), config.network.block_forwarded)
        };
        Ok(ExternalStatus {
            exposed: port.is_some_and(|p| block.contains(p)),
            port,
            access: access_of(&text),
            players: allowlist::read_names(&server_dir.join("allowlist.json")),
            block_forwarded,
            port_block: block,
            backend: false,
            bedrock_port: None,
        })
    }

    /// 외부 공개 켜기/끄기, 접속 범위 변경, 허용 목록 추가.
    /// 포트나 접속 범위가 바뀌면 실행 중인 서버를 저장·정지한 뒤 적용하고 다시 시작한다.
    /// 플레이어만 추가할 때는 재시작하지 않는다.
    pub async fn configure_external(
        self: &Arc<Self>,
        who: &Principal,
        id: &InstanceId,
        req: ConfigureExternal,
    ) -> CoreResult<ExternalStatus> {
        authorize(who, Access::Security)?;
        self.get_instance(who, id)?;
        // 자바는 포트만 옮기고, 누가 들어올지는 화이트리스트가 정한다
        if self.java_source(id).is_some() {
            return self.configure_java_external(who, id, req.enabled).await;
        }
        self.ensure_bedrock(id)?;
        let players = req
            .players
            .iter()
            .map(|p| allowlist::validate_player_name(p))
            .collect::<CoreResult<Vec<_>>>()?;

        let _guard = self.external_ops.lock().await;
        let server_dir = self.instance_dir(id).join(SERVER_DIR);
        let text = read_properties(&server_dir)?;
        let port: u16 = properties::get(&text, "server-port")
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| CoreError::InvalidFile {
                path: server_dir.join("server.properties"),
                message: "server-port is missing".into(),
            })?;
        let block = self.port_block();
        let exposed = block.contains(port);
        let current = access_of(&text);
        let access = match (req.access, req.enabled, exposed) {
            (Some(a), _, _) => a,
            // 처음 공개할 때 범위를 안 정했으면 안전한 쪽으로
            (None, true, false) => ExternalAccess::Allowlist,
            (None, _, _) => current,
        };

        let runtime = self.runtime(id);
        if runtime.status() == InstanceStatus::Stopping {
            return Err(CoreError::Conflict("server is stopping; try again shortly".into()));
        }
        let port_change = req.enabled != exposed;
        let was_active = runtime.is_active();

        // 포트·범위가 그대로면 실행 중에 콘솔 명령으로 추가한다 (접속자를 끊지 않음)
        if was_active && !port_change && access == current {
            for name in &players {
                runtime.send_command(&format!("allowlist add \"{name}\""))?;
            }
            // BDS가 파일에 반영할 시간을 잠깐 준다
            tokio::time::sleep(Duration::from_millis(300)).await;
            self.admin_log(who, id, "network.external", serde_json::json!({ "addedPlayers": players }));
            return self.external_status(who, id);
        }

        let new_ports = if port_change {
            let target = if req.enabled { block } else { LOCAL_ONLY_BLOCK };
            Some(self.reserve_ports(None, None, target)?)
        } else {
            None
        };
        let result = self
            .apply_external(id, &server_dir, was_active, new_ports, access, &players)
            .await;
        if let Some(ports) = new_ports {
            self.release_ports(ports);
        }
        result?;
        if was_active {
            let spec = self.launch_spec(id)?;
            runtime.start(&spec)?;
        }
        self.admin_log(
            who,
            id,
            "network.external",
            serde_json::json!({ "exposed": req.enabled, "access": access, "addedPlayers": players }),
        );
        self.external_status(who, id)
    }

    async fn apply_external(
        &self,
        id: &InstanceId,
        server_dir: &Path,
        was_active: bool,
        new_ports: Option<(u16, u16)>,
        access: ExternalAccess,
        players: &[String],
    ) -> CoreResult<()> {
        if was_active {
            let runtime = self.runtime(id);
            let spec = self.launch_spec(id)?;
            runtime.stop(&spec.stop_command, STOP_GRACE)?;
            let stopped = runtime
                .wait_for(STOP_GRACE + Duration::from_secs(15), |s| {
                    matches!(s, InstanceStatus::Stopped | InstanceStatus::Crashed)
                })
                .await;
            if !stopped {
                return Err(CoreError::Conflict("server did not stop in time".into()));
            }
        }
        let path = server_dir.join("server.properties");
        let text = tokio::fs::read_to_string(&path)
            .await
            .map_err(|e| CoreError::io(&path, e))?;
        let mut values = vec![("allow-list", (access == ExternalAccess::Allowlist).to_string())];
        if let Some((v4, v6)) = new_ports {
            values.push(("server-port", v4.to_string()));
            values.push(("server-portv6", v6.to_string()));
            values.push(("server-udp-ports", v4.to_string()));
        }
        let updated = properties::apply(&text, &values);
        write_atomic(&path, updated.as_bytes()).map_err(|e| CoreError::io(&path, e))?;
        allowlist::add_names(&server_dir.join("allowlist.json"), players)
    }
}

fn read_properties(server_dir: &Path) -> CoreResult<String> {
    let path = server_dir.join("server.properties");
    std::fs::read_to_string(&path).map_err(|e| CoreError::io(&path, e))
}

fn access_of(properties_text: &str) -> ExternalAccess {
    if properties::get(properties_text, "allow-list") == Some("true") {
        ExternalAccess::Allowlist
    } else {
        ExternalAccess::Anyone
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DataRoot, DataRootMode,
        instance::{Channel, INSTANCE_FILE, InstanceManifest, ServerKind, Source, SourceType},
    };

    /// 포트 하나를 가진 가짜 인스턴스가 있는 엔진
    fn engine_with_instance(port: u16) -> (tempfile::TempDir, Arc<Engine>, InstanceId) {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        root.ensure_layout().unwrap();
        let manifest = InstanceManifest::new(
            "test",
            ServerKind::Bedrock,
            Source {
                source_type: SourceType::Vanilla,
                channel: Some(Channel::Release),
                version: Some("1.0.0".into()),
                software: None,
                build: None,
            },
        )
        .unwrap();
        let dir = root.instances_dir().join(manifest.id.as_str());
        std::fs::create_dir_all(dir.join(SERVER_DIR)).unwrap();
        manifest.save(&dir.join(INSTANCE_FILE)).unwrap();
        std::fs::write(
            dir.join(SERVER_DIR).join("server.properties"),
            format!("server-port={port}\nserver-portv6={}\nserver-udp-ports={port}\nallow-list=false\n", port + 1),
        )
        .unwrap();
        let engine = Arc::new(Engine::open(root).unwrap());
        (tmp, engine, manifest.id)
    }

    fn set_block(engine: &Engine, start: u16, end: u16) {
        engine
            .update_network_settings(
                &Principal::LocalUi,
                UpdateNetworkSettings {
                    port_block_start: start,
                    port_block_end: end,
                    block_forwarded: true,
                },
            )
            .unwrap();
    }

    fn props(engine: &Engine, id: &InstanceId) -> String {
        std::fs::read_to_string(engine.instance_dir(id).join(SERVER_DIR).join("server.properties")).unwrap()
    }

    #[tokio::test]
    async fn publishing_moves_the_port_into_the_block_and_back() {
        let (_tmp, engine, id) = engine_with_instance(19_450);
        set_block(&engine, 47_100, 47_109);
        let who = Principal::LocalUi;
        assert!(!engine.external_status(&who, &id).unwrap().exposed);

        let on = engine
            .configure_external(
                &who,
                &id,
                ConfigureExternal {
                    enabled: true,
                    access: Some(ExternalAccess::Allowlist),
                    players: vec!["도트친구".into()],
                },
            )
            .await
            .unwrap();
        assert!(on.exposed);
        assert_eq!(on.port, Some(47_100));
        assert_eq!(on.access, ExternalAccess::Allowlist);
        assert_eq!(on.players, ["도트친구"]);
        let text = props(&engine, &id);
        assert_eq!(properties::get(&text, "server-udp-ports"), Some("47100"));
        assert_eq!(properties::get(&text, "allow-list"), Some("true"));

        let off = engine
            .configure_external(&who, &id, ConfigureExternal { enabled: false, access: None, players: vec![] })
            .await
            .unwrap();
        assert!(!off.exposed);
        assert!(LOCAL_ONLY_BLOCK.contains(off.port.unwrap()));
        // 비공개로 돌려도 허용 목록 설정은 유지
        assert_eq!(off.access, ExternalAccess::Allowlist);
        assert!(engine.reserved_ports.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn first_publish_defaults_to_allowlist() {
        let (_tmp, engine, id) = engine_with_instance(19_452);
        set_block(&engine, 47_120, 47_129);
        let on = engine
            .configure_external(
                &Principal::LocalUi,
                &id,
                ConfigureExternal { enabled: true, access: None, players: vec![] },
            )
            .await
            .unwrap();
        assert_eq!(on.access, ExternalAccess::Allowlist);
    }

    #[tokio::test]
    async fn agents_cannot_publish_servers() {
        let (_tmp, engine, id) = engine_with_instance(19_454);
        let agent = Principal::Agent { token_id: "t".into() };
        let r = engine
            .configure_external(&agent, &id, ConfigureExternal { enabled: true, access: None, players: vec![] })
            .await;
        assert!(matches!(r, Err(CoreError::PermissionDenied)));
    }

    #[tokio::test]
    async fn invalid_player_changes_nothing() {
        let (_tmp, engine, id) = engine_with_instance(19_456);
        let before = props(&engine, &id);
        let r = engine
            .configure_external(
                &Principal::LocalUi,
                &id,
                ConfigureExternal { enabled: true, access: None, players: vec!["bad\"name".into()] },
            )
            .await;
        assert!(r.is_err());
        assert_eq!(props(&engine, &id), before);
    }

    #[test]
    fn block_settings_are_validated_and_saved() {
        let (_tmp, engine, _id) = engine_with_instance(19_458);
        let who = Principal::LocalUi;
        let update = |start, end| UpdateNetworkSettings {
            port_block_start: start,
            port_block_end: end,
            block_forwarded: true,
        };
        assert!(engine.update_network_settings(&who, update(80, 90)).is_err());
        // 비공개 범위와 겹침
        assert!(engine.update_network_settings(&who, update(19_300, 19_420)).is_err());
        // 관리 포트 포함
        assert!(engine.update_network_settings(&who, update(25_500, 25_600)).is_err());

        let s = engine.update_network_settings(&who, update(19_233, 19_333)).unwrap();
        assert_eq!(s.port_capacity, 50);
        assert!(s.block_forwarded);
        let saved = crate::config::EngineConfig::load_or_create(&engine.data_root().config_file()).unwrap();
        assert_eq!(saved.network.port_block_start, 19_233);

        let agent = Principal::Agent { token_id: "t".into() };
        assert!(engine.update_network_settings(&agent, update(19_233, 19_333)).is_err());
    }
}
