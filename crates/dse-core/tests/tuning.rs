//! 조정 메뉴 통합 테스트: 가짜 서버로 명령 실행, 응답 확인, 저장, 권한을 검증한다.

use std::{path::PathBuf, sync::Arc, time::Duration};

use dse_core::{
    CoreError, DataRoot, DataRootMode, Difficulty, Engine, GameMode, InstanceId, InstanceStatus,
    PlayerGameMode, Principal, RuleValue, TuningAction, TuningResult, TuningState, WeatherKind,
    instance::{Channel, INSTANCE_FILE, InstanceManifest, SERVER_DIR, ServerKind, Source, SourceType},
    provision::{bedrock::BedrockPlatform, properties},
};

struct Fixture {
    _tmp: tempfile::TempDir,
    engine: Arc<Engine>,
    id: InstanceId,
    server: PathBuf,
}

async fn running() -> Fixture {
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
        "server-name=test\r\n# keep\r\ngamemode=survival\r\ndifficulty=normal\r\nmax-players=10\r\nlevel-name=w\r\n",
    )
    .unwrap();
    let exe = BedrockPlatform::current().unwrap().executable();
    std::fs::copy(env!("CARGO_BIN_EXE_dse-fake-server"), server.join(exe)).unwrap();
    let id = manifest.id.clone();
    let f = Fixture {
        engine: Arc::new(Engine::open(root).unwrap()),
        _tmp: tmp,
        id,
        server,
    };
    f.engine.start_instance(&Principal::LocalUi, &f.id).unwrap();
    f.wait_status(InstanceStatus::Running).await;
    f
}

impl Fixture {
    async fn wait_status(&self, want: InstanceStatus) {
        // 새로 복사한 실행 파일은 백신 검사와 CPU 부하로 시작이 늦을 수 있다
        let end = tokio::time::Instant::now() + Duration::from_secs(40);
        while self.engine.get_instance(&Principal::LocalUi, &self.id).unwrap().status != want {
            assert!(tokio::time::Instant::now() < end, "timed out waiting for {want:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn state(&self) -> TuningState {
        self.engine.tuning_state(&Principal::LocalUi, &self.id).await.unwrap()
    }

    async fn apply(&self, action: TuningAction) -> Result<TuningResult, CoreError> {
        self.engine.apply_tuning(&Principal::LocalUi, &self.id, action).await
    }

    fn property(&self, key: &str) -> String {
        let text = std::fs::read_to_string(self.server.join("server.properties")).unwrap();
        properties::get(&text, key).unwrap().to_owned()
    }

    fn console(&self) -> Vec<String> {
        self.engine
            .console(&Principal::LocalUi, &self.id, None, 1000)
            .unwrap()
            .lines
            .into_iter()
            .map(|l| l.text)
            .collect()
    }

    async fn stop(&self) {
        self.engine.stop_instance(&Principal::LocalUi, &self.id).unwrap();
        self.wait_status(InstanceStatus::Stopped).await;
    }
}

#[tokio::test]
async fn reading_state_leaves_the_console_clean() {
    let f = running().await;
    let before = f.console().len();
    let state = f.state().await;
    assert_eq!((state.daytime, state.day), (1_000, 0));
    assert_eq!(state.weather, WeatherKind::Clear);
    assert_eq!(state.difficulty, "normal");
    assert_eq!(state.max_players, Some(10));
    assert!(state.rules.iter().any(|r| r.key == "keepInventory"));
    assert!(!state.rules.iter().any(|r| r.key == "commandBlockOutput"));
    assert_eq!(f.console().len(), before, "queries must not add console lines");
    f.stop().await;
}

#[tokio::test]
async fn time_moves_forward_and_keeps_the_day_count() {
    let f = running().await;
    let state = f.apply(TuningAction::Time { ticks: 18_000 }).await.unwrap().state;
    assert_eq!((state.daytime, state.day), (18_000, 0));
    // 다음 날 아침으로 넘어가며 날짜 수가 되돌아가지 않는다
    let state = f.apply(TuningAction::Time { ticks: 1_000 }).await.unwrap().state;
    assert_eq!((state.daytime, state.day), (1_000, 1));
    assert!(f.console().iter().any(|l| l.contains("time add")));
    assert!(!f.console().iter().any(|l| l.contains("time set")));
    assert!(f.apply(TuningAction::Time { ticks: 24_000 }).await.is_err());
    f.stop().await;
}

#[tokio::test]
async fn weather_rules_and_spawn_apply_live() {
    let f = running().await;
    let state = f
        .apply(TuningAction::Weather { kind: WeatherKind::Thunder, minutes: Some(10) })
        .await
        .unwrap()
        .state;
    assert_eq!(state.weather, WeatherKind::Thunder);
    // 지속 시간은 틱으로 보낸다
    assert!(f.console().iter().any(|l| l == "weather thunder 12000"));
    assert!(f.apply(TuningAction::Weather { kind: WeatherKind::Rain, minutes: Some(0) }).await.is_err());

    let state = f
        .apply(TuningAction::Rule { key: "keepInventory".into(), value: RuleValue::Bool(true) })
        .await
        .unwrap()
        .state;
    let keep = state.rules.iter().find(|r| r.key == "keepInventory").unwrap();
    assert_eq!(keep.value, RuleValue::Bool(true));
    let state = f
        .apply(TuningAction::Rule { key: "randomTickSpeed".into(), value: RuleValue::Int(3) })
        .await
        .unwrap()
        .state;
    let speed = state.rules.iter().find(|r| r.key == "randomTickSpeed").unwrap();
    assert_eq!(speed.value, RuleValue::Int(3));

    for (key, value) in [
        ("sendCommandFeedback", RuleValue::Bool(false)),
        ("commandBlocksEnabled", RuleValue::Bool(true)),
        ("randomTickSpeed", RuleValue::Int(21)),
        ("keepInventory", RuleValue::Int(1)),
    ] {
        let action = TuningAction::Rule { key: key.into(), value };
        assert!(matches!(f.apply(action).await, Err(CoreError::InvalidInput(_))), "{key}");
    }

    let state = f.apply(TuningAction::Spawn { x: 10, y: 70, z: -5 }).await.unwrap().state;
    let spawn = state.spawn.unwrap();
    assert_eq!((spawn.x, spawn.y, spawn.z), (10, Some(70), -5));
    assert!(f.apply(TuningAction::Spawn { x: 0, y: 999, z: 0 }).await.is_err());
    f.stop().await;
}

#[tokio::test]
async fn difficulty_and_max_players_survive_without_restart_notice() {
    let f = running().await;
    let result = f.apply(TuningAction::Difficulty { value: Difficulty::Hard }).await.unwrap();
    assert_eq!(result.state.difficulty, "hard");
    assert!(!result.restart_required);
    assert_eq!(f.property("difficulty"), "hard");

    let result = f.apply(TuningAction::MaxPlayers { value: 7 }).await.unwrap();
    assert_eq!(result.state.max_players, Some(7));
    assert!(!result.restart_required);
    assert_eq!(f.property("max-players"), "7");
    assert!(f.apply(TuningAction::MaxPlayers { value: 41 }).await.is_err());

    let text = std::fs::read_to_string(f.server.join("server.properties")).unwrap();
    assert!(text.contains("# keep\r\n"), "comments and line endings stay");

    let result = f.apply(TuningAction::DefaultGameMode { mode: GameMode::Adventure }).await.unwrap();
    assert_eq!(result.state.default_game_mode, "adventure");
    assert!(result.restart_required, "default game mode needs a restart");
    f.stop().await;
}

#[tokio::test]
async fn game_mode_needs_online_targets() {
    let f = running().await;
    let all = || TuningAction::GameMode { mode: PlayerGameMode::Creative, player: None };
    assert!(matches!(f.apply(all()).await, Err(CoreError::Conflict(_))));
    let title = TuningAction::Title { text: "안녕".into() };
    assert!(matches!(f.apply(title).await, Err(CoreError::Conflict(_))));

    f.engine
        .send_command(&Principal::LocalUi, &f.id, "join 도트 친구|2535400000000001")
        .unwrap();
    let end = tokio::time::Instant::now() + Duration::from_secs(5);
    while f.state().await.online_players.is_empty() {
        assert!(tokio::time::Instant::now() < end);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    f.apply(all()).await.unwrap();
    f.apply(TuningAction::GameMode {
        mode: PlayerGameMode::Spectator,
        player: Some("도트 친구".into()),
    })
    .await
    .unwrap();
    assert!(f.console().iter().any(|l| l == "gamemode spectator \"도트 친구\""));

    let offline = TuningAction::GameMode { mode: PlayerGameMode::Survival, player: Some("Nobody".into()) };
    assert!(f.apply(offline).await.is_err());
    let injected = TuningAction::GameMode { mode: PlayerGameMode::Survival, player: Some("a\" @e".into()) };
    assert!(f.apply(injected).await.is_err());

    f.apply(TuningAction::Title { text: "공지 제목".into() }).await.unwrap();
    f.stop().await;
}

#[tokio::test]
async fn announce_rejects_selectors_and_line_breaks() {
    let f = running().await;
    f.apply(TuningAction::Announce { text: "점검 공지".into() }).await.unwrap();
    assert!(f.console().iter().any(|l| l == "say 점검 공지"));
    for text in ["", "hi @a", "a\nstop"] {
        let action = TuningAction::Announce { text: text.into() };
        assert!(f.apply(action).await.is_err(), "{text:?}");
    }
    f.stop().await;
}

#[tokio::test]
async fn needs_running_server_and_permission() {
    let f = running().await;
    let agent = Principal::Agent { token_id: "t".into() };
    assert!(matches!(f.engine.tuning_state(&agent, &f.id).await, Err(CoreError::PermissionDenied)));
    assert!(matches!(
        f.engine.apply_tuning(&agent, &f.id, TuningAction::Time { ticks: 0 }).await,
        Err(CoreError::PermissionDenied)
    ));
    f.stop().await;
    assert!(matches!(
        f.engine.tuning_state(&Principal::LocalUi, &f.id).await,
        Err(CoreError::Conflict(_))
    ));
    assert!(matches!(
        f.apply(TuningAction::Time { ticks: 0 }).await,
        Err(CoreError::Conflict(_))
    ));
}
