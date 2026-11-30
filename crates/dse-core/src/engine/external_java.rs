//! 자바 서버·네트워크 프록시의 외부 공개 켜기/끄기 (운영 로드맵 R1)
//!
//! 베드락과 같은 규칙: 포트가 공개 포트 묶음 안에 있으면 공개, 비공개 범위(19400–19499)에 있으면 같은 네트워크만.
//! 공개 여부를 바꾸면 그 범위의 빈 포트 쌍으로 옮긴다.
//! - Paper·바닐라: `server.properties`의 `server-port`
//! - Velocity 프록시: 인스턴스의 `java.port`(`--port`로 실행), Geyser가 있으면 베드락 포트(쌍의 두 번째 번호)도 함께
//! - 네트워크 안의 서버는 프록시를 거쳐 접속하므로 따로 공개하지 않는다
//!
//! 누가 들어올 수 있는지는 자바 화이트리스트(플레이어 화면의 스위치)가 정한다.

use std::sync::Arc;

use serde_json::json;

use super::{
    Engine,
    control::STOP_GRACE,
    external::{ExternalAccess, ExternalStatus},
};
use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus, Principal,
    authz::{Access, authorize},
    instance::{INSTANCE_FILE, NetworkRole, SERVER_DIR},
    provision::{allowlist, network, ports::LOCAL_ONLY_BLOCK, properties},
    util::write_atomic,
};

/// 프록시의 Geyser 설정 파일 (서버 폴더 기준)
const GEYSER_CONFIG: &str = "plugins/Geyser-Velocity/config.yml";

/// 자바 인스턴스의 공개에 필요한 정보
struct JavaPorts {
    proxy: bool,
    backend: bool,
    port: Option<u16>,
}

impl Engine {
    fn java_ports(&self, id: &InstanceId) -> CoreResult<JavaPorts> {
        let instances = self.instances.read().expect("instances lock");
        let m = &instances.get(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?.manifest;
        let proxy = m.source.software.is_some_and(|s| s.is_proxy());
        let backend = m.network.as_ref().is_some_and(|n| n.role == NetworkRole::Server);
        let port = if proxy {
            m.java.as_ref().and_then(|j| j.port)
        } else {
            let text = std::fs::read_to_string(self.instance_dir(id).join(SERVER_DIR).join("server.properties")).unwrap_or_default();
            properties::get(&text, "server-port").and_then(|v| v.trim().parse().ok())
        };
        Ok(JavaPorts { proxy, backend, port })
    }

    /// Geyser 베드락 포트 (프록시에 Geyser가 있을 때)
    fn geyser_port(&self, id: &InstanceId) -> Option<u16> {
        let text = std::fs::read_to_string(self.instance_dir(id).join(SERVER_DIR).join(GEYSER_CONFIG)).ok()?;
        network::geyser_port(&text)
    }

    pub(super) fn java_external_status(&self, id: &InstanceId) -> CoreResult<ExternalStatus> {
        let p = self.java_ports(id)?;
        let server_dir = self.instance_dir(id).join(SERVER_DIR);
        let text = std::fs::read_to_string(server_dir.join("server.properties")).unwrap_or_default();
        let whitelist = properties::get(&text, "white-list") == Some("true");
        let (block, block_forwarded) = {
            let config = self.config.read().expect("config lock");
            (config.network.port_block(), config.network.block_forwarded)
        };
        Ok(ExternalStatus {
            exposed: !p.backend && p.port.is_some_and(|port| block.contains(port)),
            port: p.port,
            access: if whitelist { ExternalAccess::Allowlist } else { ExternalAccess::Anyone },
            players: if p.proxy { Vec::new() } else { allowlist::read_names(&server_dir.join("whitelist.json")) },
            block_forwarded,
            port_block: block,
            backend: p.backend,
            bedrock_port: if p.proxy { self.geyser_port(id) } else { None },
        })
    }

    /// 공개를 켜거나 끈다. 포트가 바뀌면 실행 중인 서버를 저장·정지한 뒤 바꾸고 다시 시작한다.
    pub(super) async fn configure_java_external(
        self: &Arc<Self>,
        who: &Principal,
        id: &InstanceId,
        enabled: bool,
    ) -> CoreResult<ExternalStatus> {
        authorize(who, Access::Security)?;
        let p = self.java_ports(id)?;
        if p.backend {
            return Err(CoreError::Unsupported(
                "a server in a network is reached through its proxy; make the proxy public instead".into(),
            ));
        }
        let _guard = self.external_ops.lock().await;
        let block = self.port_block();
        if p.port.is_some_and(|port| block.contains(port)) == enabled {
            return self.java_external_status(id);
        }
        let runtime = self.runtime(id);
        if runtime.status() == InstanceStatus::Stopping {
            return Err(CoreError::Conflict("server is stopping; try again shortly".into()));
        }
        let was_active = runtime.is_active();
        let target = if enabled { block } else { LOCAL_ONLY_BLOCK };
        let ports = self.reserve_ports(None, None, target)?;
        let result = self.move_java_ports(id, &runtime, was_active, p.proxy, ports).await;
        self.release_ports(ports);
        result?;
        if was_active {
            let spec = self.launch_spec(id)?;
            runtime.start(&spec)?;
        }
        self.admin_log(
            who,
            id,
            "network.external",
            json!({ "exposed": enabled, "port": ports.0, "bedrockPort": p.proxy.then(|| self.geyser_port(id)).flatten() }),
        );
        self.java_external_status(id)
    }

    async fn move_java_ports(
        &self,
        id: &InstanceId,
        runtime: &Arc<crate::runtime::InstanceRuntime>,
        was_active: bool,
        proxy: bool,
        ports: (u16, u16),
    ) -> CoreResult<()> {
        if was_active {
            let spec = self.launch_spec(id)?;
            runtime.stop(&spec.stop_command, STOP_GRACE)?;
            let stopped = runtime
                .wait_for(STOP_GRACE + std::time::Duration::from_secs(15), |s| {
                    matches!(s, InstanceStatus::Stopped | InstanceStatus::Crashed)
                })
                .await;
            if !stopped {
                return Err(CoreError::Conflict("server did not stop in time".into()));
            }
        }
        let server_dir = self.instance_dir(id).join(SERVER_DIR);
        if proxy {
            // Geyser가 있으면 베드락 포트도 같은 쌍의 두 번째 번호로
            let cfg = server_dir.join(GEYSER_CONFIG);
            if let Ok(text) = std::fs::read_to_string(&cfg) {
                let updated = network::geyser_configure(&text, ports.1)?;
                write_atomic(&cfg, updated.as_bytes()).map_err(|e| CoreError::io(&cfg, e))?;
            }
            let mut instances = self.instances.write().expect("instances lock");
            let record = instances.get_mut(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
            let mut manifest = record.manifest.clone();
            if let Some(java) = manifest.java.as_mut() {
                java.port = Some(ports.0);
            }
            manifest.save(&self.instance_dir(id).join(INSTANCE_FILE))?;
            record.manifest = manifest;
        } else {
            let path = server_dir.join("server.properties");
            let text = std::fs::read_to_string(&path).map_err(|e| CoreError::io(&path, e))?;
            let updated = properties::apply(&text, &[("server-port", ports.0.to_string())]);
            write_atomic(&path, updated.as_bytes()).map_err(|e| CoreError::io(&path, e))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DataRoot, DataRootMode,
        engine::external::{ConfigureExternal, UpdateNetworkSettings},
        instance::{InstanceManifest, JavaConfig, JavaSoftware, NetworkMember, ServerKind, Source, SourceType},
    };

    /// 자바 인스턴스 하나 (`proxy`면 Velocity + Geyser 설정, 아니면 Paper)
    fn engine_with_java(proxy: bool, backend: bool) -> (tempfile::TempDir, Arc<Engine>, InstanceId) {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        root.ensure_layout().unwrap();
        let software = if proxy { JavaSoftware::Velocity } else { JavaSoftware::Paper };
        let source = Source { source_type: SourceType::Vanilla, channel: None, version: Some("26.3".into()), software: Some(software), build: None };
        let mut manifest = InstanceManifest::new("java", ServerKind::Java, source).unwrap();
        manifest.java = Some(JavaConfig { major: 25, memory_mb: 1024, flags: Vec::new(), extra_args: Vec::new(), port: proxy.then_some(19_400) });
        if backend {
            manifest.network = Some(NetworkMember { id: "n".into(), name: "n".into(), role: NetworkRole::Server, key: Some("wild".into()) });
        }
        let dir = root.instances_dir().join(manifest.id.as_str());
        let server = dir.join(SERVER_DIR);
        std::fs::create_dir_all(server.join("plugins/Geyser-Velocity")).unwrap();
        manifest.save(&dir.join(INSTANCE_FILE)).unwrap();
        if proxy {
            std::fs::write(server.join(GEYSER_CONFIG), "bedrock:\n  address: 0.0.0.0\n  port: 19401\njava:\n  auth-type: floodgate\n").unwrap();
        } else {
            std::fs::write(server.join("server.properties"), "server-port=19400\nwhite-list=true\n").unwrap();
        }
        let engine = Arc::new(Engine::open(root).unwrap());
        engine
            .update_network_settings(&Principal::LocalUi, UpdateNetworkSettings { port_block_start: 19_132, port_block_end: 19_191, block_forwarded: true })
            .unwrap();
        (tmp, engine, manifest.id)
    }

    fn turn(enabled: bool) -> ConfigureExternal {
        ConfigureExternal { enabled, access: None, players: Vec::new() }
    }

    #[tokio::test]
    async fn paper_moves_into_the_public_block_and_back() {
        let (_tmp, engine, id) = engine_with_java(false, false);
        let who = Principal::LocalUi;
        let before = engine.external_status(&who, &id).unwrap();
        assert!(!before.exposed);
        assert_eq!(before.access, ExternalAccess::Allowlist);
        let on = engine.configure_external(&who, &id, turn(true)).await.unwrap();
        assert!(on.exposed);
        assert!((19_132..=19_191).contains(&on.port.unwrap()));
        let off = engine.configure_external(&who, &id, turn(false)).await.unwrap();
        assert!(!off.exposed);
        assert!((19_400..=19_499).contains(&off.port.unwrap()));
    }

    #[tokio::test]
    async fn proxy_moves_java_and_geyser_ports_together() {
        let (_tmp, engine, id) = engine_with_java(true, false);
        let who = Principal::LocalUi;
        assert_eq!(engine.external_status(&who, &id).unwrap().bedrock_port, Some(19_401));
        let on = engine.configure_external(&who, &id, turn(true)).await.unwrap();
        let port = on.port.unwrap();
        assert!(on.exposed && (19_132..=19_191).contains(&port));
        assert_eq!(on.bedrock_port, Some(port + 1));
    }

    #[tokio::test]
    async fn network_servers_stay_behind_the_proxy() {
        let (_tmp, engine, id) = engine_with_java(false, true);
        let who = Principal::LocalUi;
        assert!(engine.external_status(&who, &id).unwrap().backend);
        assert!(matches!(engine.configure_external(&who, &id, turn(true)).await, Err(CoreError::Unsupported(_))));
    }
}
