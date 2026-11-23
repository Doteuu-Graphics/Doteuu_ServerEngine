//! 플레이어·허용 목록·권한 통합 테스트: 가짜 서버로 실행 중·정지 상태의 적용 경로를 검증한다.

use std::{path::PathBuf, sync::Arc, time::Duration};

use dse_core::{
    DataRoot, DataRootMode, Engine, InstanceId, InstanceStatus, PlayersView, Principal,
    SetAllowlisted, SetPlayerPermission,
    instance::{Channel, INSTANCE_FILE, InstanceManifest, SERVER_DIR, ServerKind, Source, SourceType},
    provision::{bedrock::BedrockPlatform, permissions::PermissionLevel},
};

const WAIT: Duration = Duration::from_secs(10);
const XUID: &str = "2535400000000001";

struct Fixture {
    _tmp: tempfile::TempDir,
    engine: Arc<Engine>,
    id: InstanceId,
    server: PathBuf,
}

fn fixture() -> Fixture {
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
        },
    )
    .unwrap();
    let dir = root.instances_dir().join(manifest.id.as_str());
    let server = dir.join(SERVER_DIR);
    std::fs::create_dir_all(&server).unwrap();
    manifest.save(&dir.join(INSTANCE_FILE)).unwrap();
    std::fs::write(
        server.join("server.properties"),
        "allow-list=true\r\ndefault-player-permission-level=member\r\n",
    )
    .unwrap();
    std::fs::write(server.join("allowlist.json"), "[]").unwrap();
    std::fs::write(server.join("permissions.json"), "[]").unwrap();
    let exe = BedrockPlatform::current().unwrap().executable();
    std::fs::copy(env!("CARGO_BIN_EXE_dse-fake-server"), server.join(exe)).unwrap();
    let id = manifest.id.clone();
    Fixture {
        engine: Arc::new(Engine::open(root).unwrap()),
        _tmp: tmp,
        id,
        server,
    }
}

impl Fixture {
    fn view(&self) -> PlayersView {
        self.engine.players(&Principal::LocalUi, &self.id).unwrap()
    }

    async fn start(&self) {
        self.engine.start_instance(&Principal::LocalUi, &self.id).unwrap();
        self.wait_status(InstanceStatus::Running).await;
    }

    async fn stop(&self) {
        self.engine.stop_instance(&Principal::LocalUi, &self.id).unwrap();
        self.wait_status(InstanceStatus::Stopped).await;
    }

    async fn wait_status(&self, want: InstanceStatus) {
        let end = tokio::time::Instant::now() + WAIT;
        while self.engine.get_instance(&Principal::LocalUi, &self.id).unwrap().status != want {
            assert!(tokio::time::Instant::now() < end, "timed out waiting for {want:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn command_until(&self, command: &str, check: impl Fn(&PlayersView) -> bool) {
        self.engine.send_command(&Principal::LocalUi, &self.id, command).unwrap();
        let end = tokio::time::Instant::now() + WAIT;
        while !check(&self.view()) {
            assert!(tokio::time::Instant::now() < end, "timed out after {command}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn allow(&self, name: &str, allowed: bool) -> PlayersView {
        let req = SetAllowlisted { name: name.into(), allowed };
        self.engine.set_allowlisted(&Principal::LocalUi, &self.id, req).await.unwrap()
    }

    async fn permit(&self, level: PermissionLevel) -> PlayersView {
        let req = SetPlayerPermission { xuid: XUID.into(), level };
        self.engine
            .set_player_permission(&Principal::LocalUi, &self.id, req)
            .await
            .unwrap()
    }

    fn file_level(&self) -> Option<PermissionLevel> {
        dse_core::provision::permissions::read(&self.server.join("permissions.json"))
            .get(XUID)
            .copied()
    }
}

#[tokio::test]
async fn join_leave_and_live_changes_keep_server_running() {
    let f = fixture();
    f.start().await;
    let pid = f.engine.get_instance(&Principal::LocalUi, &f.id).unwrap().pid;

    f.command_until(&format!("join 도트 친구|{XUID}"), |v| v.online == 1).await;
    let view = f.view();
    assert_eq!(view.players[0].name.as_deref(), Some("도트 친구"));
    assert_eq!(view.players[0].permission, PermissionLevel::Member);
    assert_eq!(f.engine.get_instance(&Principal::LocalUi, &f.id).unwrap().players_online, 1);

    // 첫 접속이 instance.toml에 기록된다
    let manifest = InstanceManifest::load(&f.server.parent().unwrap().join(INSTANCE_FILE)).unwrap();
    assert_eq!(manifest.known_players[0].xuid, XUID);

    let view = f.allow("도트 친구", true).await;
    assert!(view.players[0].allowlisted);
    // 표기를 달리해도 파일의 표기로 제거한다
    let view = f.allow("Other Person", true).await;
    assert_eq!(view.players.len(), 2);
    let view = f.allow("other person", false).await;
    assert_eq!(view.players.len(), 1);

    f.permit(PermissionLevel::Operator).await;
    assert_eq!(f.file_level(), Some(PermissionLevel::Operator));
    // 운영자 → 방문자: deop이 member를 기록해도 최종 값은 방문자
    let view = f.permit(PermissionLevel::Visitor).await;
    assert_eq!(view.players[0].permission, PermissionLevel::Visitor);
    assert_eq!(f.file_level(), Some(PermissionLevel::Visitor));

    let now = f.engine.get_instance(&Principal::LocalUi, &f.id).unwrap();
    assert_eq!(now.pid, pid, "server must not restart");
    assert_eq!(now.status, InstanceStatus::Running);

    f.command_until(&format!("leave 도트 친구|{XUID}"), |v| v.online == 0).await;
    assert!(!f.view().players[0].online);
    f.stop().await;
}

#[tokio::test]
async fn stopped_server_edits_files_and_online_list_clears() {
    let f = fixture();
    f.start().await;
    f.command_until(&format!("join Steve|{XUID}"), |v| v.online == 1).await;
    f.stop().await;
    assert_eq!(f.view().online, 0);

    let view = f.allow("Steve", true).await;
    assert!(view.players[0].allowlisted);
    let view = f.permit(PermissionLevel::Operator).await;
    assert_eq!(view.players[0].permission, PermissionLevel::Operator);
    assert_eq!(f.file_level(), Some(PermissionLevel::Operator));
    let view = f.allow("STEVE", false).await;
    assert!(!view.players[0].allowlisted);
}

#[tokio::test]
async fn rejects_unknown_players_bad_names_and_agents() {
    let f = fixture();
    let unknown = SetPlayerPermission { xuid: "123".into(), level: PermissionLevel::Member };
    assert!(f.engine.set_player_permission(&Principal::LocalUi, &f.id, unknown).await.is_err());

    for name in ["", "a\"b", "a\nop x", "x\" \"y"] {
        let req = SetAllowlisted { name: name.into(), allowed: true };
        assert!(f.engine.set_allowlisted(&Principal::LocalUi, &f.id, req).await.is_err(), "{name:?}");
    }

    let agent = Principal::Agent { token_id: "t".into() };
    assert!(f.engine.players(&agent, &f.id).is_err());
    let req = SetAllowlisted { name: "Steve".into(), allowed: true };
    assert!(f.engine.set_allowlisted(&agent, &f.id, req).await.is_err());
    let req = SetPlayerPermission { xuid: XUID.into(), level: PermissionLevel::Operator };
    assert!(f.engine.set_player_permission(&agent, &f.id, req).await.is_err());
}
