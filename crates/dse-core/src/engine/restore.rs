//! 백업 복원 (M3-2, M3 명세 §5, D-052)
//!
//! - **새 서버로 복원(기본):** 새 ID의 임시 폴더(`.staging-<id>`)에 풀고, 같은 기기 전용 포트를 새로 배정해
//!   외부 공개를 끈 채 등록한다. 디스코드 웹훅은 비밀값이 원래 서버에 묶여 있어 옮기지 않는다.
//! - **현재 서버 덮어쓰기:** 정지 상태에서만 한다. 현재 상태를 먼저 백업하고(`beforeRestore`),
//!   `.restoring-<id>`에 풀어 검증한 뒤 지금 폴더를 `.replaced-<id>`로 비키고 바꿔 넣는다.
//!   바꿔 넣지 못하면 원래 폴더를 되돌린다. 엔진이 그 사이에 멈추면 다음 시작 때 되돌린다.
//!
//! 공식 서버 파일을 뺀 백업은 같은 버전의 공식 zip(캐시, 없으면 공식 주소에서 받음)을 함께 푼다.
//! 자바(M6-c)는 같은 빌드의 공식 jar를 받아 넣고, 자바 런타임이 없으면 설치한다.

use std::{path::Path, sync::Arc};

use serde::Deserialize;
use serde_json::json;

use super::{
    Engine, InstanceRecord,
    backup::CreateBackup,
    backup_java,
    create::STAGING_PREFIX,
    manage::move_with_retry,
};
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    backup::{self, BackupManifest, BackupReason, DATABASE_DIR, ServerSoftware},
    instance::{Channel, EulaConsent, INSTANCE_FILE, InstanceManifest, MAX_NAME_CHARS, SERVER_DIR, ServerKind, validate_name},
    provision::{
        bedrock::{self, BedrockPlatform, BedrockRelease},
        download_to, http_client,
        ports::LOCAL_ONLY_BLOCK,
        properties,
    },
    runtime::InstanceRuntime,
    task::{Progress, TaskInfo, TaskKind, TaskStep},
    util::{BackgroundPriority, now_rfc3339, write_atomic},
};

/// 덮어쓰기 복원 중 새 내용을 푸는 폴더 이름 앞부분 (`instances/.restoring-<id>`)
pub(super) const RESTORING_PREFIX: &str = ".restoring-";
/// 덮어쓰기 복원 중 비켜 둔 원래 폴더 이름 앞부분 (`instances/.replaced-<id>`)
pub(super) const REPLACED_PREFIX: &str = ".replaced-";
/// 서버 포트를 이 기기의 포트로 맞출 키
const PORT_KEYS: [&str; 3] = ["server-port", "server-portv6", "server-udp-ports"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RestoreTarget {
    NewServer,
    Overwrite,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreBackup {
    pub target: RestoreTarget,
    /// 새 서버 이름 (없으면 "<원래 이름> 복원")
    #[serde(default)]
    pub name: Option<String>,
    /// 새 서버로 복원할 때 이 기기 사용자의 Minecraft EULA 동의
    #[serde(default)]
    pub accept_eula: bool,
    /// 덮어쓰기 때 백업에 든 공유 데이터베이스도 그 시점으로 되돌린다
    /// (그 데이터베이스를 쓰는 서버가 모두 멈춰 있어야 한다)
    #[serde(default)]
    pub restore_database: bool,
}

impl Engine {
    /// 백업을 복원한다. 진행은 작업(`TaskInfo`)으로 알린다.
    /// 새 서버로 복원하면 작업의 `instanceId`가 새 서버이고, 덮어쓰면 `detail`이 복원 전 자동 백업 이름이다.
    /// 원래 서버를 지운 뒤에도 그 서버의 백업 폴더에서 새 서버로 복원할 수 있다.
    pub fn restore_backup(
        self: &Arc<Self>,
        who: &Principal,
        source: &InstanceId,
        name: &str,
        req: RestoreBackup,
    ) -> CoreResult<TaskInfo> {
        authorize(who, Access::Admin)?;
        // 덮어쓰기는 되돌리기 어렵고, 새 서버는 EULA 동의가 필요하다. 에이전트는 사람 승인(M5) 전까지 할 수 없다.
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        if !backup::is_backup_name(name) {
            return Err(CoreError::InvalidInput("invalid backup name".into()));
        }
        let path = self.backup_dir(source).join(name);
        if !path.is_file() {
            return Err(CoreError::InvalidInput("backup not found".into()));
        }
        let header = backup::read_manifest(&path)?;
        // 베드락 서버는 BDS가 도는 기기에서만, 자바는 어디서나 (런타임은 복원하며 설치한다)
        let platform = match header.instance.kind {
            ServerKind::Bedrock => Some(BedrockPlatform::current().ok_or_else(|| {
                CoreError::Unsupported("Bedrock Dedicated Server cannot run on this platform".into())
            })?),
            ServerKind::Java => None,
        };

        match req.target {
            RestoreTarget::NewServer => {
                if !req.accept_eula {
                    return Err(CoreError::InvalidInput(
                        "the Minecraft EULA must be accepted by the user".into(),
                    ));
                }
                let new_name = match req.name.as_deref() {
                    Some(n) => validate_name(n)?,
                    None => default_name(&header.instance.name),
                };
                if new_name.contains(';') {
                    return Err(CoreError::InvalidInput("server name must not contain ';'".into()));
                }
                let ports = self.reserve_ports(None, None, LOCAL_ONLY_BLOCK)?;
                let new_id = InstanceId::generate();
                let task = self.tasks.start(TaskKind::Restore, Some(new_id.clone()));
                let engine = Arc::clone(self);
                let who = who.clone();
                let task_id = task.id.clone();
                let backup_name = name.to_owned();
                tokio::spawn(async move {
                    let result = engine
                        .restore_as_new(&task_id, &path, &new_id, &new_name, ports, platform)
                        .await;
                    engine.release_ports(ports);
                    match result {
                        Ok(()) => {
                            engine.tasks.succeed(&task_id);
                            engine.engine_admin_log(
                                &who,
                                "backup.restore",
                                json!({ "from": header.instance.id, "backup": backup_name, "target": "newServer", "id": new_id, "name": new_name }),
                            );
                        }
                        Err(e) => {
                            tracing::warn!("restoring {backup_name} as a new server failed: {e}");
                            engine.tasks.fail(&task_id, &e);
                        }
                    }
                });
                Ok(task)
            }
            RestoreTarget::Overwrite => {
                self.ensure_exists(source)?;
                if header.instance.id != *source {
                    return Err(CoreError::InvalidInput(
                        "this backup belongs to another server; restore it as a new server".into(),
                    ));
                }
                let mut running = self.backups_running.lock().expect("backups lock");
                if running.contains_key(source) {
                    return Err(CoreError::Conflict("wait until the backup finishes".into()));
                }
                let restore_db = if req.restore_database {
                    let db = header
                        .database
                        .clone()
                        .ok_or_else(|| CoreError::InvalidInput("this backup has no database".into()))?;
                    if self.current_database(source).as_deref() != Some(db.as_str()) {
                        return Err(CoreError::InvalidInput(
                            "this backup's database is not the one this server uses now".into(),
                        ));
                    }
                    // 같은 데이터베이스를 쓰는 다른 서버(네트워크)가 돌고 있으면 그 서버의 데이터가 엉킨다
                    let busy: Vec<String> = self
                        .db_members(source)?
                        .into_iter()
                        .filter(|m| m != source && self.runtime(m).is_active())
                        .filter_map(|m| self.instances.read().expect("instances lock").get(&m).map(|r| r.manifest.name.clone()))
                        .collect();
                    if !busy.is_empty() {
                        return Err(CoreError::Conflict(format!(
                            "stop the servers sharing the database first: {}",
                            busy.join(", ")
                        )));
                    }
                    Some(db)
                } else {
                    None
                };
                let runtime = self.runtime(source);
                if runtime.lock_for_backup()? {
                    return Err(CoreError::Conflict("stop the server before restoring over it".into()));
                }
                let task = self.tasks.start(TaskKind::Restore, Some(source.clone()));
                running.insert(source.clone(), task.id.clone());
                drop(running);
                let engine = Arc::clone(self);
                let who = who.clone();
                let id = source.clone();
                let task_id = task.id.clone();
                let backup_name = name.to_owned();
                tokio::spawn(async move {
                    let result = engine.restore_over(&task_id, &id, &path, &runtime, platform, restore_db.as_deref()).await;
                    runtime.unlock_after_backup();
                    engine.backups_running.lock().expect("backups lock").remove(&id);
                    match result {
                        Ok(safety) => {
                            engine.tasks.update(&task_id, |t| t.detail = Some(safety.clone()));
                            engine.tasks.succeed(&task_id);
                            engine.admin_log(
                                &who,
                                &id,
                                "backup.restore",
                                json!({ "backup": backup_name, "target": "overwrite", "safetyBackup": safety, "database": restore_db }),
                            );
                        }
                        Err(e) => {
                            tracing::warn!("restoring {backup_name} over {id} failed: {e}");
                            engine.tasks.fail(&task_id, &e);
                            engine.admin_log(
                                &who,
                                &id,
                                "backup.restoreFail",
                                json!({ "backup": backup_name, "error": e.to_string() }),
                            );
                        }
                    }
                });
                Ok(task)
            }
        }
    }

    async fn restore_as_new(
        &self,
        task_id: &str,
        path: &Path,
        new_id: &InstanceId,
        new_name: &str,
        ports: (u16, u16),
        platform: Option<BedrockPlatform>,
    ) -> CoreResult<()> {
        let staging = self
            .data_root
            .instances_dir()
            .join(format!("{STAGING_PREFIX}{new_id}"));
        let result = async {
            let (header, mut manifest) = self.unpack(task_id, path, &staging, platform).await?;
            // 새 서버는 데이터베이스를 따로 갖지 않는다: 덤프는 서버 폴더에 남기지 않는다
            let _ = remove_dir_low(staging.join(DATABASE_DIR)).await;

            self.tasks.set_step(task_id, TaskStep::Configure);
            manifest.id = new_id.clone();
            manifest.name = new_name.to_owned();
            manifest.created_at = now_rfc3339();
            // 웹훅 주소는 원래 서버에 묶인 비밀값이라 옮길 수 없다 (D-035)
            manifest.discord.clear();
            // 백업 때 걸려 있던 점검은 그 서버의 것이다 (정기 점검 시각과 허용한 사람은 가져간다)
            manifest.maintenance.once.clear();
            manifest.maintenance.closed.clear();
            manifest.eula = Some(EulaConsent {
                accepted: true,
                accepted_at: now_rfc3339(),
            });
            if let Some(java) = manifest.java.as_mut()
                && java.port.is_some()
            {
                // 프록시는 실행 인자로 포트를 준다
                java.port = Some(ports.0);
            }
            manifest.save(&staging.join(INSTANCE_FILE))?;
            let props = staging.join(SERVER_DIR).join("server.properties");
            if manifest.kind == ServerKind::Bedrock {
                let text = std::fs::read_to_string(&props).map_err(|e| CoreError::io(&props, e))?;
                let next = properties::apply(
                    &text,
                    &[
                        ("server-name", new_name.to_owned()),
                        ("server-port", ports.0.to_string()),
                        ("server-portv6", ports.1.to_string()),
                        ("server-udp-ports", ports.0.to_string()),
                    ],
                );
                write_atomic(&props, next.as_bytes()).map_err(|e| CoreError::io(&props, e))?;
            } else if props.is_file() {
                let text = std::fs::read_to_string(&props).map_err(|e| CoreError::io(&props, e))?;
                let next = properties::apply(&text, &[("server-port", ports.0.to_string())]);
                write_atomic(&props, next.as_bytes()).map_err(|e| CoreError::io(&props, e))?;
                // 이 기기의 사용자가 방금 동의했다 (요청에서 확인)
                let eula = staging.join(SERVER_DIR).join("eula.txt");
                let text = format!(
                    "# Accepted by the user in Doteuu Server Engine at {}\n# https://aka.ms/MinecraftEULA\neula=true\n",
                    now_rfc3339()
                );
                write_atomic(&eula, text.as_bytes()).map_err(|e| CoreError::io(&eula, e))?;
            }

            self.tasks.set_step(task_id, TaskStep::Register);
            let dir = self.instance_dir(new_id);
            tokio::fs::rename(&staging, &dir).await.map_err(|e| CoreError::io(&dir, e))?;
            self.instances
                .write()
                .expect("instances lock")
                .insert(new_id.clone(), InstanceRecord { manifest });
            // 백업에 예약이 켜져 있었으면 새 서버도 예약을 따른다
            self.backup_wake.notify_one();
            self.maintenance_after_restore(new_id);
            tracing::info!("restored {} as new server {new_id} ({} files)", path.display(), header.files.len());
            Ok(())
        }
        .await;
        if result.is_err() {
            let _ = remove_dir_low(staging).await;
        }
        result
    }

    /// 반환: 복원 전에 만든 자동 백업 이름
    async fn restore_over(
        &self,
        task_id: &str,
        id: &InstanceId,
        path: &Path,
        runtime: &Arc<InstanceRuntime>,
        platform: Option<BedrockPlatform>,
        restore_db: Option<&str>,
    ) -> CoreResult<String> {
        let instances_dir = self.data_root.instances_dir();
        let dir = self.instance_dir(id);
        let restoring = instances_dir.join(format!("{RESTORING_PREFIX}{id}"));
        let replaced = instances_dir.join(format!("{REPLACED_PREFIX}{id}"));

        // 1. 지금 상태를 먼저 남긴다. 이 백업의 진행률은 복원 작업에 섞지 않는다.
        self.tasks.set_step(task_id, TaskStep::SafetyBackup);
        let (safety, _, _) = self
            .run_backup("", id, runtime, false, &CreateBackup::default(), BackupReason::BeforeRestore)
            .await?;

        let result = async {
            // 2. 새 내용을 옆 폴더에 풀고 검증한다
            let (_, mut manifest) = self.unpack(task_id, path, &restoring, platform).await?;

            // 3. 이 기기에 묶인 값(ID, 웹훅, 동의 기록, 포트)은 지금 것을 유지한다
            self.tasks.set_step(task_id, TaskStep::Configure);
            let current = self
                .instances
                .read()
                .expect("instances lock")
                .get(id)
                .map(|r| r.manifest.clone())
                .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
            manifest.id = id.clone();
            manifest.created_at = current.created_at.clone();
            manifest.discord = current.discord.clone();
            // 점검은 지금의 결정이다: 백업 때의 점검이 되살아나거나, 걸어 둔 점검이 사라지면 안 된다
            manifest.maintenance = current.maintenance.clone();
            manifest.eula = current.eula.clone().or(manifest.eula);
            if let (Some(java), Some(now)) = (manifest.java.as_mut(), current.java.as_ref()) {
                java.port = now.port;
            }
            manifest.save(&restoring.join(INSTANCE_FILE))?;
            let props = restoring.join(SERVER_DIR).join("server.properties");
            if props.is_file()
                && let Ok((_, current_props, _)) = self.read_server_properties(id)
            {
                let text = std::fs::read_to_string(&props).map_err(|e| CoreError::io(&props, e))?;
                let keep: Vec<(&str, String)> = PORT_KEYS
                    .iter()
                    .filter_map(|k| properties::get(&current_props, k).map(|v| (*k, v.to_owned())))
                    .collect();
                let next = properties::apply(&text, &keep);
                write_atomic(&props, next.as_bytes()).map_err(|e| CoreError::io(&props, e))?;
            }

            // 4. 데이터베이스 (고른 경우). 덤프는 서버 폴더에 남기지 않는다
            let dumps = restoring.join(DATABASE_DIR);
            let mut imported = None;
            if let Some(db) = restore_db {
                self.tasks.set_step(task_id, TaskStep::Database);
                imported = Some(self.import_database_file(db, &dumps.join(format!("{db}.sql"))).await?);
            }
            let _ = remove_dir_low(dumps).await;

            // 5. 바꿔 넣는다
            self.tasks.set_step(task_id, TaskStep::Register);
            if let Err(e) = self.swap_instance_dir(id, &dir, &restoring, &replaced).await {
                if let (Some(db), Some(dump)) = (restore_db, imported.as_deref())
                    && let Err(back) = self.put_database_back(db, dump).await
                {
                    tracing::error!("cannot put database {db} back from {dump}: {back}");
                }
                return Err(e);
            }
            self.instances
                .write()
                .expect("instances lock")
                .insert(id.clone(), InstanceRecord { manifest });
            // 실행 상태·접속 기록·월드 집계는 새 폴더에서 다시 읽는다
            self.runtimes.lock().expect("runtimes lock").remove(id);
            self.histories.forget(id);
            self.world_census.lock().expect("census lock").remove(id);
            self.backup_wake.notify_one();
            self.maintenance_after_restore(id);
            Ok(())
        }
        .await;

        let _ = remove_dir_low(restoring).await;
        if result.is_ok() {
            let _ = remove_dir_low(replaced).await;
        }
        result.map(|()| safety)
    }

    /// 지금 폴더를 비키고 새 폴더를 넣는다. 넣지 못하면 원래 폴더를 되돌린다.
    async fn swap_instance_dir(
        &self,
        id: &InstanceId,
        dir: &Path,
        restoring: &Path,
        replaced: &Path,
    ) -> CoreResult<()> {
        let _guard = self.external_ops.lock().await;
        // 기록 파일이 열려 있으면 Windows에서 폴더를 옮길 수 없다
        self.histories.flush();
        let log_dir = dir.join("logs");
        let logs = Arc::clone(&self.logs);
        let closing = log_dir.clone();
        let _ = tokio::task::spawn_blocking(move || logs.close_dir(&closing)).await;
        let result = async {
            if let Err(e) = move_with_retry(dir, replaced).await {
                tracing::warn!("cannot move server folder aside for restore: {e}");
                return Err(CoreError::Conflict(
                    "server folder is in use; close programs using it and try again".into(),
                ));
            }
            if let Err(e) = move_with_retry(restoring, dir).await {
                tracing::warn!("cannot move restored folder into place for {id}: {e}");
                if let Err(back) = move_with_retry(replaced, dir).await {
                    // 다음 엔진 시작 때 `.replaced-`를 되돌린다
                    tracing::error!("cannot put the original folder back for {id}: {back}");
                }
                return Err(CoreError::io(dir, e));
            }
            Ok(())
        }
        .await;
        self.logs.release_dir(&log_dir);
        result
    }

    /// 백업을 `dest`에 풀고(해시 검증), 필요하면 같은 버전의 공식 서버 파일을 채운다.
    /// 반환: (백업 매니페스트, 백업 안의 `instance.toml`)
    async fn unpack(
        &self,
        task_id: &str,
        path: &Path,
        dest: &Path,
        platform: Option<BedrockPlatform>,
    ) -> CoreResult<(BackupManifest, InstanceManifest)> {
        if dest.exists() {
            remove_dir_low(dest.to_owned()).await.map_err(|e| CoreError::io(dest, e))?;
        }
        self.tasks.set_step(task_id, TaskStep::Install);
        let header = {
            let (from, to) = (path.to_owned(), dest.to_owned());
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let job = tokio::task::spawn_blocking(move || {
                let _low = BackgroundPriority::enter();
                backup::extract_archive(&from, &to, &mut |done, total| {
                    let _ = tx.send((done, total));
                })
            });
            while let Some((done, total)) = rx.recv().await {
                self.tasks
                    .update(task_id, |t| t.progress = Some(Progress { done, total: Some(total) }));
            }
            job.await
                .map_err(|e| CoreError::Internal(format!("background job failed: {e}")))??
        };
        let manifest = InstanceManifest::load(&dest.join(INSTANCE_FILE))?;
        if manifest.kind == ServerKind::Java {
            // 서버 프로그램: 뺀 백업이면 같은 빌드(모드 서버는 같은 로더 판)를 받아 넣는다
            let server = dest.join(SERVER_DIR);
            if header.server_software == ServerSoftware::Excluded || !backup_java::software_present(&manifest.source, &server) {
                backup_java::restore_server_jar(self, task_id, &manifest.source, &server).await?;
            }
            // 자바 런타임이 이 기기에 없으면 설치한다 (다른 PC로 옮긴 백업)
            if let Some(java) = &manifest.java {
                self.ensure_java_runtime(task_id, http_client()?, java.major).await?;
            }
            return Ok((header, manifest));
        }
        let platform = platform.ok_or_else(|| {
            CoreError::Unsupported("Bedrock Dedicated Server cannot run on this platform".into())
        })?;
        if header.server_software == ServerSoftware::Excluded {
            let version = manifest
                .source
                .version
                .clone()
                .or_else(|| header.instance.version.clone())
                .ok_or_else(|| CoreError::InvalidFile {
                    path: path.to_owned(),
                    message: "the backup does not say which server version it needs".into(),
                })?;
            let channel = manifest.source.channel.unwrap_or(Channel::Release);
            let zip = self.official_zip(task_id, &version, channel, platform).await?;
            self.tasks.set_step(task_id, TaskStep::Install);
            let server = dest.join(SERVER_DIR);
            tokio::task::spawn_blocking(move || {
                let _low = BackgroundPriority::enter();
                backup::extract_missing(&zip, &server)?;
                bedrock::ensure_executable(&server, platform)
            })
            .await
            .map_err(|e| CoreError::Internal(format!("background job failed: {e}")))??;
        }
        Ok((header, manifest))
    }

    /// 같은 버전의 공식 서버 zip (캐시에 없으면 공식 주소에서 받는다)
    pub(super) async fn official_zip(
        &self,
        task_id: &str,
        version: &str,
        channel: Channel,
        platform: BedrockPlatform,
    ) -> CoreResult<std::path::PathBuf> {
        let release = BedrockRelease::official(version, channel, platform)?;
        let zip = self.data_root.downloads_dir().join(release.cache_file_name());
        if zip.is_file() && check_zip(&zip, platform).await.is_ok() {
            return Ok(zip);
        }
        let _ = tokio::fs::remove_file(&zip).await;
        self.tasks.set_step(task_id, TaskStep::Download);
        let downloaded = download_to(http_client()?, &release.url, &zip, task_id, |done, total| {
            self.tasks
                .update(task_id, |t| t.progress = Some(Progress { done, total }));
        })
        .await;
        if let Err(e) = downloaded {
            return Err(CoreError::Network(format!(
                "cannot download Bedrock server {version} from the official site ({e}). \
                 Upload bedrock-server-{version}.zip on the new server screen, then try again"
            )));
        }
        self.tasks.set_step(task_id, TaskStep::Verify);
        if let Err(e) = check_zip(&zip, platform).await {
            let _ = tokio::fs::remove_file(&zip).await;
            return Err(e);
        }
        Ok(zip)
    }
}

/// "<원래 이름> 복원" (이름 길이 제한 안에서)
fn default_name(original: &str) -> String {
    let base: String = original.replace(';', "").chars().take(MAX_NAME_CHARS - 3).collect();
    format!("{} 복원", base.trim())
}

async fn check_zip(path: &Path, platform: BedrockPlatform) -> CoreResult<()> {
    let p = path.to_owned();
    tokio::task::spawn_blocking(move || {
        if !bedrock::looks_like_zip(&p) {
            return Err(CoreError::InvalidFile {
                path: p.clone(),
                message: "not a zip file".into(),
            });
        }
        bedrock::verify_zip(&p, platform)
    })
    .await
    .map_err(|e| CoreError::Internal(format!("background job failed: {e}")))?
}

pub(super) async fn remove_dir_low(dir: std::path::PathBuf) -> std::io::Result<()> {
    tokio::task::spawn_blocking(move || {
        let _low = BackgroundPriority::enter();
        match std::fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    })
    .await
    .unwrap_or_else(|e| Err(std::io::Error::other(e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_names_fit_the_limit() {
        assert_eq!(default_name("내 서버"), "내 서버 복원");
        let long = "가".repeat(40);
        let name = default_name(&long);
        assert!(name.chars().count() <= MAX_NAME_CHARS);
        assert!(validate_name(&name).is_ok());
        assert_eq!(default_name("a;b"), "ab 복원");
    }
}
