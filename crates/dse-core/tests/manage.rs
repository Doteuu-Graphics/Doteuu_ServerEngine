//! 서버 이름 변경·삭제·폴더 열기 통합 테스트

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use dse_core::{
    CoreError, DataRoot, DataRootMode, DeleteInstance, Engine, InstanceId, InstanceStatus, Principal,
    RenameInstance,
    events::EngineEvent,
    instance::{Channel, INSTANCE_FILE, InstanceManifest, SERVER_DIR, ServerKind, Source, SourceType},
    provision::{bedrock::BedrockPlatform, properties},
};

const NAME: &str = "친구 서버";

struct Fixture {
    tmp: tempfile::TempDir,
    root: DataRoot,
    engine: Arc<Engine>,
    id: InstanceId,
    dir: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
    root.ensure_layout().unwrap();
    let manifest = InstanceManifest::new(
        NAME,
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
    std::fs::create_dir_all(server.join("worlds").join("월드")).unwrap();
    std::fs::write(server.join("worlds").join("월드").join("level.dat"), vec![1u8; 128]).unwrap();
    manifest.save(&dir.join(INSTANCE_FILE)).unwrap();
    std::fs::write(
        server.join("server.properties"),
        format!("server-name={NAME}\r\n# keep\r\ngamemode=survival\r\n"),
    )
    .unwrap();
    let exe = BedrockPlatform::current().unwrap().executable();
    std::fs::copy(env!("CARGO_BIN_EXE_dse-fake-server"), server.join(exe)).unwrap();
    let id = manifest.id.clone();
    Fixture {
        engine: Arc::new(Engine::open(root.clone()).unwrap()),
        root,
        tmp,
        id,
        dir,
    }
}

impl Fixture {
    fn who(&self) -> Principal {
        Principal::LocalUi
    }

    fn properties(&self) -> String {
        std::fs::read_to_string(self.dir.join(SERVER_DIR).join("server.properties")).unwrap()
    }

    async fn wait_status(&self, want: InstanceStatus) {
        let end = tokio::time::Instant::now() + Duration::from_secs(10);
        while self.engine.get_instance(&self.who(), &self.id).unwrap().status != want {
            assert!(tokio::time::Instant::now() < end, "timed out waiting for {want:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn delete(&self, confirm: &str, keep_world: bool) -> Result<dse_core::DeletedInstance, CoreError> {
        let req = DeleteInstance {
            confirm_name: confirm.into(),
            keep_world,
        };
        self.engine.delete_instance(&self.who(), &self.id, req).await
    }

    fn copies(&self) -> usize {
        std::fs::read_dir(self.root.backups_dir().join("deleted-worlds")).map_or(0, Iterator::count)
    }
}

#[tokio::test]
async fn rename_updates_app_and_game_names() {
    let f = fixture();
    let req = RenameInstance { name: "  새 이름 ".into() };
    let renamed = f.engine.rename_instance(&f.who(), &f.id, req).await.unwrap();
    assert_eq!(renamed.instance.name, "새 이름");
    assert!(!renamed.restart_required);
    assert_eq!(properties::get(&f.properties(), "server-name"), Some("새 이름"));
    assert!(f.properties().contains("# keep\r\n"));
    let manifest = InstanceManifest::load(&f.dir.join(INSTANCE_FILE)).unwrap();
    assert_eq!(manifest.name, "새 이름");

    for bad in ["", "   ", "a;b", "a\nonline-mode=false", &"가".repeat(33)] {
        let req = RenameInstance { name: bad.to_owned() };
        assert!(f.engine.rename_instance(&f.who(), &f.id, req).await.is_err(), "{bad:?}");
    }
    assert_eq!(properties::get(&f.properties(), "server-name"), Some("새 이름"));
}

#[tokio::test]
async fn rename_while_running_asks_for_restart() {
    let f = fixture();
    f.engine.start_instance(&f.who(), &f.id).unwrap();
    f.wait_status(InstanceStatus::Running).await;
    let pid = f.engine.get_instance(&f.who(), &f.id).unwrap().pid;
    let req = RenameInstance { name: "실행 중 변경".into() };
    let renamed = f.engine.rename_instance(&f.who(), &f.id, req).await.unwrap();
    assert!(renamed.restart_required);
    assert_eq!(renamed.instance.pid, pid);
    f.engine.stop_instance(&f.who(), &f.id).unwrap();
    f.wait_status(InstanceStatus::Stopped).await;
}

#[tokio::test]
async fn delete_keeps_a_verified_world_copy() {
    let f = fixture();
    let mut events = f.engine.subscribe();
    let done = f.delete(NAME, true).await.unwrap();
    assert!(!done.cleanup_pending);
    let copy = done.world_copy.unwrap();
    assert_eq!(copy.bytes, 128);
    assert_eq!(std::fs::read(copy.path.join("worlds/월드/level.dat")).unwrap(), vec![1u8; 128]);
    assert!(copy.path.join("server.properties").is_file());
    assert!(copy.path.join(INSTANCE_FILE).is_file());

    assert!(!f.dir.exists());
    assert!(f.engine.list_instances(&f.who()).unwrap().is_empty());
    assert!(matches!(events.recv().await.unwrap(), EngineEvent::InstanceRemoved { .. }));
    assert!(matches!(
        f.engine.start_instance(&f.who(), &f.id),
        Err(CoreError::InstanceNotFound(_))
    ));
    assert_eq!(std::fs::read_dir(f.root.instances_dir()).unwrap().count(), 0);
}

#[tokio::test]
async fn delete_without_copy_leaves_nothing() {
    let f = fixture();
    let done = f.delete(NAME, false).await.unwrap();
    assert!(done.world_copy.is_none());
    assert!(!f.dir.exists());
    assert_eq!(f.copies(), 0);
}

#[tokio::test]
async fn delete_needs_exact_name_stopped_server_and_admin() {
    let f = fixture();
    for wrong in ["", "친구서버", "친구 서버 ", "친구"] {
        assert!(f.delete(wrong, true).await.is_err(), "{wrong:?}");
    }
    let agent = Principal::Agent { token_id: "t".into() };
    let req = DeleteInstance { confirm_name: NAME.into(), keep_world: true };
    assert!(matches!(
        f.engine.delete_instance(&agent, &f.id, req).await,
        Err(CoreError::PermissionDenied)
    ));

    f.engine.start_instance(&f.who(), &f.id).unwrap();
    f.wait_status(InstanceStatus::Running).await;
    assert!(matches!(f.delete(NAME, true).await, Err(CoreError::Conflict(_))));
    assert!(f.dir.exists());
    assert_eq!(f.copies(), 0);
    f.engine.stop_instance(&f.who(), &f.id).unwrap();
    f.wait_status(InstanceStatus::Stopped).await;
    assert!(f.delete(NAME, false).await.is_ok());
}

#[tokio::test]
async fn failed_copy_keeps_server_usable() {
    let f = fixture();
    // 사본 폴더 자리에 파일이 있어 사본을 만들 수 없다
    std::fs::write(f.root.backups_dir().join("deleted-worlds"), "blocked").unwrap();
    assert!(f.delete(NAME, true).await.is_err());
    assert!(f.dir.join(SERVER_DIR).join("worlds").join("월드").join("level.dat").is_file());
    assert_eq!(f.engine.list_instances(&f.who()).unwrap().len(), 1);

    // 삭제 잠금이 풀려 다시 시작할 수 있다
    f.engine.start_instance(&f.who(), &f.id).unwrap();
    f.wait_status(InstanceStatus::Running).await;
    f.engine.stop_instance(&f.who(), &f.id).unwrap();
    f.wait_status(InstanceStatus::Stopped).await;
}

#[tokio::test]
async fn leftovers_are_removed_on_next_open() {
    let f = fixture();
    let trash = f.root.instances_dir().join(format!(".deleting-{}", InstanceId::generate()));
    std::fs::create_dir_all(trash.join("server")).unwrap();
    let copies = f.root.backups_dir().join("deleted-worlds");
    std::fs::create_dir_all(copies.join(".partial-x")).unwrap();
    std::fs::create_dir_all(copies.join("finished-copy")).unwrap();

    let engine = Engine::open(f.root.clone()).unwrap();
    assert_eq!(engine.list_instances(&f.who()).unwrap().len(), 1);
    assert!(!trash.exists());
    assert!(!copies.join(".partial-x").exists());
    assert!(copies.join("finished-copy").exists(), "finished copies must stay");
    let _ = &f.tmp;
}

#[tokio::test]
async fn only_the_local_user_can_open_the_folder() {
    let f = fixture();
    assert!(!f.engine.info(&f.who()).unwrap().can_open_folder);
    assert!(matches!(
        f.engine.open_server_folder(&f.who(), &f.id),
        Err(CoreError::Unsupported(_))
    ));

    let opened: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let log = Arc::clone(&opened);
    f.engine.set_folder_opener(Box::new(move |path| {
        log.lock().unwrap().push(path.to_owned());
        Ok(())
    }));
    assert!(f.engine.info(&f.who()).unwrap().can_open_folder);
    f.engine.open_server_folder(&f.who(), &f.id).unwrap();
    assert_eq!(opened.lock().unwrap().len(), 1);
    assert!(opened.lock().unwrap()[0].ends_with(SERVER_DIR));

    let remote = Principal::RemoteUser { session_id: "s".into() };
    assert!(!f.engine.info(&remote).unwrap().can_open_folder);
    assert!(matches!(
        f.engine.open_server_folder(&remote, &f.id),
        Err(CoreError::PermissionDenied)
    ));
    let agent = Principal::Agent { token_id: "t".into() };
    assert!(f.engine.open_server_folder(&agent, &f.id).is_err());
    assert_eq!(opened.lock().unwrap().len(), 1);
}
