//! 이벤트 메뉴 통합 테스트: 분류별 기록·화면 표시, 서버·접속 이벤트, 관리 기록 합치기, 실시간 구독

use std::{sync::Arc, time::Duration};

use dse_core::{
    DataRoot, DataRootMode, Engine, InstanceId, InstanceStatus, Principal, ReadEvents, ReadLogs,
    UpdateCollector, UpdateEventSettings,
    events::EngineEvent,
    instance::{Channel, INSTANCE_FILE, InstanceManifest, SERVER_DIR, ServerKind, Source, SourceType},
    logstore::LogKind,
    provision::bedrock::BedrockPlatform,
};

const WAIT: Duration = Duration::from_secs(12);

struct Fixture {
    _tmp: tempfile::TempDir,
    engine: Arc<Engine>,
    id: InstanceId,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
    root.ensure_layout().unwrap();
    let manifest = InstanceManifest::new(
        "events",
        ServerKind::Bedrock,
        Source { source_type: SourceType::Vanilla, channel: Some(Channel::Release), version: Some("1.0.0".into()), software: None, build: None },
    )
    .unwrap();
    let dir = root.instances_dir().join(manifest.id.as_str());
    let server = dir.join(SERVER_DIR);
    std::fs::create_dir_all(server.join("worlds").join("Test World")).unwrap();
    manifest.save(&dir.join(INSTANCE_FILE)).unwrap();
    std::fs::write(server.join("server.properties"), "level-name=Test World\r\nallow-list=false\r\n").unwrap();
    std::fs::write(server.join("allowlist.json"), "[]").unwrap();
    std::fs::write(server.join("permissions.json"), "[]").unwrap();
    let exe = BedrockPlatform::current().unwrap().executable();
    std::fs::copy(env!("CARGO_BIN_EXE_dse-fake-server"), server.join(exe)).unwrap();
    let id = manifest.id.clone();
    Fixture { engine: Arc::new(Engine::open(root).unwrap()), _tmp: tmp, id }
}

impl Fixture {
    async fn wait_status(&self, want: InstanceStatus) {
        let end = tokio::time::Instant::now() + WAIT;
        while self.engine.get_instance(&Principal::LocalUi, &self.id).unwrap().status != want {
            assert!(tokio::time::Instant::now() < end, "timed out waiting for {want:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn start_collecting(&self) {
        let req = UpdateCollector { enabled: true, categories: None, accept_risk: true };
        self.engine.update_collector(&Principal::LocalUi, &self.id, req).await.unwrap();
        self.engine.start_instance(&Principal::LocalUi, &self.id).unwrap();
        self.wait_status(InstanceStatus::Running).await;
        let end = tokio::time::Instant::now() + WAIT;
        while !self.engine.collector_status(&Principal::LocalUi, &self.id).unwrap().active {
            assert!(tokio::time::Instant::now() < end, "collector did not answer");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn send(&self, command: &str) {
        self.engine.send_command(&Principal::LocalUi, &self.id, command).unwrap();
    }

    async fn kinds(&self, kind: LogKind) -> Vec<String> {
        let req = ReadLogs { limit: Some(500), ..ReadLogs::of(kind) };
        let page = self.engine.read_logs(&Principal::LocalUi, &self.id, req).await.unwrap();
        page.entries.into_iter().map(|e| e.s).collect()
    }

    async fn wait_for_kind(&self, kind: LogKind, s: &str) {
        let end = tokio::time::Instant::now() + WAIT;
        while !self.kinds(kind).await.iter().any(|k| k == s) {
            assert!(tokio::time::Instant::now() < end, "{s} was not logged");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test]
async fn record_and_show_are_separate_and_merge_with_admin_logs() {
    let f = fixture();
    let who = Principal::LocalUi;
    let settings = f.engine.event_settings(&who, &f.id).unwrap();
    let block = settings.categories.iter().find(|c| c.id == "block").unwrap();
    assert!(block.record && !block.show);
    assert!(settings.categories.iter().find(|c| c.id == "admin").unwrap().record_locked);

    f.start_collecting().await;
    // 블록은 기록만, 전투는 화면만, 관리는 꺼도 기록된다
    let req = UpdateEventSettings {
        record: vec!["server".into(), "connection".into(), "block".into()],
        show: vec!["server".into(), "connection".into(), "combat".into(), "admin".into()],
    };
    let view = f.engine.update_event_settings(&who, &f.id, req).await.unwrap();
    assert!(view.categories.iter().find(|c| c.id == "admin").unwrap().record);
    let collector = f.engine.collector_status(&who, &f.id).unwrap();
    assert_eq!(collector.categories, ["block", "combat"]);

    let mut live = f.engine.subscribe();
    let guard = f.engine.watch_instance_events(&who, &f.id).unwrap();
    f.send("join Steve|2535400000000001");
    f.send(r#"collect [{"k":"block.break","p":"Steve","id":"minecraft:stone"},{"k":"combat.hurt","p":"Steve","id":"minecraft:player","o":"fall","n":3}]"#);
    f.wait_for_kind(LogKind::Activity, "block.break").await;

    // 화면에 보일 분류만 실시간으로 온다
    let mut seen = Vec::new();
    let end = tokio::time::Instant::now() + WAIT;
    while !seen.iter().any(|k: &String| k == "combat.hurt") {
        assert!(tokio::time::Instant::now() < end, "live events: {seen:?}");
        if let Ok(Ok(EngineEvent::Activity { event, .. })) = tokio::time::timeout(Duration::from_millis(200), live.recv()).await {
            seen.push(event.kind);
        }
    }
    assert!(seen.contains(&"player.join".to_owned()));
    assert!(!seen.contains(&"block.break".to_owned()), "block is recorded but not shown");

    // 화면만 켠 전투는 저장되지 않는다
    let stored = f.kinds(LogKind::Activity).await;
    assert!(stored.contains(&"block.break".to_owned()));
    assert!(!stored.contains(&"combat.hurt".to_owned()));
    assert!(stored.contains(&"server.started".to_owned()));
    assert!(stored.contains(&"player.join".to_owned()));

    // 이벤트 목록: 화면 표시 분류만, 관리 기록과 시각순으로 합친다
    let page = f.engine.read_events(&who, &f.id, ReadEvents::default()).await.unwrap();
    let kinds: Vec<&str> = page.events.iter().map(|e| e.kind.as_str()).collect();
    assert!(kinds.contains(&"server.started"));
    assert!(kinds.contains(&"events.update"));
    assert!(kinds.contains(&"player.join"));
    assert!(!kinds.contains(&"block.break"));
    assert!(page.events.windows(2).all(|w| w[0].t <= w[1].t));
    let admin = page.events.iter().find(|e| e.kind == "events.update").unwrap();
    assert!(admin.admin && admin.category == "admin");

    // 플레이어 필터와 분류 필터
    let req = ReadEvents { player: Some("steve".into()), ..ReadEvents::default() };
    let page = f.engine.read_events(&who, &f.id, req).await.unwrap();
    assert!(page.events.iter().all(|e| e.by.as_deref() == Some("Steve")));
    assert!(!page.events.is_empty());
    let req = ReadEvents { categories: Some("server".into()), ..ReadEvents::default() };
    let page = f.engine.read_events(&who, &f.id, req).await.unwrap();
    assert!(page.events.iter().all(|e| e.category == "server"));

    // 한 쪽씩 읽기
    let req = ReadEvents { limit: Some(1), ..ReadEvents::default() };
    let newest = f.engine.read_events(&who, &f.id, req).await.unwrap();
    assert_eq!(newest.events.len(), 1);
    let req = ReadEvents { limit: Some(1), before: newest.next_before, ..ReadEvents::default() };
    let older = f.engine.read_events(&who, &f.id, req).await.unwrap();
    assert!(older.events[0].t < newest.events[0].t);

    // 퇴장과 서버 종료도 남는다
    f.send("leave Steve|2535400000000001");
    f.wait_for_kind(LogKind::Activity, "player.leave").await;
    drop(guard);
    f.engine.stop_instance(&who, &f.id).unwrap();
    f.wait_status(InstanceStatus::Stopped).await;
    f.wait_for_kind(LogKind::Activity, "server.stopped").await;

    let bad = UpdateEventSettings { record: vec!["nope".into()], show: vec![] };
    assert!(f.engine.update_event_settings(&who, &f.id, bad).await.is_err());
    let agent = Principal::Agent { token_id: "t".into() };
    let req = UpdateEventSettings { record: vec![], show: vec![] };
    assert!(f.engine.update_event_settings(&agent, &f.id, req).await.is_err());
}

#[tokio::test]
async fn nothing_is_broadcast_without_a_watcher() {
    let f = fixture();
    let who = Principal::LocalUi;
    let mut live = f.engine.subscribe();
    f.engine.start_instance(&who, &f.id).unwrap();
    f.wait_status(InstanceStatus::Running).await;
    f.send("join Alex|2535400000000002");
    f.wait_for_kind(LogKind::Activity, "player.join").await;
    while let Ok(ev) = live.try_recv() {
        assert!(!matches!(ev, EngineEvent::Activity { .. }), "no one is watching");
    }
    f.engine.stop_instance(&who, &f.id).unwrap();
    f.wait_status(InstanceStatus::Stopped).await;
}
