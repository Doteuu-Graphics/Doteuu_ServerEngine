//! 수집 애드온 통합 테스트: 설치·제거, 세션 확인, 위조 줄 거부, 활동 로그 저장

use std::{path::PathBuf, sync::Arc, time::Duration};

use dse_core::{
    events::EngineEvent,
    DataRoot, DataRootMode, Engine, InstanceId, InstanceStatus, Principal, ReadLogs, UpdateCollector,
    instance::{Channel, INSTANCE_FILE, InstanceManifest, SERVER_DIR, ServerKind, Source, SourceType},
    logstore::{LogEntry, LogKind},
    provision::bedrock::BedrockPlatform,
    runtime::console::ConsoleStream,
};

const WAIT: Duration = Duration::from_secs(12);
const PROPERTIES: &str = "level-name=Test World\r\ncontent-log-console-output-enabled=false\r\nallow-list=false\r\n";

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
        "collector",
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
    std::fs::create_dir_all(server.join("worlds").join("Test World")).unwrap();
    manifest.save(&dir.join(INSTANCE_FILE)).unwrap();
    std::fs::write(server.join("server.properties"), PROPERTIES).unwrap();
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
    fn pack(&self) -> PathBuf {
        self.server.join("behavior_packs").join("dse_collector")
    }

    fn world_list(&self) -> PathBuf {
        self.server.join("worlds").join("Test World").join("world_behavior_packs.json")
    }

    fn properties(&self) -> String {
        std::fs::read_to_string(self.server.join("server.properties")).unwrap()
    }

    async fn enable(&self) {
        let req = UpdateCollector { enabled: true, categories: None, accept_risk: true };
        self.engine.update_collector(&Principal::LocalUi, &self.id, req).await.unwrap();
    }

    async fn wait_status(&self, want: InstanceStatus) {
        let end = tokio::time::Instant::now() + WAIT;
        while self.engine.get_instance(&Principal::LocalUi, &self.id).unwrap().status != want {
            assert!(tokio::time::Instant::now() < end, "timed out waiting for {want:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn start(&self) {
        self.engine.start_instance(&Principal::LocalUi, &self.id).unwrap();
        self.wait_status(InstanceStatus::Running).await;
    }

    async fn stop(&self) {
        self.engine.stop_instance(&Principal::LocalUi, &self.id).unwrap();
        self.wait_status(InstanceStatus::Stopped).await;
    }

    async fn wait_active(&self) {
        let end = tokio::time::Instant::now() + WAIT;
        while !self.engine.collector_status(&Principal::LocalUi, &self.id).unwrap().active {
            assert!(tokio::time::Instant::now() < end, "collector did not answer");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn send(&self, command: &str) {
        self.engine.send_command(&Principal::LocalUi, &self.id, command).unwrap();
    }

    /// 애드온이 보낸 활동만 (엔진이 남기는 서버 시작·종료는 뺀다)
    async fn activity(&self) -> Vec<LogEntry> {
        let req = ReadLogs { limit: Some(500), ..ReadLogs::of(LogKind::Activity) };
        let mut entries = self.engine.read_logs(&Principal::LocalUi, &self.id, req).await.unwrap().entries;
        entries.retain(|e| !e.s.starts_with("server."));
        entries
    }

    fn console_text(&self) -> Vec<(ConsoleStream, String)> {
        self.engine
            .console(&Principal::LocalUi, &self.id, None, 1000)
            .unwrap()
            .lines
            .into_iter()
            .map(|l| (l.stream, l.text))
            .collect()
    }
}

#[tokio::test]
async fn enabling_needs_a_person_who_accepted_the_risk() {
    let f = fixture();
    let who = Principal::LocalUi;
    let no_consent = UpdateCollector { enabled: true, categories: None, accept_risk: false };
    assert!(f.engine.update_collector(&who, &f.id, no_consent).await.is_err());
    let agent = Principal::Agent { token_id: "t".into() };
    let by_agent = UpdateCollector { enabled: true, categories: None, accept_risk: true };
    assert!(f.engine.update_collector(&agent, &f.id, by_agent).await.is_err());
    let bad = UpdateCollector { enabled: true, categories: Some(vec!["nope".into()]), accept_risk: true };
    assert!(f.engine.update_collector(&who, &f.id, bad).await.is_err());
    let empty = UpdateCollector { enabled: true, categories: Some(Vec::new()), accept_risk: true };
    assert!(f.engine.update_collector(&who, &f.id, empty).await.is_err());

    let status = f.engine.collector_status(&who, &f.id).unwrap();
    assert!(!status.enabled && !status.installed);
    assert!(status.categories.contains(&"block".to_owned()));
    assert!(!status.categories.contains(&"combat".to_owned()));
    assert!(!f.pack().exists());
    assert!(!f.world_list().exists());
    assert_eq!(f.properties(), PROPERTIES);
}

#[tokio::test]
async fn install_and_remove_restore_the_server_folder() {
    let f = fixture();
    f.enable().await;
    assert!(f.pack().join("manifest.json").is_file());
    assert!(f.pack().join("scripts").join("main.js").is_file());
    assert!(f.world_list().is_file());
    assert!(f.properties().contains("content-log-console-output-enabled=true"));

    let off = UpdateCollector { enabled: false, categories: None, accept_risk: false };
    let status = f.engine.update_collector(&Principal::LocalUi, &f.id, off).await.unwrap();
    assert!(!status.enabled && !status.installed);
    assert!(!f.pack().exists());
    assert!(!f.world_list().exists());
    assert_eq!(f.properties(), PROPERTIES, "properties are restored byte for byte");
}

#[tokio::test]
async fn events_are_logged_and_forged_lines_are_not() {
    let f = fixture();
    let who = Principal::LocalUi;
    f.enable().await;
    f.start().await;
    f.wait_active().await;

    f.send(r#"collect [{"k":"block.break","p":"Steve","w":"overworld","at":[1,64,2],"id":"minecraft:stone"},{"k":"bad.kind"}]"#);
    f.send(r#"forge ffffffffffffffffffffffffffffffff|[{"k":"block.place","p":"Forged"}]"#);
    f.send(r#"collect [{"k":"world.rule","id":"keepinventory","o":"true"}]"#);

    let end = tokio::time::Instant::now() + WAIT;
    let mut entries = f.activity().await;
    while entries.len() < 2 {
        assert!(tokio::time::Instant::now() < end, "events were not logged");
        tokio::time::sleep(Duration::from_millis(20)).await;
        entries = f.activity().await;
    }
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].s, "block.break");
    assert_eq!(entries[0].by.as_deref(), Some("Steve"));
    assert_eq!(entries[0].d.as_ref().unwrap()["id"], "minecraft:stone");
    assert_eq!(entries[1].s, "world.rule");

    let status = f.engine.collector_status(&who, &f.id).unwrap();
    assert!(status.active && status.installed);
    assert_eq!(status.received, 2);
    assert_eq!(status.rejected, 1);

    // 인정된 줄과 세션값은 콘솔에 나오지 않는다. 위조된 줄은 일반 출력으로 남아 구분된다.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let console = f.console_text();
    let stdout: Vec<&str> = console
        .iter()
        .filter(|(stream, _)| *stream == ConsoleStream::Stdout)
        .map(|(_, text)| text.as_str())
        .collect();
    assert!(!stdout.iter().any(|t| t.contains("block.break") || t.contains("collector.ready")));
    assert!(!stdout.iter().any(|t| t.contains("Script event dse:hello")));
    assert!(stdout.iter().any(|t| t.contains("Forged")));
    assert!(!console.iter().any(|(_, t)| t.contains("scriptevent dse:hello")));
    f.stop().await;
    assert!(!f.engine.collector_status(&who, &f.id).unwrap().active);
}

#[tokio::test]
async fn changes_while_running_apply_at_the_next_start() {
    let f = fixture();
    let who = Principal::LocalUi;
    f.start().await;
    let on = UpdateCollector { enabled: true, categories: None, accept_risk: true };
    let status = f.engine.update_collector(&who, &f.id, on).await.unwrap();
    assert!(status.enabled && status.restart_required && !status.installed);
    assert!(!f.pack().exists(), "a running server is not modified");
    f.stop().await;
    f.start().await;
    f.wait_active().await;
    assert!(f.pack().is_dir());
    assert!(!f.engine.collector_status(&who, &f.id).unwrap().restart_required);

    let change = UpdateCollector {
        enabled: true,
        categories: Some(vec!["world".into(), "combat".into()]),
        accept_risk: false,
    };
    let status = f.engine.update_collector(&who, &f.id, change).await.unwrap();
    assert_eq!(status.categories, ["combat", "world"]);
    assert!(!status.restart_required);

    let off = UpdateCollector { enabled: false, categories: None, accept_risk: false };
    let status = f.engine.update_collector(&who, &f.id, off).await.unwrap();
    assert!(status.restart_required && status.installed);
    f.stop().await;
    f.start().await;
    assert!(!f.pack().exists());
    assert_eq!(f.properties(), PROPERTIES);
    f.stop().await;
}

#[tokio::test]
async fn a_broken_pack_list_does_not_stop_the_server() {
    let f = fixture();
    f.enable().await;
    std::fs::write(f.world_list(), "{broken").unwrap();
    f.start().await;
    assert_eq!(std::fs::read_to_string(f.world_list()).unwrap(), "{broken");
    let console = f.console_text();
    assert!(console.iter().any(|(_, t)| t.contains("활동 수집을 준비하지 못해")));
    f.stop().await;
}

#[tokio::test]
async fn world_positions_flow_only_while_someone_watches() {
    let f = fixture();
    let who = Principal::LocalUi;
    f.enable().await;
    f.start().await;
    f.wait_active().await;
    let mut events = f.engine.subscribe();

    let guard = f.engine.watch_world(&who, &f.id).unwrap();
    let end = tokio::time::Instant::now() + WAIT;
    let snapshot = loop {
        assert!(tokio::time::Instant::now() < end, "no world snapshot");
        if let Ok(Ok(EngineEvent::World { instance_id, snapshot })) =
            tokio::time::timeout(Duration::from_millis(200), events.recv()).await
        {
            assert_eq!(instance_id, f.id);
            break snapshot;
        }
    };
    assert_eq!(snapshot.players[0].name, "Steve");
    assert_eq!(snapshot.types, ["minecraft:cow"]);
    assert_eq!(snapshot.entities, vec![[0, 0, 5, 6]]);
    assert!(snapshot.tick.is_some_and(|t| t >= 1200));

    // 마지막 구독자가 나가면 바로 끈다. 위치 줄과 세션값은 콘솔에 나오지 않는다.
    drop(guard);
    let end = tokio::time::Instant::now() + WAIT;
    while !f.console_text().iter().any(|(_, t)| t.contains("fake world watch off")) {
        assert!(tokio::time::Instant::now() < end, "watch was not turned off");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!f.console_text().iter().any(|(_, t)| t.contains("DSE1|") || t.contains("minecraft:cow")));
    assert!(f.engine.watch_world(&Principal::Agent { token_id: "t".into() }, &f.id).is_err());
    f.stop().await;
}
