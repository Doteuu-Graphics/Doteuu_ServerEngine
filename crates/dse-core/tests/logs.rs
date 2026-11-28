//! 내구 로그 통합 테스트: 실제 프로세스 출력과 엔진 작업이 재시작 뒤에도 남는지 확인한다.

use std::{sync::Arc, time::Duration};

use dse_core::{
    DataRoot, DataRootMode, DeleteInstance, Engine, ExportFormat, ExportLogs, InstanceId, InstanceStatus,
    Principal, ReadLogs, SetAllowlisted,
    events::EngineEvent,
    instance::{Channel, INSTANCE_FILE, InstanceManifest, SERVER_DIR, ServerKind, Source, SourceType},
    logstore::{LogEntry, LogKind},
    provision::bedrock::BedrockPlatform,
};

const WAIT: Duration = Duration::from_secs(10);

struct Fixture {
    _tmp: tempfile::TempDir,
    root: DataRoot,
    engine: Arc<Engine>,
    id: InstanceId,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
    root.ensure_layout().unwrap();
    let manifest = InstanceManifest::new(
        "logs",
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
    std::fs::write(server.join("server.properties"), "allow-list=true\r\n").unwrap();
    std::fs::write(server.join("allowlist.json"), "[]").unwrap();
    std::fs::write(server.join("permissions.json"), "[]").unwrap();
    let exe = BedrockPlatform::current().unwrap().executable();
    std::fs::copy(env!("CARGO_BIN_EXE_dse-fake-server"), server.join(exe)).unwrap();
    let id = manifest.id.clone();
    Fixture {
        engine: Arc::new(Engine::open(root.clone()).unwrap()),
        root,
        _tmp: tmp,
        id,
    }
}

async fn wait_status(engine: &Engine, id: &InstanceId, want: InstanceStatus) {
    let end = tokio::time::Instant::now() + WAIT;
    while engine.get_instance(&Principal::LocalUi, id).unwrap().status != want {
        assert!(tokio::time::Instant::now() < end, "timed out waiting for {want:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn read(engine: &Engine, id: &InstanceId, kind: LogKind) -> Vec<LogEntry> {
    let req = ReadLogs { limit: Some(500), ..ReadLogs::of(kind) };
    engine.read_logs(&Principal::LocalUi, id, req).await.unwrap().entries
}

#[tokio::test]
async fn output_and_admin_actions_survive_engine_restart() {
    let f = fixture();
    let who = Principal::LocalUi;
    f.engine.start_instance(&who, &f.id).unwrap();
    wait_status(&f.engine, &f.id, InstanceStatus::Running).await;
    f.engine.send_command(&who, &f.id, "hello log").unwrap();
    let allow = SetAllowlisted { name: "Steve".into(), allowed: true };
    f.engine.set_allowlisted(&who, &f.id, allow).await.unwrap();
    let end = tokio::time::Instant::now() + WAIT;
    while !read(&f.engine, &f.id, LogKind::Server)
        .await
        .iter()
        .any(|e| e.m.as_deref() == Some("echo: hello log"))
    {
        assert!(tokio::time::Instant::now() < end, "output was not logged");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    f.engine.stop_instance(&who, &f.id).unwrap();
    wait_status(&f.engine, &f.id, InstanceStatus::Stopped).await;
    f.engine.shutdown().await;

    let reopened = Engine::open(f.root.clone()).unwrap();
    let server = read(&reopened, &f.id, LogKind::Server).await;
    let has = |source: &str, text: &str| {
        server.iter().any(|e| e.s == source && e.m.as_deref().is_some_and(|m| m.contains(text)))
    };
    assert!(has("stdout", "Server started."));
    assert!(has("command", "hello log"));
    assert!(has("stdout", "echo: hello log"));
    assert!(has("engine", "종료"));
    assert!(server.windows(2).all(|w| w[0].t < w[1].t));

    let admin = read(&reopened, &f.id, LogKind::Admin).await;
    let actions: Vec<&str> = admin.iter().map(|e| e.s.as_str()).collect();
    assert_eq!(actions, ["server.start", "console.command", "player.allowlist", "server.stop"]);
    assert!(admin.iter().all(|e| e.by.as_deref() == Some("local")));
    assert_eq!(admin[1].d.as_ref().unwrap()["command"], "hello log");
    assert_eq!(admin[2].d.as_ref().unwrap()["name"], "Steve");
}

#[tokio::test]
async fn deleting_a_server_with_open_logs_works_and_is_recorded() {
    let f = fixture();
    let who = Principal::LocalUi;
    f.engine.start_instance(&who, &f.id).unwrap();
    wait_status(&f.engine, &f.id, InstanceStatus::Running).await;
    f.engine.stop_instance(&who, &f.id).unwrap();
    wait_status(&f.engine, &f.id, InstanceStatus::Stopped).await;
    assert!(!read(&f.engine, &f.id, LogKind::Server).await.is_empty());

    let dir = f.engine.instance_dir(&f.id);
    let req = DeleteInstance { confirm_name: "logs".into(), keep_world: false };
    f.engine.delete_instance(&who, &f.id, req).await.unwrap();
    assert!(!dir.exists());
    f.engine.shutdown().await;

    let admin_dir = f.root.logs_dir().join("admin");
    let text: String = std::fs::read_dir(admin_dir)
        .unwrap()
        .flatten()
        .map(|e| std::fs::read_to_string(e.path()).unwrap())
        .collect();
    assert!(text.contains("instance.delete"));
    assert!(text.contains(f.id.as_str()));
}

#[tokio::test]
async fn reading_logs_needs_permission() {
    let f = fixture();
    let agent = Principal::Agent { token_id: "t".into() };
    let req = ReadLogs::of(LogKind::Server);
    assert!(f.engine.read_logs(&agent, &f.id, req.clone()).await.is_err());
    assert!(f.engine.read_logs(&Principal::LocalUi, &InstanceId::generate(), req).await.is_err());
    assert!(read(&f.engine, &f.id, LogKind::Admin).await.is_empty());
}

#[tokio::test]
async fn live_log_lines_go_only_to_watchers_and_search_finds_them() {
    let f = fixture();
    let who = Principal::LocalUi;
    let mut events = f.engine.subscribe();
    let guard = f.engine.watch_instance_logs(&who, &f.id).unwrap();
    f.engine.start_instance(&who, &f.id).unwrap();
    wait_status(&f.engine, &f.id, InstanceStatus::Running).await;
    f.engine.send_command(&who, &f.id, "find Me Here").unwrap();
    let end = tokio::time::Instant::now() + WAIT;
    let mut seen_server = false;
    let mut seen_admin = false;
    while !(seen_server && seen_admin) {
        assert!(tokio::time::Instant::now() < end, "live log lines did not arrive");
        if let Ok(Ok(EngineEvent::Log { instance_id, kind, entry })) =
            tokio::time::timeout(Duration::from_millis(200), events.recv()).await
        {
            assert_eq!(instance_id, f.id);
            seen_server |= kind == LogKind::Server && entry.m.as_deref() == Some("echo: find Me Here");
            seen_admin |= kind == LogKind::Admin && entry.s == "console.command";
        }
    }
    drop(guard);
    f.engine.send_command(&who, &f.id, "nobody watches").unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    while let Ok(ev) = events.try_recv() {
        if let EngineEvent::Log { entry, .. } = ev {
            assert_ne!(entry.m.as_deref(), Some("echo: nobody watches"), "no one is watching");
        }
    }

    // 대소문자 없이 검색하고 종류로 거른다
    let search = ReadLogs { q: Some("FIND me".into()), ..ReadLogs::of(LogKind::Server) };
    let page = f.engine.read_logs(&who, &f.id, search).await.unwrap();
    let found: Vec<&str> = page.entries.iter().map(|e| e.s.as_str()).collect();
    assert_eq!(found, ["command", "stdout"]);
    let only_commands = ReadLogs { q: Some("find".into()), action: Some("command".into()), ..ReadLogs::of(LogKind::Server) };
    assert_eq!(f.engine.read_logs(&who, &f.id, only_commands).await.unwrap().entries.len(), 1);
    f.engine.stop_instance(&who, &f.id).unwrap();
    wait_status(&f.engine, &f.id, InstanceStatus::Stopped).await;
}

#[tokio::test]
async fn export_ticket_is_single_use_and_needs_admin() {
    let f = fixture();
    let who = Principal::LocalUi;
    f.engine.start_instance(&who, &f.id).unwrap();
    wait_status(&f.engine, &f.id, InstanceStatus::Running).await;
    f.engine.send_command(&who, &f.id, "export me").unwrap();
    f.engine.stop_instance(&who, &f.id).unwrap();
    wait_status(&f.engine, &f.id, InstanceStatus::Stopped).await;

    let req = |format: ExportFormat| ExportLogs {
        filter: ReadLogs { q: Some("export me".into()), ..ReadLogs::of(LogKind::Server) },
        format,
        offset_minutes: 540,
    };
    let agent = Principal::Agent { token_id: "t".into() };
    assert!(f.engine.prepare_log_export(&agent, &f.id, req(ExportFormat::Text)).is_err());

    let ticket = f.engine.prepare_log_export(&who, &f.id, req(ExportFormat::Text)).unwrap();
    assert!(ticket.file_name.starts_with("dse-server-") && ticket.file_name.ends_with(".txt"));
    let mut download = f.engine.take_log_export(&ticket.ticket).unwrap().expect("ticket works once");
    assert!(f.engine.take_log_export(&ticket.ticket).unwrap().is_none(), "ticket is single use");
    let mut text = Vec::new();
    while let Some(chunk) = download.chunks.recv().await {
        text.extend(chunk.unwrap());
    }
    let text = String::from_utf8(text).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].starts_with("# ") && lines[0].contains("UTC+09:00"));
    assert_eq!(lines.len(), 3, "{text}");
    assert!(lines[1].ends_with("[command] export me"));
    assert!(lines[2].ends_with("[stdout] echo: export me"));

    let ticket = f.engine.prepare_log_export(&who, &f.id, req(ExportFormat::Jsonl)).unwrap();
    let mut download = f.engine.take_log_export(&ticket.ticket).unwrap().unwrap();
    let mut body = Vec::new();
    while let Some(chunk) = download.chunks.recv().await {
        body.extend(chunk.unwrap());
    }
    let parsed: Vec<LogEntry> =
        String::from_utf8(body).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(parsed.len(), 2);
    assert!(f.engine.take_log_export("not-a-ticket").unwrap().is_none());

    let admin = read(&f.engine, &f.id, LogKind::Admin).await;
    assert_eq!(admin.iter().filter(|e| e.s == "logs.export").count(), 2);
}
