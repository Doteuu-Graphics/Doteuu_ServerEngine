//! 내구 로그 통합 테스트: 실제 프로세스 출력과 엔진 작업이 재시작 뒤에도 남는지 확인한다.

use std::{sync::Arc, time::Duration};

use dse_core::{
    DataRoot, DataRootMode, DeleteInstance, Engine, InstanceId, InstanceStatus, Principal, ReadLogs,
    SetAllowlisted,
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
    let req = ReadLogs { kind, before: None, limit: Some(500) };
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
    let req = ReadLogs { kind: LogKind::Server, before: None, limit: None };
    assert!(f.engine.read_logs(&agent, &f.id, req).await.is_err());
    assert!(f.engine.read_logs(&Principal::LocalUi, &InstanceId::generate(), req).await.is_err());
    assert!(read(&f.engine, &f.id, LogKind::Admin).await.is_empty());
}
