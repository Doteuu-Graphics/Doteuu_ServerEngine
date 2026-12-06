//! 인스턴스 로컬 백업 (M3-1, M3 명세 §2~§4, D-051)
//!
//! 실행 중이면 `save hold` → `save query`(파일 목록·길이) → 목록의 파일을 그 길이까지만 임시 폴더로 복사 →
//! `save resume` 순서로 월드를 떠 낸다. 저장을 멈추는 동안에는 복사만 하고, 압축·검증은 재개한 뒤에 한다.
//! 정지 상태면 끝날 때까지 서버 시작을 막고 바로 묶는다.
//!
//! 기본으로 공식 서버 zip과 같은 파일(실행 파일·기본 팩)은 빼서 백업을 작게 만든다.
//! 공식 zip이 캐시에 없으면 서버 폴더 전체를 넣는다.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Engine, backup_java, logs::actor};
use crate::{
    CoreError, CoreResult, ENGINE_VERSION, InstanceId, Principal,
    authz::{Access, authorize},
    backup::{
        self, BACKUP_EXT, BackupInstance, BackupManifest, BackupMode, BackupReason, DATABASE_DIR, FORMAT_VERSION,
        OfficialFiles, ServerSoftware, SourceFile,
    },
    instance::{Channel, INSTANCE_FILE, SERVER_DIR, SourceType},
    provision::{bedrock::BedrockPlatform, properties},
    runtime::{InstanceRuntime, ServerReply},
    task::{Progress, TaskInfo, TaskKind, TaskStep},
    util::{BackgroundPriority, now_rfc3339},
};

/// 만드는 중인 백업 파일·임시 폴더 이름 앞부분
pub(super) const PARTIAL_PREFIX: &str = ".partial-";
/// 명령 하나의 응답을 기다리는 시간
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// 저장이 끝나 복사할 수 있게 될 때까지 기다리는 최대 시간
const SAVE_READY_TIMEOUT: Duration = Duration::from_secs(60);
const SAVE_QUERY_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateBackup {
    /// 서버 실행 파일과 기본 팩까지 넣는다 (인터넷 없이 복원할 때)
    #[serde(default)]
    pub include_server_software: bool,
}

/// 백업 목록의 한 줄
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupEntry {
    pub name: String,
    /// 백업 파일 크기
    pub bytes: u64,
    pub created_at: String,
    pub mode: BackupMode,
    pub reason: BackupReason,
    pub server_software: ServerSoftware,
    pub world: Option<String>,
    pub version: Option<String>,
    pub files: usize,
    /// 원본 파일 크기 합
    pub content_bytes: u64,
    pub paused_ms: Option<u64>,
    /// 함께 넣은 공유 데이터베이스 이름
    pub database: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupList {
    /// 최신순
    pub backups: Vec<BackupEntry>,
    /// 읽을 수 없는 백업 파일 이름
    pub unreadable: Vec<String>,
    /// 진행 중인 백업 작업
    pub running_task: Option<String>,
    /// 공식 서버 zip이 캐시에 있어 서버 프로그램을 빼고 백업할 수 있는지
    pub can_exclude_software: bool,
    /// 이 기기에서 백업 폴더를 열 수 있는지
    pub can_open_folder: bool,
    /// 자동 백업 예약·보관 정책
    pub schedule: super::BackupScheduleView,
}

impl Engine {
    /// 백업 목록 (최신순)
    pub async fn list_backups(&self, who: &Principal, id: &InstanceId) -> CoreResult<BackupList> {
        authorize(who, Access::Read)?;
        self.ensure_exists(id)?;
        let dir = self.backup_dir(id);
        let (backups, unreadable) = tokio::task::spawn_blocking(move || read_backups(&dir))
            .await
            .map_err(|e| CoreError::Internal(format!("background job failed: {e}")))?;
        Ok(BackupList {
            backups,
            unreadable,
            running_task: self.backups_running.lock().expect("backups lock").get(id).cloned(),
            // 자바는 같은 빌드를 공식 출처에서 다시 받을 수 있어 늘 뺄 수 있다
            can_exclude_software: self.java_source(id).is_some_and(|s| backup_java::jar_cache_name(&s).is_some())
                || self.official_archive(id).is_some_and(|p| p.is_file()),
            can_open_folder: self.can_open_folder(who),
            schedule: self.backup_schedule(who, id)?,
        })
    }

    /// 백업을 시작한다. 진행은 작업(`TaskInfo`)으로 알린다.
    pub fn create_backup(
        self: &Arc<Self>,
        who: &Principal,
        id: &InstanceId,
        req: CreateBackup,
    ) -> CoreResult<TaskInfo> {
        authorize(who, Access::Operate)?;
        let (task, _) = self.spawn_backup(actor(who), id, req, BackupReason::Manual)?;
        Ok(task)
    }

    /// 잠금을 잡고 백업 작업을 띄운다. 권한 검사는 호출 측이 한다.
    /// `by`는 관리 로그에 남길 주체(`local`, `schedule` 등)다. 반환한 핸들은 끝나면 성공 여부를 준다.
    pub(super) fn spawn_backup(
        self: &Arc<Self>,
        by: String,
        id: &InstanceId,
        req: CreateBackup,
        reason: BackupReason,
    ) -> CoreResult<(TaskInfo, tokio::task::JoinHandle<CoreResult<String>>)> {
        let mut running = self.backups_running.lock().expect("backups lock");
        if running.contains_key(id) {
            return Err(CoreError::Conflict("a backup of this server is already running".into()));
        }
        let runtime = self.runtime(id);
        let live = runtime.lock_for_backup()?;
        let task = self.tasks.start(TaskKind::Backup, Some(id.clone()));
        running.insert(id.clone(), task.id.clone());
        drop(running);
        let engine = Arc::clone(self);
        let id = id.clone();
        let task_id = task.id.clone();
        let handle = tokio::spawn(async move {
            let started = Instant::now();
            let result = engine.run_backup(&task_id, &id, &runtime, live, &req, reason).await;
            if !live {
                runtime.unlock_after_backup();
            }
            engine.backups_running.lock().expect("backups lock").remove(&id);
            match result {
                Ok((name, manifest, bytes)) => {
                    engine.tasks.update(&task_id, |t| t.detail = Some(name.clone()));
                    engine.tasks.succeed(&task_id);
                    engine.admin_log_by(
                        &by,
                        &id,
                        "backup.create",
                        json!({
                            "name": name,
                            "mode": manifest.mode,
                            "reason": manifest.reason,
                            "bytes": bytes,
                            "files": manifest.files.len(),
                            "pausedMs": manifest.paused_ms,
                            "ms": started.elapsed().as_millis() as u64,
                        }),
                    );
                    if live {
                        runtime.note("백업을 마쳤습니다");
                    }
                    Ok(name)
                }
                Err(e) => {
                    tracing::warn!("backup of {id} failed: {e}");
                    engine.tasks.fail(&task_id, &e);
                    engine.admin_log_by(&by, &id, "backup.fail", json!({ "error": e.to_string() }));
                    if live {
                        runtime.note("백업하지 못했습니다");
                    }
                    Err(e)
                }
            }
        });
        Ok((task, handle))
    }

    /// 백업 파일 삭제
    pub async fn delete_backup(&self, who: &Principal, id: &InstanceId, name: &str) -> CoreResult<()> {
        authorize(who, Access::Admin)?;
        self.ensure_exists(id)?;
        if !backup::is_backup_name(name) {
            return Err(CoreError::InvalidInput("invalid backup name".into()));
        }
        let path = self.backup_dir(id).join(name);
        tokio::fs::remove_file(&path).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                CoreError::InvalidInput("backup not found".into())
            } else {
                CoreError::io(&path, e)
            }
        })?;
        self.admin_log(who, id, "backup.delete", json!({ "name": name }));
        Ok(())
    }

    /// 백업 폴더를 이 기기의 파일 탐색기로 연다 (데스크톱 앱의 로컬 사용자만)
    pub fn open_backup_folder(&self, who: &Principal, id: &InstanceId) -> CoreResult<()> {
        authorize(who, Access::Read)?;
        if *who != Principal::LocalUi {
            return Err(CoreError::PermissionDenied);
        }
        self.ensure_exists(id)?;
        let opener = self
            .folder_opener
            .get()
            .ok_or_else(|| CoreError::Unsupported("opening folders needs the desktop app".into()))?;
        let dir = self.backup_dir(id);
        std::fs::create_dir_all(&dir).map_err(|e| CoreError::io(&dir, e))?;
        let dir = std::path::absolute(&dir).map_err(|e| CoreError::io(&dir, e))?;
        (opener.0)(&dir).map_err(|e| CoreError::io(&dir, e))
    }

    /// 자바 인스턴스면 설치 출처 (베드락이면 없음)
    pub(super) fn java_source(&self, id: &InstanceId) -> Option<crate::instance::Source> {
        let instances = self.instances.read().expect("instances lock");
        let m = &instances.get(id)?.manifest;
        (m.kind == crate::instance::ServerKind::Java).then(|| m.source.clone())
    }

    pub(super) fn backup_dir(&self, id: &InstanceId) -> PathBuf {
        self.data_root.backups_dir().join(id.as_str())
    }

    /// 이 서버를 설치한 공식 zip의 캐시 위치 (공식 설치가 아니면 없음)
    fn official_archive(&self, id: &InstanceId) -> Option<PathBuf> {
        let instances = self.instances.read().expect("instances lock");
        let source = &instances.get(id)?.manifest.source;
        if source.source_type != SourceType::Vanilla {
            return None;
        }
        let version = source.version.as_deref()?;
        let platform = BedrockPlatform::current()?;
        let preview = if source.channel == Some(Channel::Preview) { "-preview" } else { "" };
        Some(
            self.data_root
                .downloads_dir()
                .join(format!("bedrock-server-{}{preview}-{version}.zip", platform.slug())),
        )
    }

    /// 백업 하나를 만든다. 호출 측이 잠금(`backups_running`, 정지 상태면 시작 잠금)을 쥐고 있어야 한다.
    /// `task_id`의 단계·진행률을 갱신한다 (없는 작업이면 알리지 않는다).
    pub(super) async fn run_backup(
        &self,
        task_id: &str,
        id: &InstanceId,
        runtime: &Arc<InstanceRuntime>,
        live: bool,
        req: &CreateBackup,
        reason: BackupReason,
    ) -> CoreResult<(String, BackupManifest, u64)> {
        let instance_dir = self.instance_dir(id);
        let dir = self.backup_dir(id);
        std::fs::create_dir_all(&dir).map_err(|e| CoreError::io(&dir, e))?;
        let java_plan = self.java_source(id).map(|source| {
            let server = instance_dir.join(SERVER_DIR);
            let text = std::fs::read_to_string(server.join("server.properties")).ok();
            let is_proxy = source.software.is_some_and(|s| s.is_proxy());
            backup_java::JavaBackupPlan::new(&server, text.as_deref().filter(|_| !is_proxy), &source, req.include_server_software)
        });
        let level = match &java_plan {
            Some(plan) => plan.worlds.first().cloned().unwrap_or_default(),
            None => {
                let (_, properties_text, _) = self.read_server_properties(id)?;
                properties::get(&properties_text, "level-name")
                    .unwrap_or("Bedrock level")
                    .to_owned()
            }
        };

        let stamp = now_rfc3339().replace(':', "-");
        let name = unique_name(&dir, &stamp);
        let staging = dir.join(format!("{PARTIAL_PREFIX}{name}.files"));
        let partial = dir.join(format!("{PARTIAL_PREFIX}{name}"));
        let db_dump = dir.join(format!("{PARTIAL_PREFIX}{name}.sql"));
        let done = dir.join(&name);

        let header = {
            let instances = self.instances.read().expect("instances lock");
            let m = &instances
                .get(id)
                .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?
                .manifest;
            BackupManifest {
                format: FORMAT_VERSION,
                engine_version: ENGINE_VERSION.to_owned(),
                created_at: now_rfc3339(),
                instance: BackupInstance {
                    id: m.id.clone(),
                    name: m.name.clone(),
                    kind: m.kind,
                    version: m.source.version.clone(),
                },
                mode: if live { BackupMode::Live } else { BackupMode::Stopped },
                reason,
                server_software: ServerSoftware::Included,
                official_archive: None,
                excluded_files: 0,
                world: (!level.is_empty()).then(|| level.clone()),
                paused_ms: None,
                total_bytes: 0,
                files: Vec::new(),
                database: None,
            }
        };
        let official = if req.include_server_software { None } else { self.official_archive(id) };

        let result = async {
            let mut header = header;
            if let Some(plan) = java_plan {
                let held = if live && !plan.worlds.is_empty() {
                    self.tasks.set_step(task_id, TaskStep::Snapshot);
                    let server = instance_dir.join(SERVER_DIR);
                    let (held, paused) = backup_java::snapshot_java(runtime, &server, &plan.worlds, &staging).await?;
                    header.paused_ms = Some(paused.as_millis() as u64);
                    Some(held)
                } else {
                    None
                };
                self.tasks.set_step(task_id, TaskStep::Archive);
                let (plan_dir, plan_staging) = (instance_dir.clone(), staging.clone());
                let (mut sources, mut header) = run_blocking(move || {
                    backup_java::plan_java_sources(&plan_dir, &plan_staging, &plan, held, header)
                })
                .await?;
                // 공유 데이터베이스(LuckPerms·CoreProtect 등)도 함께. 덤프에 실패해도 월드 백업은 계속한다
                if let Some(db) = self.backup_database(id).await {
                    match self.dump_database_to(&db, &db_dump).await {
                        Ok(len) => {
                            sources.push(SourceFile { name: format!("{DATABASE_DIR}/{db}.sql"), path: db_dump.clone(), limit: len, optional: false });
                            header.database = Some(db);
                        }
                        Err(e) => tracing::warn!("backup of {id} goes on without its database {db}: {e}"),
                    }
                }
                return self.archive_and_verify(task_id, sources, header, &partial, &done, &name).await;
            }
            let held = if live {
                self.tasks.set_step(task_id, TaskStep::Snapshot);
                let (held, paused) = snapshot_world(runtime, &instance_dir, &staging).await?;
                header.paused_ms = Some(paused.as_millis() as u64);
                Some(held)
            } else {
                None
            };

            self.tasks.set_step(task_id, TaskStep::Archive);
            let plan_dir = instance_dir.clone();
            let plan_staging = staging.clone();
            let plan_level = level.clone();
            let crc_cache = Arc::clone(&self.crc_cache);
            let (sources, header) = run_blocking(move || {
                let mut crc_of = |path: &Path| cached_crc32(&crc_cache, path);
                plan_sources(
                    &plan_dir,
                    &plan_staging,
                    &plan_level,
                    held,
                    official.as_deref(),
                    header,
                    &mut crc_of,
                )
            })
            .await?;
            self.archive_and_verify(task_id, sources, header, &partial, &done, &name).await
        }
        .await;

        let cleanup_staging = staging.clone();
        let cleanup_partial = partial.clone();
        let failed = result.is_err();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = std::fs::remove_file(&db_dump);
            let _ = std::fs::remove_dir_all(&cleanup_staging);
            if failed {
                let _ = std::fs::remove_file(&cleanup_partial);
            }
        })
        .await;
        result
    }

    /// 파일 목록을 백업 파일로 묶고 다시 읽어 검증한 뒤 이름을 바꿔 확정한다
    async fn archive_and_verify(
        &self,
        task_id: &str,
        sources: Vec<SourceFile>,
        header: BackupManifest,
        partial: &Path,
        done: &Path,
        name: &str,
    ) -> CoreResult<(String, BackupManifest, u64)> {
        let tasks = &self.tasks;
        let progress_id = task_id.to_owned();
        let report = move |done: u64, total: u64| {
            tasks.update(&progress_id, |t| {
                t.progress = Some(Progress { done, total: Some(total) });
            });
        };
        let total: u64 = sources.iter().map(|s| s.limit).sum();
        report(0, total);

        let written = {
            let out = partial.to_owned();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let job = tokio::task::spawn_blocking(move || {
                let _low = BackgroundPriority::enter();
                backup::write_archive(&sources, header, &out, &mut |n| {
                    let _ = tx.send(n);
                })
            });
            while let Some(n) = rx.recv().await {
                report(n, total);
            }
            job.await
                .map_err(|e| CoreError::Internal(format!("background job failed: {e}")))??
        };

        self.tasks.set_step(task_id, TaskStep::Verify);
        report(0, total);
        let verified = {
            let out = partial.to_owned();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let job = tokio::task::spawn_blocking(move || {
                let _low = BackgroundPriority::enter();
                backup::verify_archive(&out, &mut |n| {
                    let _ = tx.send(n);
                })
            });
            while let Some(n) = rx.recv().await {
                report(n, total);
            }
            job.await
                .map_err(|e| CoreError::Internal(format!("background job failed: {e}")))??
        };
        if verified != written {
            return Err(CoreError::Internal("backup does not match what was written".into()));
        }
        tokio::fs::rename(partial, done)
            .await
            .map_err(|e| CoreError::io(done, e))?;
        let bytes = tokio::fs::metadata(done).await.map(|m| m.len()).unwrap_or(0);
        Ok((name.to_owned(), written, bytes))
    }
}

/// `save hold`로 저장을 멈추고, 준비되면 목록의 파일을 그 길이까지만 `staging`으로 복사한 뒤 `save resume`.
/// 반환: (월드 폴더 기준 경로 → 길이, 저장을 멈춘 시간)
async fn snapshot_world(
    runtime: &Arc<InstanceRuntime>,
    instance_dir: &Path,
    staging: &Path,
) -> CoreResult<(HashMap<String, u64>, Duration)> {
    runtime.note("백업: 월드 저장을 잠시 멈추고 파일을 복사합니다");
    match runtime
        .ask("save hold", |m| m.starts_with("Saving"), true, REPLY_TIMEOUT)
        .await?
    {
        ServerReply::Ok(_) => {}
        ServerReply::Error(m) => {
            return Err(CoreError::Conflict(format!("the server cannot pause saving now: {m}")));
        }
        ServerReply::Timeout => {
            // 멈췄는지 모르므로 재개를 보내 둔다
            resume(runtime).await;
            return Err(CoreError::Internal("the server did not answer save hold".into()));
        }
    }
    let paused = Instant::now();
    let copied = async {
        let list = wait_until_ready(runtime).await?;
        let worlds = instance_dir.join(SERVER_DIR).join("worlds");
        let staging = staging.to_owned();
        run_blocking(move || copy_held(&worlds, &staging, list)).await
    }
    .await;
    let resumed = resume(runtime).await;
    let paused = paused.elapsed();
    if !resumed {
        runtime.note("저장 재개 응답을 받지 못했습니다. 콘솔에 save resume을 입력해 주세요");
    }
    copied.map(|held| (held, paused))
}

/// `save query`를 저장이 끝날 때까지 반복한다
async fn wait_until_ready(runtime: &Arc<InstanceRuntime>) -> CoreResult<Vec<(String, u64)>> {
    let started = Instant::now();
    loop {
        match runtime
            .ask_with_next_line("save query", |m| m.starts_with("Data saved"), REPLY_TIMEOUT)
            .await?
        {
            ServerReply::Ok(text) => {
                let list = text.split_once('\n').map(|(_, list)| list).unwrap_or_default();
                return backup::parse_save_query(list);
            }
            // 아직 저장 중
            ServerReply::Error(m) if m.contains("not been completed") => {}
            ServerReply::Error(m) => {
                return Err(CoreError::Internal(format!("save query failed: {m}")));
            }
            ServerReply::Timeout => {}
        }
        if started.elapsed() >= SAVE_READY_TIMEOUT {
            return Err(CoreError::Internal("the world was not ready to copy in time".into()));
        }
        tokio::time::sleep(SAVE_QUERY_INTERVAL).await;
    }
}

async fn resume(runtime: &Arc<InstanceRuntime>) -> bool {
    for _ in 0..2 {
        match runtime
            .ask("save resume", |m| m.contains("resumed"), true, REPLY_TIMEOUT)
            .await
        {
            Ok(ServerReply::Ok(_)) => return true,
            // 이미 재개됐거나 저장 중이 아니다
            Ok(ServerReply::Error(_)) => return true,
            Ok(ServerReply::Timeout) => continue,
            // 서버가 꺼졌다
            Err(_) => return false,
        }
    }
    false
}

/// 목록의 파일을 표시된 길이까지만 복사한다
fn copy_held(worlds: &Path, staging: &Path, list: Vec<(String, u64)>) -> CoreResult<HashMap<String, u64>> {
    let _low = BackgroundPriority::enter();
    let mut held = HashMap::with_capacity(list.len());
    for (rel, len) in list {
        let from = worlds.join(&rel);
        let to = staging.join(&rel);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        let input = std::fs::File::open(&from).map_err(|e| CoreError::io(&from, e))?;
        let mut output = std::fs::File::create(&to).map_err(|e| CoreError::io(&to, e))?;
        let copied = std::io::copy(&mut std::io::Read::take(input, len), &mut output)
            .map_err(|e| CoreError::io(&from, e))?;
        if copied != len {
            return Err(CoreError::Internal(format!("{rel} is shorter than the server reported")));
        }
        held.insert(rel, len);
    }
    Ok(held)
}

/// 백업에 넣을 파일 목록을 만든다.
/// 실행 중 백업이면 저장 중인 월드의 파일은 `staging`의 복사본을 쓰고, 그 월드의 `db/`에서 목록에 없는 파일은 뺀다.
fn plan_sources(
    instance_dir: &Path,
    staging: &Path,
    level: &str,
    held: Option<HashMap<String, u64>>,
    official: Option<&Path>,
    mut header: BackupManifest,
    crc_of: &mut dyn FnMut(&Path) -> std::io::Result<u32>,
) -> CoreResult<(Vec<SourceFile>, BackupManifest)> {
    let _low = BackgroundPriority::enter();
    let official = match official {
        Some(path) if path.is_file() => match OfficialFiles::load(path) {
            Ok(files) if !files.is_empty() => Some((files, path)),
            Ok(_) => None,
            Err(e) => {
                tracing::warn!("cannot read official server archive, backing up everything: {e}");
                None
            }
        },
        _ => None,
    };
    if let Some((_, path)) = &official {
        header.server_software = ServerSoftware::Excluded;
        header.official_archive = path.file_name().map(|n| n.to_string_lossy().into_owned());
    }

    let mut sources = vec![SourceFile {
        name: INSTANCE_FILE.to_owned(),
        path: instance_dir.join(INSTANCE_FILE),
        limit: std::fs::metadata(instance_dir.join(INSTANCE_FILE))
            .map_err(|e| CoreError::io(instance_dir.join(INSTANCE_FILE), e))?
            .len(),
        optional: false,
    }];

    let world_prefix = format!("worlds/{level}/");
    let db_prefix = format!("{world_prefix}db/");
    let mut excluded = 0u64;
    let server = instance_dir.join(SERVER_DIR);
    let mut keep = |rel: &str, path: &Path, size: u64| -> std::io::Result<bool> {
        if let Some(held) = &held
            && rel.starts_with(&world_prefix)
        {
            let inner = &rel["worlds/".len()..];
            // 저장을 멈춘 동안 복사한 파일은 따로 넣는다. 목록에 없는 db 파일은 정리 대상이다.
            return Ok(!held.contains_key(inner) && !rel.starts_with(&db_prefix));
        }
        if let Some((files, _)) = &official
            && files.is_unchanged(rel, path, size, crc_of)?
        {
            excluded += 1;
            return Ok(false);
        }
        Ok(true)
    };
    backup::collect_files(&server, "server/", &mut keep, &mut sources).map_err(|e| CoreError::io(&server, e))?;
    header.excluded_files = excluded;

    if let Some(held) = held {
        let mut world: Vec<_> = held.into_iter().collect();
        world.sort();
        for (inner, len) in world {
            sources.push(SourceFile {
                name: format!("server/worlds/{inner}"),
                path: staging.join(&inner),
                limit: len,
                optional: false,
            });
        }
    }

    for (folder, optional) in [("logs", true), ("skins", false)] {
        let dir = instance_dir.join(folder);
        if !dir.is_dir() {
            continue;
        }
        let start = sources.len();
        backup::collect_files(&dir, &format!("{folder}/"), &mut |_, _, _| Ok(true), &mut sources)
            .map_err(|e| CoreError::io(&dir, e))?;
        for source in &mut sources[start..] {
            source.optional = optional;
        }
    }
    Ok((sources, header))
}

/// 백업 폴더의 `.dsebak`을 읽는다 (최신순). 매니페스트를 읽을 수 없는 파일은 이름만 따로 돌려준다.
pub(super) fn read_backups(dir: &Path) -> (Vec<BackupEntry>, Vec<String>) {
    let mut backups: Vec<(BackupEntry, std::time::SystemTime)> = Vec::new();
    let mut unreadable = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (Vec::new(), unreadable);
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !backup::is_backup_name(&name) {
            continue;
        }
        let meta = entry.metadata().ok();
        let bytes = meta.as_ref().map_or(0, |m| m.len());
        let modified = meta.and_then(|m| m.modified().ok()).unwrap_or(std::time::UNIX_EPOCH);
        match backup::read_manifest(&entry.path()) {
            Ok(m) => backups.push((BackupEntry {
                name,
                bytes,
                created_at: m.created_at,
                mode: m.mode,
                reason: m.reason,
                server_software: m.server_software,
                world: m.world,
                version: m.instance.version,
                files: m.files.len(),
                content_bytes: m.total_bytes,
                paused_ms: m.paused_ms,
                database: m.database,
            }, modified)),
            Err(e) => {
                tracing::warn!("cannot read backup {name}: {e}");
                unreadable.push(name);
            }
        }
    }
    // 같은 초에 만든 백업은 파일을 쓴 순서로 정한다
    backups.sort_by(|(a, at), (b, bt)| b.created_at.cmp(&a.created_at).then_with(|| bt.cmp(at)));
    unreadable.sort();
    (backups.into_iter().map(|(b, _)| b).collect(), unreadable)
}

/// 공식 파일 비교용 CRC 캐시: 경로 → (크기, 수정 시각, CRC). 실행 파일(약 220MB)을 백업마다 다시 읽지 않는다.
pub(super) type CrcCache = Arc<std::sync::Mutex<HashMap<PathBuf, (u64, std::time::SystemTime, u32)>>>;

fn cached_crc32(cache: &CrcCache, path: &Path) -> std::io::Result<u32> {
    let meta = std::fs::metadata(path)?;
    let key = (meta.len(), meta.modified()?);
    if let Some(&(len, modified, crc)) = cache.lock().expect("crc cache").get(path)
        && (len, modified) == key
    {
        return Ok(crc);
    }
    let crc = backup::file_crc32(path)?;
    cache.lock().expect("crc cache").insert(path.to_owned(), (key.0, key.1, crc));
    Ok(crc)
}

/// 같은 초에 두 번 만들면 `-2`, `-3`을 붙인다
fn unique_name(dir: &Path, stamp: &str) -> String {
    let mut name = format!("{stamp}.{BACKUP_EXT}");
    let mut n = 2;
    while dir.join(&name).exists() || dir.join(format!("{PARTIAL_PREFIX}{name}")).exists() {
        name = format!("{stamp}-{n}.{BACKUP_EXT}");
        n += 1;
    }
    name
}

async fn run_blocking<T: Send + 'static>(
    job: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> CoreResult<T> {
    tokio::task::spawn_blocking(job)
        .await
        .map_err(|e| CoreError::Internal(format!("background job failed: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        backup::{read_manifest, verify_archive, write_archive},
        instance::ServerKind,
    };

    fn header() -> BackupManifest {
        BackupManifest {
            format: FORMAT_VERSION,
            engine_version: "test".into(),
            created_at: "2026-11-25T00:00:00Z".into(),
            instance: BackupInstance {
                id: InstanceId::generate(),
                name: "서버".into(),
                kind: ServerKind::Bedrock,
                version: Some("1.0.0".into()),
            },
            mode: BackupMode::Live,
            reason: BackupReason::Manual,
            server_software: ServerSoftware::Included,
            official_archive: None,
            excluded_files: 0,
            world: Some("월드".into()),
            paused_ms: None,
            total_bytes: 0,
            files: Vec::new(),
            database: None,
        }
    }

    /// 실행 중 백업: 저장 중인 월드는 임시 복사본을, 나머지는 원본을 쓰고 공식 파일은 뺀다
    #[test]
    fn live_plan_uses_held_copies_and_skips_official_files() {
        let tmp = tempfile::tempdir().unwrap();
        let instance = tmp.path().join("instance");
        let server = instance.join(SERVER_DIR);
        let world = server.join("worlds/월드");
        std::fs::create_dir_all(world.join("db")).unwrap();
        std::fs::create_dir_all(server.join("worlds/다른 월드")).unwrap();
        std::fs::create_dir_all(instance.join("logs/server")).unwrap();
        std::fs::write(instance.join(INSTANCE_FILE), "name = 'x'\n").unwrap();
        std::fs::write(server.join("bedrock_server.exe"), b"official").unwrap();
        std::fs::write(server.join("server.properties"), b"level-name=\xec\x9b\x94\xeb\x93\x9c\n").unwrap();
        std::fs::write(world.join("db/000005.ldb"), b"live data grew").unwrap();
        std::fs::write(world.join("db/LOCK"), b"").unwrap();
        std::fs::write(world.join("world_behavior_packs.json"), b"[]").unwrap();
        std::fs::write(server.join("worlds/다른 월드/level.dat"), b"other").unwrap();
        std::fs::write(instance.join("logs/server/1.log"), b"line\n").unwrap();

        let staging = tmp.path().join("staging");
        std::fs::create_dir_all(staging.join("월드/db")).unwrap();
        std::fs::write(staging.join("월드/db/000005.ldb"), b"live").unwrap();
        let held = HashMap::from([("월드/db/000005.ldb".to_owned(), 4u64)]);

        let zip_path = tmp.path().join("bds.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        zip.start_file("bedrock_server.exe", zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut zip, b"official").unwrap();
        zip.finish().unwrap();

        let (sources, header) =
            plan_sources(&instance, &staging, "월드", Some(held), Some(&zip_path), header(), &mut |p| backup::file_crc32(p))
                .unwrap();
        let names: Vec<_> = sources.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "instance.toml",
                "server/server.properties",
                "server/worlds/다른 월드/level.dat",
                "server/worlds/월드/world_behavior_packs.json",
                "server/worlds/월드/db/000005.ldb",
                "logs/server/1.log",
            ]
        );
        assert_eq!(header.server_software, ServerSoftware::Excluded);
        assert_eq!(header.excluded_files, 1);
        assert_eq!(header.official_archive.as_deref(), Some("bds.zip"));
        let ldb = sources.iter().find(|s| s.name.ends_with(".ldb")).unwrap();
        assert_eq!((ldb.path.clone(), ldb.limit), (staging.join("월드/db/000005.ldb"), 4));
        assert!(sources.iter().find(|s| s.name.starts_with("logs/")).unwrap().optional);

        let out = tmp.path().join("b.dsebak");
        let written = write_archive(&sources, header, &out, &mut |_| {}).unwrap();
        assert_eq!(verify_archive(&out, &mut |_| {}).unwrap(), written);
        assert_eq!(read_manifest(&out).unwrap().files.len(), 6);
    }

    /// 정지 상태 백업은 db 폴더를 통째로 넣고, 공식 zip이 없으면 전부 넣는다
    #[test]
    fn stopped_plan_takes_everything_without_official_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let instance = tmp.path().join("instance");
        let server = instance.join(SERVER_DIR);
        std::fs::create_dir_all(server.join("worlds/w/db")).unwrap();
        std::fs::write(instance.join(INSTANCE_FILE), "x").unwrap();
        std::fs::write(server.join("bedrock_server.exe"), b"exe").unwrap();
        std::fs::write(server.join("worlds/w/db/LOCK"), b"").unwrap();
        let missing = tmp.path().join("missing.zip");
        let (sources, header) =
            plan_sources(&instance, &tmp.path().join("s"), "w", None, Some(&missing), header(), &mut |p| backup::file_crc32(p))
                .unwrap();
        assert_eq!(header.server_software, ServerSoftware::Included);
        assert_eq!(sources.len(), 3);
    }

    #[test]
    fn copies_held_files_up_to_their_length() {
        let tmp = tempfile::tempdir().unwrap();
        let worlds = tmp.path().join("worlds");
        std::fs::create_dir_all(worlds.join("w/db")).unwrap();
        std::fs::write(worlds.join("w/db/000022.log"), b"0123456789").unwrap();
        let staging = tmp.path().join("staging");
        let held = copy_held(&worlds, &staging, vec![("w/db/000022.log".into(), 6)]).unwrap();
        assert_eq!(held["w/db/000022.log"], 6);
        assert_eq!(std::fs::read(staging.join("w/db/000022.log")).unwrap(), b"012345");
        assert!(copy_held(&worlds, &staging, vec![("w/db/000022.log".into(), 60)]).is_err());
    }

    #[test]
    fn names_do_not_collide() {
        let tmp = tempfile::tempdir().unwrap();
        let first = unique_name(tmp.path(), "2026-11-25T00-00-00Z");
        assert_eq!(first, "2026-11-25T00-00-00Z.dsebak");
        std::fs::write(tmp.path().join(&first), b"").unwrap();
        assert_eq!(unique_name(tmp.path(), "2026-11-25T00-00-00Z"), "2026-11-25T00-00-00Z-2.dsebak");
        assert!(backup::is_backup_name("2026-11-25T00-00-00Z-2.dsebak"));
    }

    #[test]
    fn listing_skips_partial_and_reports_broken_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        std::fs::write(dir.join(".partial-2026.dsebak"), b"x").unwrap();
        std::fs::write(dir.join("broken.dsebak"), b"not a zip").unwrap();
        let file = dir.join("f.txt");
        std::fs::write(&file, b"hello").unwrap();
        let source = SourceFile { name: "server/f.txt".into(), path: file, limit: 5, optional: false };
        let mut older = header();
        older.created_at = "2026-11-24T00:00:00Z".into();
        write_archive(std::slice::from_ref(&source), older, &dir.join("old.dsebak"), &mut |_| {}).unwrap();
        write_archive(&[source], header(), &dir.join("new.dsebak"), &mut |_| {}).unwrap();
        let (list, broken) = read_backups(dir);
        let names: Vec<_> = list.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["new.dsebak", "old.dsebak"]);
        assert_eq!(broken, ["broken.dsebak"]);
        assert_eq!(list[0].content_bytes, 5);
    }
}
