//! 로컬 백업 통합 테스트 (M3-1): 실행 중 백업(save hold/query/resume), 정지 상태 백업, 공식 파일 빼기, 잠금

use std::{io::Read, path::PathBuf, sync::Arc, time::Duration};

use dse_core::{
    CoreError, CreateBackup, DataRoot, DataRootMode, Engine, InstanceId, InstanceStatus, Principal,
    RestoreBackup, RestoreTarget,
    backup::{BackupMode, BackupReason, ServerSoftware, verify_archive},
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
            software: None,
            build: None,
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

impl Fixture {
    async fn backup_done(&self) -> String {
        let done = self.finish(&self.backup(false).unwrap()).await;
        assert_eq!(done.state, TaskState::Succeeded, "{:?}", done.error);
        done.detail.unwrap()
    }

    fn restore(&self, name: &str, target: RestoreTarget) -> Result<TaskInfo, CoreError> {
        self.engine.restore_backup(
            &Principal::LocalUi,
            &self.id,
            name,
            RestoreBackup { target, name: None, accept_eula: true, restore_database: false },
        )
    }

    fn world_file(&self, rel: &str) -> PathBuf {
        self.server.join("worlds").join(WORLD).join(rel)
    }
}

/// 덮어쓰기: 현재 상태를 먼저 백업하고, 월드·이름·설정·로그를 백업 시점으로 되돌린다. 포트는 지금 것을 유지한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overwrite_restore_round_trips_and_keeps_a_safety_backup() {
    let f = fixture(64 * 1024);
    let name = f.backup_done().await;
    let props = f.server.join("server.properties");
    std::fs::write(&props, format!("level-name={WORLD}\r\nserver-port=19400\r\n")).unwrap();

    // 백업 뒤에 바뀐 것들
    std::fs::write(f.world_file("level.dat"), b"changed level").unwrap();
    std::fs::remove_file(f.world_file("db/000005.ldb")).unwrap();
    std::fs::write(f.world_file("db/000099.ldb"), b"new file").unwrap();
    std::fs::write(f.server.parent().unwrap().join("logs/server/1.log"), b"rewritten\n").unwrap();
    f.engine
        .rename_instance(&Principal::LocalUi, &f.id, dse_core::RenameInstance { name: "바뀐 이름".into() })
        .await
        .unwrap();

    // 실행 중에는 덮어쓸 수 없다
    f.start().await;
    assert!(matches!(f.restore(&name, RestoreTarget::Overwrite), Err(CoreError::Conflict(_))));
    f.engine.stop_instance(&Principal::LocalUi, &f.id).unwrap();
    f.wait_status(InstanceStatus::Stopped).await;

    let done = f.finish(&f.restore(&name, RestoreTarget::Overwrite).unwrap()).await;
    assert_eq!(done.state, TaskState::Succeeded, "{:?}", done.error);
    let safety = done.detail.unwrap();

    assert_eq!(std::fs::read(f.world_file("level.dat")).unwrap(), b"level data");
    assert_eq!(std::fs::read(f.world_file("db/000005.ldb")).unwrap().len(), 64 * 1024);
    assert!(!f.world_file("db/000099.ldb").exists());
    let log = std::fs::read(f.server.parent().unwrap().join("logs/server/1.log")).unwrap();
    assert!(log.starts_with(b"a log line"));
    assert_eq!(f.engine.get_instance(&Principal::LocalUi, &f.id).unwrap().name, "백업 서버");
    // 공식 파일은 캐시의 zip에서 다시 채운다
    let exe = BedrockPlatform::current().unwrap().executable();
    assert!(f.server.join(exe).is_file());
    assert!(f.server.join("behavior_packs/vanilla/manifest.json").is_file());
    // 포트는 지금 기기의 설정을 유지한다
    let text = std::fs::read_to_string(&props).unwrap();
    assert!(text.contains("server-port=19400"), "{text}");
    // 임시 폴더가 남지 않는다
    let leftovers: Vec<_> = std::fs::read_dir(f.root.instances_dir())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");

    // 복원 전 상태가 자동 백업으로 남는다
    let list = f.engine.list_backups(&Principal::LocalUi, &f.id).await.unwrap();
    assert_eq!(list.backups.len(), 2);
    let auto = list.backups.iter().find(|b| b.name == safety).unwrap();
    assert_eq!(auto.reason, BackupReason::BeforeRestore);
    let mut zip = zip::ZipArchive::new(std::fs::File::open(f.archive(&safety)).unwrap()).unwrap();
    let mut level = Vec::new();
    zip.by_name(&format!("server/worlds/{WORLD}/level.dat")).unwrap().read_to_end(&mut level).unwrap();
    assert_eq!(level, b"changed level");

    // 복원한 서버를 다시 켤 수 있다
    f.start().await;
    f.engine.stop_instance(&Principal::LocalUi, &f.id).unwrap();
    f.wait_status(InstanceStatus::Stopped).await;
}

/// 새 서버로 복원: 새 ID·새 이름·같은 기기 전용 포트, 원래 서버는 그대로
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_as_new_server_leaves_the_original_alone() {
    let f = fixture(32 * 1024);
    let name = f.backup_done().await;

    // 사람의 EULA 동의가 필요하고, 에이전트는 할 수 없다
    let no_eula = RestoreBackup { target: RestoreTarget::NewServer, name: None, accept_eula: false, restore_database: false };
    assert!(matches!(
        f.engine.restore_backup(&Principal::LocalUi, &f.id, &name, no_eula),
        Err(CoreError::InvalidInput(_))
    ));
    let agent = Principal::Agent { token_id: "t".into() };
    let req = RestoreBackup { target: RestoreTarget::NewServer, name: None, accept_eula: true, restore_database: false };
    assert!(matches!(
        f.engine.restore_backup(&agent, &f.id, &name, req),
        Err(CoreError::PermissionDenied)
    ));
    assert!(matches!(f.restore("../x.dsebak", RestoreTarget::NewServer), Err(CoreError::InvalidInput(_))));

    let done = f.finish(&f.restore(&name, RestoreTarget::NewServer).unwrap()).await;
    assert_eq!(done.state, TaskState::Succeeded, "{:?}", done.error);
    let new_id = done.instance_id.unwrap();
    assert_ne!(new_id, f.id);

    let created = f.engine.get_instance(&Principal::LocalUi, &new_id).unwrap();
    assert_eq!(created.name, "백업 서버 복원");
    let dir = f.root.instances_dir().join(new_id.as_str());
    let manifest = InstanceManifest::load(&dir.join(INSTANCE_FILE)).unwrap();
    assert_eq!(manifest.id, new_id);
    assert!(manifest.eula.is_some_and(|e| e.accepted));
    assert!(manifest.discord.is_empty());
    let world = dir.join(SERVER_DIR).join("worlds").join(WORLD);
    assert_eq!(std::fs::read(world.join("level.dat")).unwrap(), b"level data");
    let props = std::fs::read_to_string(dir.join(SERVER_DIR).join("server.properties")).unwrap();
    assert!(props.contains("server-name=백업 서버 복원"), "{props}");
    let port: u16 = props
        .lines()
        .find_map(|l| l.strip_prefix("server-port="))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let ext = f.engine.external_status(&Principal::LocalUi, &new_id).unwrap();
    assert!(!ext.exposed, "restored server must not be public (port {port})");
    // 원래 서버는 그대로 있고, 두 서버 모두 켤 수 있다
    assert_eq!(f.engine.list_instances(&Principal::LocalUi).unwrap().len(), 2);
    f.engine.start_instance(&Principal::LocalUi, &new_id).unwrap();
    let end = tokio::time::Instant::now() + WAIT;
    while f.engine.get_instance(&Principal::LocalUi, &new_id).unwrap().status != InstanceStatus::Running {
        assert!(tokio::time::Instant::now() < end, "restored server did not start");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    f.engine.stop_instance(&Principal::LocalUi, &new_id).unwrap();
    let end = tokio::time::Instant::now() + WAIT;
    while f.engine.get_instance(&Principal::LocalUi, &new_id).unwrap().status != InstanceStatus::Stopped {
        assert!(tokio::time::Instant::now() < end);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// 덮어쓰다 엔진이 멈춰 원래 폴더만 비켜 둔 채 남았으면, 다음 시작 때 되돌린다
#[test]
fn interrupted_overwrite_is_rolled_back_at_start() {
    let f = fixture(1024);
    let id = f.id.clone();
    let root = f.root.clone();
    drop(f.engine);
    let dir = root.instances_dir().join(id.as_str());
    let aside = root.instances_dir().join(format!(".replaced-{id}"));
    std::fs::rename(&dir, &aside).unwrap();
    std::fs::create_dir_all(root.instances_dir().join(format!(".restoring-{id}/server"))).unwrap();

    let engine = Engine::open(root.clone()).unwrap();
    assert!(engine.get_instance(&Principal::LocalUi, &id).is_ok());
    assert!(dir.join(INSTANCE_FILE).is_file());
    assert!(!aside.exists());
    assert!(!root.instances_dir().join(format!(".restoring-{id}")).exists());
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// 엔진을 닫은 상태에서 백업 정책을 바꿔 쓴다 (시간을 앞당겨 예약이 이미 지난 것처럼 만든다)
fn edit_policy(root: &DataRoot, id: &InstanceId, f: impl FnOnce(&mut dse_core::instance::BackupPolicy)) {
    let path = root.instances_dir().join(id.as_str()).join(INSTANCE_FILE);
    let mut manifest = InstanceManifest::load(&path).unwrap();
    f(&mut manifest.backup);
    manifest.save(&path).unwrap();
}

async fn wait_backups(engine: &Engine, id: &InstanceId, want: impl Fn(&dse_core::BackupList) -> bool) -> dse_core::BackupList {
    let end = tokio::time::Instant::now() + WAIT;
    loop {
        let list = engine.list_backups(&Principal::LocalUi, id).await.unwrap();
        if want(&list) {
            return list;
        }
        assert!(tokio::time::Instant::now() < end, "scheduled backup did not happen: {:?}", list.schedule);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 엔진이 꺼져 있어 놓친 예약은 시작하자마자 한 번 실행하고, 바뀐 것이 없으면 건너뛰며, 오래된 예약 백업만 정리한다
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scheduled_backups_catch_up_skip_and_prune() {
    let f = fixture(16 * 1024);
    // 직접 만든 백업은 보관 정책이 지우지 않는다
    let manual = f.backup_done().await;
    let (root, id) = (f.root.clone(), f.id.clone());
    drop(f.engine);
    let two_hours_ago = now_secs() - 2 * 3600;
    edit_policy(&root, &id, |p| {
        p.schedule = "hourly".into();
        p.every_hours = 1;
        p.keep_last = 1;
        p.since = Some(two_hours_ago);
    });

    // 1. 놓친 예약을 바로 실행
    let engine = Arc::new(Engine::open(root.clone()).unwrap());
    let scheduler = tokio::spawn(Arc::clone(&engine).run_backup_scheduler());
    let list = wait_backups(&engine, &id, |l| l.schedule.last_result.as_deref() == Some("ok")).await;
    let scheduled: Vec<_> = list.backups.iter().filter(|b| b.reason == BackupReason::Scheduled).collect();
    assert_eq!(scheduled.len(), 1);
    let first = scheduled[0].name.clone();
    // 다음 예약은 한 시간 뒤
    let next = dse_core::schedule::parse_utc(list.schedule.next_run_at.as_deref().unwrap()).unwrap();
    assert!(next > now_secs() + 3500, "{:?}", list.schedule);
    scheduler.abort();
    drop(engine);

    // 2. 바뀐 것도 접속한 사람도 없으면 건너뛴다
    edit_policy(&root, &id, |p| p.last_run = Some(two_hours_ago));
    let engine = Arc::new(Engine::open(root.clone()).unwrap());
    let scheduler = tokio::spawn(Arc::clone(&engine).run_backup_scheduler());
    let list = wait_backups(&engine, &id, |l| l.schedule.last_result.as_deref() == Some("skipped")).await;
    assert_eq!(list.backups.iter().filter(|b| b.reason == BackupReason::Scheduled).count(), 1);
    scheduler.abort();
    drop(engine);

    // 3. 월드가 바뀌면 다시 백업하고, 보관 개수(1)를 넘긴 예약 백업은 지운다
    std::fs::write(root.instances_dir().join(id.as_str()).join(format!("{SERVER_DIR}/worlds/{WORLD}/db/000100.ldb")), b"new").unwrap();
    edit_policy(&root, &id, |p| {
        p.last_run = Some(two_hours_ago);
        p.last_result = None;
    });
    let engine = Arc::new(Engine::open(root.clone()).unwrap());
    let scheduler = tokio::spawn(Arc::clone(&engine).run_backup_scheduler());
    let list = wait_backups(&engine, &id, |l| {
        l.schedule.last_result.as_deref() == Some("ok")
            && l.backups.iter().any(|b| b.reason == BackupReason::Scheduled && b.name != first)
            && !l.backups.iter().any(|b| b.name == first)
    })
    .await;
    assert_eq!(list.backups.iter().filter(|b| b.reason == BackupReason::Scheduled).count(), 1);
    assert!(list.backups.iter().any(|b| b.name == manual), "manual backup must stay");
    scheduler.abort();
}

/// 예약을 켜면 그때부터 세고, 끄면 다음 예약이 없다. 잘못된 값은 거부한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn schedule_updates_are_validated_and_reanchored() {
    let f = fixture(1024);
    let req = |schedule: &str, every_hours: u32| dse_core::UpdateBackupSchedule {
        schedule: schedule.into(),
        every_hours,
        at_minutes: 4 * 60,
        weekday: 0,
        utc_offset_minutes: 9 * 60,
        keep_last: 7,
        keep_daily: 7,
        keep_weekly: 4,
        skip_unchanged: true,
        catch_up: true,
        include_server_software: false,
        cloud_upload: false,
        cloud_keep_last: 7,
    };
    let view = f.engine.update_backup_schedule(&Principal::LocalUi, &f.id, req("hourly", 6)).unwrap();
    let next = dse_core::schedule::parse_utc(view.next_run_at.as_deref().unwrap()).unwrap();
    assert!((now_secs() + 6 * 3600).abs_diff(next) < 5);
    assert!(f.engine.update_backup_schedule(&Principal::LocalUi, &f.id, req("hourly", 5)).is_err());
    assert!(f.engine.update_backup_schedule(&Principal::LocalUi, &f.id, req("monthly", 6)).is_err());
    let view = f.engine.update_backup_schedule(&Principal::LocalUi, &f.id, req("daily", 6)).unwrap();
    assert!(view.next_run_at.unwrap().ends_with("T19:00:00Z"), "04:00 KST is 19:00 UTC");
    let view = f.engine.update_backup_schedule(&Principal::LocalUi, &f.id, req("off", 6)).unwrap();
    assert!(view.next_run_at.is_none());
    // 저장되어 다시 열어도 남는다
    let saved = InstanceManifest::load(&f.root.instances_dir().join(f.id.as_str()).join(INSTANCE_FILE)).unwrap();
    assert_eq!((saved.backup.keep_daily, saved.backup.utc_offset_minutes), (7, 540));
    let agent = Principal::Agent { token_id: "t".into() };
    assert!(matches!(
        f.engine.update_backup_schedule(&agent, &f.id, req("daily", 6)),
        Err(CoreError::PermissionDenied)
    ));
}

/// 버전 업데이트 (M2-7): 자동 백업 → 새 버전 설치 → 월드·설정·애드온 유지 → 버전 기록 → 다시 시작
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn update_keeps_world_settings_and_addons() {
    let f = fixture(8 * 1024);
    let platform = BedrockPlatform::current().unwrap();
    let exe = std::fs::read(env!("CARGO_BIN_EXE_dse-fake-server")).unwrap();
    // 2.0.0 공식 zip (캐시에 있어 내려받지 않는다): 새 설정 항목과 새 기본 팩
    let zip_path = f.root.downloads_dir().join(format!("bedrock-server-{}-2.0.0.zip", platform.slug()));
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    for (name, body) in [
        (platform.executable(), exe.as_slice()),
        ("server.properties", b"level-name=Bedrock level\r\nnew-option=true\r\n".as_slice()),
        ("behavior_packs/vanilla_2/manifest.json", b"{\"v\":2}".as_slice()),
    ] {
        zip.start_file(name, opts).unwrap();
        std::io::Write::write_all(&mut zip, body).unwrap();
    }
    zip.finish().unwrap();
    // 사용자가 더한 애드온과 허용 목록
    std::fs::create_dir_all(f.server.join("behavior_packs/my_addon")).unwrap();
    std::fs::write(f.server.join("behavior_packs/my_addon/manifest.json"), b"mine").unwrap();
    std::fs::write(f.server.join("allowlist.json"), b"[{\"name\":\"friend\"}]").unwrap();

    let who = Principal::LocalUi;
    let to_v2 = || dse_core::UpdateInstance { version: Some("2.0.0".into()), loader: None };
    // 실행 중에는 거부, 에이전트도 거부
    f.start().await;
    assert!(matches!(f.engine.update_instance(&who, &f.id, to_v2()), Err(CoreError::Conflict(_))));
    f.engine.stop_instance(&who, &f.id).unwrap();
    f.wait_status(InstanceStatus::Stopped).await;
    let agent = Principal::Agent { token_id: "t".into() };
    assert!(f.engine.update_instance(&agent, &f.id, to_v2()).is_err());

    let done = f.finish(&f.engine.update_instance(&who, &f.id, to_v2()).unwrap()).await;
    assert_eq!(done.state, TaskState::Succeeded, "{:?}", done.error);
    assert_eq!(f.engine.get_instance(&who, &f.id).unwrap().version.as_deref(), Some("2.0.0"));
    assert_eq!(std::fs::read(f.server.join(format!("worlds/{WORLD}/level.dat"))).unwrap(), b"level data");
    assert_eq!(std::fs::read(f.server.join("behavior_packs/my_addon/manifest.json")).unwrap(), b"mine");
    assert!(f.server.join("behavior_packs/vanilla_2/manifest.json").is_file());
    assert!(!f.server.join("behavior_packs/vanilla").exists(), "old official pack is gone");
    assert_eq!(std::fs::read(f.server.join("allowlist.json")).unwrap(), b"[{\"name\":\"friend\"}]");
    let props = std::fs::read_to_string(f.server.join("server.properties")).unwrap();
    assert!(props.contains(&format!("level-name={WORLD}")) && props.contains("new-option=true"), "{props}");
    let instance_dir = f.server.parent().unwrap();
    assert!(!instance_dir.join(".server-old").exists() && !instance_dir.join(".server-new").exists());
    // 업데이트 전 자동 백업
    let list = f.engine.list_backups(&who, &f.id).await.unwrap();
    assert!(list.backups.iter().any(|b| b.reason == BackupReason::BeforeUpdate && b.version.as_deref() == Some("1.0.0")));
    // 같은 버전으로 다시 하면 실패, 새 버전으로 시작된다
    let again = f.finish(&f.engine.update_instance(&who, &f.id, to_v2()).unwrap()).await;
    assert_eq!(again.state, TaskState::Failed);
    f.start().await;
    f.engine.stop_instance(&who, &f.id).unwrap();
    f.wait_status(InstanceStatus::Stopped).await;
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn world_reset_backs_up_moves_the_world_and_restarts() {
    let f = fixture(1024);
    f.start().await;
    let task = f
        .engine
        .run_world_reset(&Principal::LocalUi, &f.id, dse_core::RunWorldReset { warn: false })
        .unwrap();
    let done = f.finish(&task).await;
    assert_eq!(done.state, TaskState::Succeeded, "{done:?}");
    // the server was running, so it runs again
    f.wait_status(InstanceStatus::Running).await;

    // the old world sits aside, the server folder has no old level data
    let aside_root = f.root.instances_dir().join(f.id.as_str()).join("world-reset");
    let stamps: Vec<_> = std::fs::read_dir(&aside_root).unwrap().flatten().collect();
    assert_eq!(stamps.len(), 1);
    let moved = stamps[0].path().join("worlds").join(WORLD);
    assert_eq!(std::fs::read(moved.join("level.dat")).unwrap(), b"level data");
    assert!(!f.server.join("worlds").join(WORLD).join("level.dat").exists());

    // a random seed was written and remembered, and a backup was made first
    let props = std::fs::read_to_string(f.server.join("server.properties")).unwrap();
    let seed = props.lines().find_map(|l| l.strip_prefix("level-seed=")).unwrap().trim().to_owned();
    assert!(seed.parse::<i64>().is_ok(), "{props}");
    let view = f.engine.world_reset(&Principal::LocalUi, &f.id).unwrap();
    assert_eq!(view.last_seed.as_deref(), Some(seed.as_str()));
    assert_eq!(view.last_result.as_deref(), Some("ok"));
    let list = f.engine.list_backups(&Principal::LocalUi, &f.id).await.unwrap();
    assert!(list.backups.iter().any(|b| b.reason == BackupReason::BeforeReset));

    // agents may not reset worlds, and bad schedules are refused
    let agent = Principal::Agent { token_id: "t".into() };
    assert!(f.engine.run_world_reset(&agent, &f.id, dse_core::RunWorldReset { warn: false }).is_err());
    let bad = dse_core::UpdateWorldReset {
        schedule: "weekly".into(),
        weekday: 9,
        every_weeks: 1,
        day_of_month: 1,
        at_minutes: 360,
        utc_offset_minutes: 540,
        seed: "random".into(),
        fixed_seed: String::new(),
        warn_minutes: vec![10, 1],
        keep_old_worlds: 1,
    };
    assert!(f.engine.update_world_reset(&Principal::LocalUi, &f.id, bad.clone()).is_err());
    let view = f
        .engine
        .update_world_reset(&Principal::LocalUi, &f.id, dse_core::UpdateWorldReset { weekday: 2, ..bad })
        .unwrap();
    assert!(view.next_run_at.is_some());
    assert_eq!(view.warn_minutes, [10, 1]);
    assert_eq!(view.old_worlds.len(), 1);
}
