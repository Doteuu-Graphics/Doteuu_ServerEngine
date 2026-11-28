//! 플레이어·허용 목록·권한 통합 테스트: 가짜 서버로 실행 중·정지 상태의 적용 경로를 검증한다.

use std::{path::PathBuf, sync::Arc, time::Duration};

use dse_core::{
    BanPlayer, DataRoot, DataRootMode, EffectKind, Engine, InstanceId, InstanceStatus, PlayerAction,
    PlayerActionRequest, PlayerRef, PlayersView, Principal, SetAllowlisted, SetPlayerPermission, UnbanPlayer,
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
            software: None,
            build: None,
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

    /// 밴 재시도(최대 약 20초)까지 기다린다
    async fn wait_view(&self, check: impl Fn(&PlayersView) -> bool) {
        let end = tokio::time::Instant::now() + Duration::from_secs(25);
        while !check(&self.view()) {
            assert!(tokio::time::Instant::now() < end, "timed out waiting for the player list");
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
async fn sessions_are_recorded_and_survive_engine_restart() {
    let f = fixture();
    f.start().await;
    f.command_until(&format!("join Steve|{XUID}"), |v| v.online == 1).await;
    let online = f.view();
    assert_eq!(online.players[0].session_count, 1);
    assert!(online.players[0].online_since.is_some());
    f.command_until(&format!("leave Steve|{XUID}"), |v| v.online == 0).await;
    f.command_until(&format!("join Steve|{XUID}"), |v| v.online == 1).await;
    // 접속 중에 서버가 꺼지면 그 시각에 접속이 닫힌다
    f.stop().await;

    let who = Principal::LocalUi;
    let by_xuid = PlayerRef { xuid: Some(XUID.into()), name: None };
    let sessions = f.engine.player_sessions(&who, &f.id, by_xuid.clone()).unwrap();
    assert_eq!(sessions.len(), 2);
    assert!(sessions.iter().all(|s| s.left_at.is_some() && !s.interrupted));

    f.engine.shutdown().await;
    let root = f.engine.data_root().clone();
    let reopened = Engine::open(root).unwrap();
    let view = reopened.players(&who, &f.id).unwrap();
    assert_eq!(view.players[0].session_count, 2);
    assert_eq!(view.players[0].online_since, None);
    assert!(view.players[0].first_seen.is_some());
    assert_eq!(reopened.player_sessions(&who, &f.id, by_xuid).unwrap().len(), 2);

    assert!(f.engine.player_sessions(&who, &f.id, PlayerRef::default()).is_err());
    let bad = PlayerRef { xuid: Some("12x".into()), name: None };
    assert!(f.engine.player_sessions(&who, &f.id, bad).is_err());
    let agent = Principal::Agent { token_id: "t".into() };
    let any = PlayerRef { name: Some("Steve".into()), xuid: None };
    assert!(f.engine.player_sessions(&agent, &f.id, any).is_err());
}

#[tokio::test]
async fn player_actions_target_online_players_only() {
    let f = fixture();
    let who = Principal::LocalUi;
    let request = |player: &str, confirm: Option<&str>, action| PlayerActionRequest {
        player: player.into(),
        confirm_name: confirm.map(str::to_owned),
        action,
    };
    let stopped = request("Steve", None, PlayerAction::ClearEffects);
    assert!(f.engine.apply_player_action(&who, &f.id, stopped).await.is_err());

    f.start().await;
    f.command_until(&format!("join 도트 친구|{XUID}"), |v| v.online == 1).await;
    f.command_until("join Alex|2535400000000002", |v| v.online == 2).await;

    for action in [
        PlayerAction::Teleport { x: 1, y: 70, z: 1 },
        PlayerAction::TeleportTo { target: "alex".into() },
        PlayerAction::Effect { effect: EffectKind::Speed, seconds: 30, amplifier: 0 },
        PlayerAction::ClearEffects,
        PlayerAction::Experience { amount: 5, levels: true },
        PlayerAction::Give { item: "diamond".into(), count: 2 },
    ] {
        let result = f.engine.apply_player_action(&who, &f.id, request("도트 친구", None, action)).await.unwrap();
        assert!(result.confirmed);
    }

    // 되돌릴 수 없는 작업은 이름이 정확해야 한다
    for confirm in [None, Some("Alex"), Some("도트")] {
        let req = request("도트 친구", confirm, PlayerAction::Kill);
        assert!(f.engine.apply_player_action(&who, &f.id, req).await.is_err());
    }
    let req = request("도트 친구", Some("도트 친구"), PlayerAction::ClearInventory);
    assert!(f.engine.apply_player_action(&who, &f.id, req).await.unwrap().confirmed);
    let req = request("도트 친구", Some("도트 친구"), PlayerAction::Kill);
    assert!(f.engine.apply_player_action(&who, &f.id, req).await.unwrap().confirmed);

    let self_tp = request("Alex", None, PlayerAction::TeleportTo { target: "alex".into() });
    assert!(f.engine.apply_player_action(&who, &f.id, self_tp).await.is_err());
    let offline = request("Nobody", None, PlayerAction::ClearEffects);
    assert!(f.engine.apply_player_action(&who, &f.id, offline).await.is_err());
    let injected = request("a\" @a", None, PlayerAction::ClearEffects);
    assert!(f.engine.apply_player_action(&who, &f.id, injected).await.is_err());
    let admin_item = request("Alex", None, PlayerAction::Give { item: "command_block".into(), count: 1 });
    assert!(f.engine.apply_player_action(&who, &f.id, admin_item).await.is_err());
    let agent = Principal::Agent { token_id: "t".into() };
    let denied = request("Alex", None, PlayerAction::ClearEffects);
    assert!(f.engine.apply_player_action(&agent, &f.id, denied).await.is_err());
    f.stop().await;
}

fn ban_of(name: Option<&str>, xuid: Option<&str>) -> BanPlayer {
    BanPlayer {
        name: name.map(str::to_owned),
        xuid: xuid.map(str::to_owned),
        ..BanPlayer::default()
    }
}

#[tokio::test]
async fn banned_player_is_kicked_and_cannot_stay() {
    let f = fixture();
    let who = Principal::LocalUi;
    f.start().await;
    f.command_until(&format!("join Steve|{XUID}"), |v| v.online == 1).await;
    f.allow("Steve", true).await;

    let req = BanPlayer { reason: Some("테스트 사유".into()), ..ban_of(Some("Steve"), Some(XUID)) };
    let view = f.engine.ban_player(&who, &f.id, req).await.unwrap();
    let row = view.players.iter().find(|p| p.xuid.as_deref() == Some(XUID)).unwrap();
    assert_eq!(row.ban.as_ref().unwrap().reason.as_deref(), Some("테스트 사유"));
    assert!(!row.allowlisted, "ban removes the allowlist entry");
    f.wait_view(|v| v.online == 0).await;

    // 다시 들어와도 내보낸다. 접속 직후 첫 kick이 실패해도 재시도한다.
    f.engine.send_command(&who, &f.id, &format!("join Steve|{XUID}")).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    f.wait_view(|v| v.online == 0).await;
    f.engine.send_command(&who, &f.id, &format!("joinslow Steve|{XUID}")).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    f.wait_view(|v| v.online == 0).await;

    // 밴된 사람은 허용 목록에 넣을 수 없다
    let denied = SetAllowlisted { name: "steve".into(), allowed: true };
    assert!(f.engine.set_allowlisted(&who, &f.id, denied).await.is_err());
    // 접속 시도는 접속 기록에 남지 않는다
    assert_eq!(f.view().players[0].session_count, 1);

    let unban = UnbanPlayer { xuid: Some(XUID.into()), name: None };
    let view = f.engine.unban_player(&who, &f.id, unban).await.unwrap();
    assert!(view.players[0].ban.is_none());
    assert!(!view.players[0].allowlisted, "unban does not restore the allowlist");
    f.command_until(&format!("join Steve|{XUID}"), |v| v.online == 1).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(f.view().online, 1, "unbanned player stays");
    f.stop().await;
}

#[tokio::test]
async fn name_ban_binds_xuid_and_survives_restart() {
    let f = fixture();
    let who = Principal::LocalUi;
    let view = f.engine.ban_player(&who, &f.id, ban_of(Some("Griefer"), None)).await.unwrap();
    assert!(view.players[0].ban.is_some());
    assert_eq!(view.players[0].xuid, None);

    f.start().await;
    f.engine.send_command(&who, &f.id, &format!("join griefer|{XUID}")).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    f.wait_view(|v| v.online == 0).await;
    let manifest = InstanceManifest::load(&f.server.parent().unwrap().join(INSTANCE_FILE)).unwrap();
    assert_eq!(manifest.bans[0].xuid.as_deref(), Some(XUID));

    // 묶인 뒤에는 이름을 바꿔도 막히고, 같은 이름의 다른 계정은 막히지 않는다
    f.engine.send_command(&who, &f.id, &format!("join NewName|{XUID}")).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    f.wait_view(|v| v.online == 0).await;
    f.command_until("join NewName2|2535400000000009", |v| v.online == 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(f.view().online, 1);
    f.stop().await;

    f.engine.shutdown().await;
    let reopened = Engine::open(f.engine.data_root().clone()).unwrap();
    let view = reopened.players(&who, &f.id).unwrap();
    assert!(view.players.iter().any(|p| p.xuid.as_deref() == Some(XUID) && p.ban.is_some()));
}

#[tokio::test]
async fn ban_requests_are_validated() {
    let f = fixture();
    let who = Principal::LocalUi;
    assert!(f.engine.ban_player(&who, &f.id, BanPlayer::default()).await.is_err());
    for bad in [
        BanPlayer { reason: Some("a\nstop".into()), ..ban_of(Some("Steve"), None) },
        BanPlayer { reason: Some("@a".into()), ..ban_of(Some("Steve"), None) },
        BanPlayer { duration_minutes: Some(0), ..ban_of(Some("Steve"), None) },
        BanPlayer { duration_minutes: Some(525_601), ..ban_of(Some("Steve"), None) },
        ban_of(Some("a\" @a"), None),
        ban_of(None, Some("12x")),
    ] {
        assert!(f.engine.ban_player(&who, &f.id, bad).await.is_err());
    }
    let agent = Principal::Agent { token_id: "t".into() };
    assert!(f.engine.ban_player(&agent, &f.id, ban_of(Some("Steve"), None)).await.is_err());
    let unban = UnbanPlayer { name: Some("Steve".into()), xuid: None };
    assert!(f.engine.unban_player(&agent, &f.id, unban).await.is_err());
    assert!(f.view().players.is_empty());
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
