//! 자동 재시작의 엔진 서비스 테스트: 설정 저장, 권한, 콘솔 stop, 엔진 종료

use std::{sync::Arc, time::Duration};

use dse_core::{
    DataRoot, DataRootMode, Engine, InstanceId, InstanceStatus, Principal, RunSettings,
    instance::{Channel, INSTANCE_FILE, InstanceManifest, SERVER_DIR, ServerKind, Source, SourceType},
    provision::bedrock::BedrockPlatform,
    runtime::recovery::RecoveryState,
};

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
    std::fs::write(server.join("server.properties"), "server-name=test\r\n").unwrap();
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

impl Fixture {
    async fn wait_status(&self, want: InstanceStatus) {
        let end = tokio::time::Instant::now() + Duration::from_secs(10);
        while self.engine.get_instance(&Principal::LocalUi, &self.id).unwrap().status != want {
            assert!(tokio::time::Instant::now() < end, "timed out waiting for {want:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn crash(&self) {
        self.engine.start_instance(&Principal::LocalUi, &self.id).unwrap();
        self.wait_status(InstanceStatus::Running).await;
        self.engine.send_command(&Principal::LocalUi, &self.id, "crash").unwrap();
        self.wait_status(InstanceStatus::Crashed).await;
    }
}

#[tokio::test]
async fn settings_are_saved_validated_and_protected() {
    let f = fixture();
    let who = Principal::LocalUi;
    assert_eq!(
        f.engine.run_settings(&who, &f.id).unwrap(),
        RunSettings { restart_on_crash: true, max_restarts: 3 }
    );

    let next = RunSettings { restart_on_crash: false, max_restarts: 5 };
    f.engine.update_run_settings(&who, &f.id, next).unwrap();
    let path = f.root.instances_dir().join(f.id.as_str()).join(INSTANCE_FILE);
    let saved = InstanceManifest::load(&path).unwrap();
    assert!(!saved.run.restart_on_crash);
    assert_eq!(saved.run.max_restarts, 5);

    for max_restarts in [0, 11] {
        let bad = RunSettings { restart_on_crash: true, max_restarts };
        assert!(f.engine.update_run_settings(&who, &f.id, bad).is_err());
    }
    let agent = Principal::Agent { token_id: "t".into() };
    assert!(f.engine.run_settings(&agent, &f.id).is_err());
    assert!(f.engine.update_run_settings(&agent, &f.id, next).is_err());
    assert!(f.engine.cancel_recovery(&agent, &f.id).is_err());
}

#[tokio::test]
async fn typed_stop_is_a_user_stop() {
    let f = fixture();
    let who = Principal::LocalUi;
    for typed in ["stop", " STOP ", "/stop"] {
        f.engine.start_instance(&who, &f.id).unwrap();
        f.wait_status(InstanceStatus::Running).await;
        f.engine.send_command(&who, &f.id, typed).unwrap();
        f.wait_status(InstanceStatus::Stopped).await;
        assert!(f.engine.get_instance(&who, &f.id).unwrap().recovery.is_none(), "{typed:?}");
    }
}

#[tokio::test]
async fn crash_is_reported_and_can_be_cancelled() {
    let f = fixture();
    let who = Principal::LocalUi;
    f.crash().await;
    let waiting = f.engine.get_instance(&who, &f.id).unwrap().recovery.unwrap();
    assert_eq!(waiting.state, RecoveryState::Waiting);
    assert_eq!((waiting.attempt, waiting.max_attempts), (1, 3));
    assert!(waiting.retry_at.is_some());

    f.engine.cancel_recovery(&who, &f.id).unwrap();
    assert!(f.engine.get_instance(&who, &f.id).unwrap().recovery.is_none());
}

#[tokio::test]
async fn disabled_setting_does_not_restart() {
    let f = fixture();
    let who = Principal::LocalUi;
    let off = RunSettings { restart_on_crash: false, max_restarts: 3 };
    f.engine.update_run_settings(&who, &f.id, off).unwrap();
    f.crash().await;
    assert!(f.engine.get_instance(&who, &f.id).unwrap().recovery.is_none());
}

#[tokio::test]
async fn engine_shutdown_cancels_waiting_restart() {
    let f = fixture();
    let who = Principal::LocalUi;
    f.crash().await;
    assert!(f.engine.get_instance(&who, &f.id).unwrap().recovery.is_some());
    f.engine.shutdown().await;
    let after = f.engine.get_instance(&who, &f.id).unwrap();
    assert!(after.recovery.is_none());
    assert_eq!(after.status, InstanceStatus::Crashed);
}
