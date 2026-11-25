//! 로컬 백업 통합 테스트 (M3-1): 실행 중 백업(save hold/query/resume), 정지 상태 백업, 공식 파일 빼기, 잠금

use std::{io::Read, path::PathBuf, sync::Arc, time::Duration};

use dse_core::{
    CoreError, CreateBackup, DataRoot, DataRootMode, Engine, InstanceId, InstanceStatus, Principal,
    backup::{BackupMode, ServerSoftware, verify_archive},
    instance::{Channel, INSTANCE_FILE, InstanceManifest, SERVER_DIR, ServerKind, Source, SourceType},
    provision::bedrock::BedrockPlatform,
    task::{TaskInfo, TaskState},
};

const WAIT: Duration = Duration::from_secs(20);
const WORLD: &str = "Test World";

struct Fixture {
    _tmp: tempfile::TempDir,
    root: DataRoot,
    engine: Arc<Engine>,
    id: InstanceId,
    server: PathBuf,
}

/// 공식 zip 캐시에는 가짜 서버 실행 파일과 기본 팩 하나가 들어 있다
fn fixture(world_bytes: usize) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
    root.ensure_layout().unwrap();
    let manifest = InstanceManifest::new(
        "백업 서버",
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
    let world = server.join("worlds").join(WORLD);
    std::fs::create_dir_all(world.join("db")).unwrap();
    std::fs::create_dir_all(server.join("behavior_packs/vanilla")).unwrap();
    std::fs::create_dir_all(dir.join("logs/server")).unwrap();
    manifest.save(&dir.join(INSTANCE_FILE)).unwrap();
    std::fs::write(server.join("server.properties"), format!("level-name={WORLD}\r\n")).unwrap();
    std::fs::write(server.join("behavior_packs/vanilla/manifest.json"), b"{\"official\":true}").unwrap();
    std::fs::write(world.join("db/000005.ldb"), vec![7u8; world_bytes]).unwrap();
    std::fs::write(world.join("db/000022.log"), b"log before hold").unwrap();
    std::fs::write(world.join("db/LOCK"), b"").unwrap();
    std::fs::write(world.join("level.dat"), b"level data").unwrap();
    std::fs::write(world.join("world_behavior_packs.json"), b"[]").unwrap();
    std::fs::write(dir.join("logs/server/1.log"), b"a log line\n").unwrap();
    let platform = BedrockPlatform::current().unwrap();
    let exe = std::fs::read(env!("CARGO_BIN_EXE_dse-fake-server")).unwrap();
    std::fs::write(server.join(platform.executable()), &exe).unwrap();

    let zip_path = root.downloads_dir().join(format!("bedrock-server-{}-1.0.0.zip", platform.slug()));
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    zip.start_file(platform.executable(), opts).unwrap();
    std::io::Write::write_all(&mut zip, &exe).unwrap();
    zip.start_file("behavior_packs/vanilla/manifest.json", opts).unwrap();
    std::io::Write::write_all(&mut zip, b"{\"official\":true}").unwrap();
    zip.start_file("server.properties", opts).unwrap();
    std::io::Write::write_all(&mut zip, b"level-name=Bedrock level\r\n").unwrap();
    zip.finish().unwrap();

    let id = manifest.id.clone();
    Fixture {
        engine: Arc::new(Engine::open(root.clone()).unwrap()),
        root,
        _tmp: tmp,
        id,
        server,
    }
}

impl Fixture {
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

    fn backup(&self, include_server_software: bool) -> Result<TaskInfo, CoreError> {
        self.engine
            .create_backup(&Principal::LocalUi, &self.id, CreateBackup { include_server_software })
    }

    async fn finish(&self, task: &TaskInfo) -> TaskInfo {
        let end = tokio::time::Instant::now() + WAIT;
        loop {
            let now = self.engine.get_task(&Principal::LocalUi, &task.id).unwrap();
            if now.state != TaskState::Running {
                return now;
            }
            assert!(tokio::time::Instant::now() < end, "backup did not finish");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn archive(&self, name: &str) -> PathBuf {
        self.root.backups_dir().join(self.id.as_str()).join(name)
    }

    fn entry(&self, name: &str, entry: &str) -> Option<Vec<u8>> {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(self.archive(name)).unwrap()).unwrap();
        let mut file = zip.by_name(entry).ok()?;
        let mut data = Vec::new();
        file.read_to_end(&mut data).unwrap();
        Some(data)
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
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_backup_copies_only_what_the_server_reported() {
    let f = fixture(64 * 1024);
    f.start().await;

    let task = f.backup(false).unwrap();
    // 같은 서버에 두 번째 백업은 거부한다
    assert!(matches!(f.backup(false), Err(CoreError::Conflict(_))));
    let done = f.finish(&task).await;
    assert_eq!(done.state, TaskState::Succeeded, "{:?}", done.error);
    let name = done.detail.clone().unwrap();

    let list = f.engine.list_backups(&Principal::LocalUi, &f.id).await.unwrap();
    assert_eq!(list.backups.len(), 1);
    assert!(list.can_exclude_software);
    assert!(list.running_task.is_none());
    let entry = &list.backups[0];
    assert_eq!(entry.name, name);
    assert_eq!(entry.mode, BackupMode::Live);
    assert_eq!(entry.server_software, ServerSoftware::Excluded);
    assert_eq!(entry.world.as_deref(), Some(WORLD));
    assert!(entry.paused_ms.is_some());

    // save query가 알려 준 길이까지만 (그 뒤에 쓴 내용은 없다)
    let log = f.entry(&name, &format!("server/worlds/{WORLD}/db/000022.log")).unwrap();
    assert_eq!(log, b"log before hold");
    let live = std::fs::read(f.server.join(format!("worlds/{WORLD}/db/000022.log"))).unwrap();
    assert!(live.ends_with(b"written after save query"));
    assert_eq!(f.entry(&name, &format!("server/worlds/{WORLD}/level.dat")).unwrap(), b"level data");
    assert!(f.entry(&name, &format!("server/worlds/{WORLD}/world_behavior_packs.json")).is_some());
    assert!(f.entry(&name, &format!("server/worlds/{WORLD}/db/LOCK")).is_none());
    // 공식 파일은 빠지고, 바꾼 설정·로그·엔진 정보는 들어 있다
    let exe = BedrockPlatform::current().unwrap().executable();
    assert!(f.entry(&name, &format!("server/{exe}")).is_none());
    assert!(f.entry(&name, "server/behavior_packs/vanilla/manifest.json").is_none());
    assert!(f.entry(&name, "server/server.properties").is_some());
    assert!(f.entry(&name, "logs/server/1.log").is_some());
    assert!(f.entry(&name, INSTANCE_FILE).is_some());
    verify_archive(&f.archive(&name), &mut |_| {}).unwrap();

    // 저장을 멈춘 줄은 콘솔에 남기지 않고 엔진 안내만 남긴다
    let console = f.console();
    assert!(!console.iter().any(|l| l.contains("Saving...") || l.contains("Data saved") || l.contains(".ldb:")));
    assert!(console.iter().any(|l| l.contains("백업을 마쳤습니다")));

    // 저장이 재개됐으므로 다시 백업할 수 있다. 이번에는 서버 프로그램까지 넣는다.
    let again = f.finish(&f.backup(true).unwrap()).await;
    assert_eq!(again.state, TaskState::Succeeded, "{:?}", again.error);
    let full = again.detail.unwrap();
    assert_ne!(full, name);
    assert!(f.entry(&full, &format!("server/{exe}")).is_some());
    let list = f.engine.list_backups(&Principal::LocalUi, &f.id).await.unwrap();
    assert_eq!(list.backups[0].server_software, ServerSoftware::Included);
    // 임시 파일은 남지 않는다
    let leftovers: Vec<_> = std::fs::read_dir(f.archive(""))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
        .collect();
    assert!(leftovers.is_empty());

    f.engine.stop_instance(&Principal::LocalUi, &f.id).unwrap();
    f.wait_status(InstanceStatus::Stopped).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopped_backup_blocks_start_and_delete_until_done() {
    let f = fixture(48 * 1024 * 1024);
    let task = f.backup(false).unwrap();
    let start = f.engine.start_instance(&Principal::LocalUi, &f.id);
    assert!(matches!(start, Err(CoreError::Conflict(_))), "{start:?}");
    let delete = f
        .engine
        .delete_instance(
            &Principal::LocalUi,
            &f.id,
            dse_core::DeleteInstance { confirm_name: "백업 서버".into(), keep_world: false },
        )
        .await;
    assert!(matches!(delete, Err(CoreError::Conflict(_))), "{delete:?}");

    let done = f.finish(&task).await;
    assert_eq!(done.state, TaskState::Succeeded, "{:?}", done.error);
    let name = done.detail.unwrap();
    let list = f.engine.list_backups(&Principal::LocalUi, &f.id).await.unwrap();
    assert_eq!(list.backups[0].mode, BackupMode::Stopped);
    // 정지 상태에서는 db 폴더를 통째로 넣는다
    assert!(f.entry(&name, &format!("server/worlds/{WORLD}/db/LOCK")).is_some());

    // 끝나면 다시 시작할 수 있다
    f.start().await;
    f.engine.stop_instance(&Principal::LocalUi, &f.id).unwrap();
    f.wait_status(InstanceStatus::Stopped).await;

    // 삭제: 이름 검사 → 지움
    let bad = f.engine.delete_backup(&Principal::LocalUi, &f.id, "../instance.toml").await;
    assert!(matches!(bad, Err(CoreError::InvalidInput(_))));
    f.engine.delete_backup(&Principal::LocalUi, &f.id, &name).await.unwrap();
    assert!(f.engine.list_backups(&Principal::LocalUi, &f.id).await.unwrap().backups.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backups_need_the_right_access() {
    let f = fixture(1024);
    let agent = Principal::Agent { token_id: "t".into() };
    assert!(matches!(
        f.engine.create_backup(&agent, &f.id, CreateBackup::default()),
        Err(CoreError::PermissionDenied)
    ));
    assert!(matches!(
        f.engine.delete_backup(&agent, &f.id, "x.dsebak").await,
        Err(CoreError::PermissionDenied)
    ));
    assert!(matches!(
        f.engine.open_backup_folder(&Principal::LocalUi, &f.id),
        Err(CoreError::Unsupported(_))
    ));
}
