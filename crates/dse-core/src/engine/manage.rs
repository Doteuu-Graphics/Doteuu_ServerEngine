//! 서버 이름 변경·삭제·폴더 열기 (M2-4, D-028)
//!
//! 삭제 순서: 시작을 잠근다 → (선택) 월드 사본을 만들고 검증한다 → 폴더를 `.deleting-<id>`로 옮긴다 →
//! 목록에서 뺀다 → 지운다. 사본이나 이동이 실패하면 서버는 그대로 남는다.
//! 지우다 멈춰도 다음 엔진 시작 때 남은 폴더를 마저 지운다.

use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use serde::{Deserialize, Serialize};

use super::Engine;
use crate::{
    CoreError, CoreResult, InstanceId, InstanceSummary, Principal,
    authz::{Access, authorize},
    events::EngineEvent,
    instance::{INSTANCE_FILE, SERVER_DIR, validate_name},
    provision::{properties, settings},
    util::{BackgroundPriority, now_rfc3339, write_atomic},
};

/// 지우는 중인 서버 폴더 이름 앞부분
pub(super) const DELETING_PREFIX: &str = ".deleting-";
/// 삭제 전 월드 사본을 두는 `backups/` 아래 폴더
pub(super) const WORLD_COPIES_DIR: &str = "deleted-worlds";
/// 만들다 만 사본 폴더 이름 앞부분
pub(super) const PARTIAL_PREFIX: &str = ".partial-";

/// 사본에 함께 넣는 서버 설정 파일 (복구할 때 필요)
const COPIED_FILES: [&str; 3] = ["server.properties", "allowlist.json", "permissions.json"];
/// 백신·탐색기가 파일을 잠깐 잡고 있을 때 폴더 이동을 다시 시도하는 횟수
const MOVE_ATTEMPTS: u32 = 5;
const MOVE_RETRY: Duration = Duration::from_millis(200);

/// 셸이 등록하는 폴더 열기 함수. 데스크톱 앱만 등록한다.
pub type OpenFolder = Box<dyn Fn(&Path) -> io::Result<()> + Send + Sync>;

pub(super) struct FolderOpener(pub(super) OpenFolder);

impl std::fmt::Debug for FolderOpener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FolderOpener")
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameInstance {
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenamedInstance {
    pub instance: InstanceSummary,
    /// 실행 중이라 게임에 보이는 이름은 재시작 후 바뀐다
    pub restart_required: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteInstance {
    /// 서버 이름을 그대로 입력한 값
    pub confirm_name: String,
    /// 값을 빠뜨려도 안전한 쪽(사본 만들기)으로 동작한다
    #[serde(default = "keep_world_default")]
    pub keep_world: bool,
}

fn keep_world_default() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldCopy {
    pub path: PathBuf,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletedInstance {
    /// 월드가 없거나 사본을 원하지 않았으면 없다
    pub world_copy: Option<WorldCopy>,
    /// 일부 파일을 아직 못 지웠다. 다음 엔진 시작 때 마저 지운다.
    pub cleanup_pending: bool,
}

impl Engine {
    /// 앱의 이름과 게임에 보이는 `server-name`을 함께 바꾼다.
    pub async fn rename_instance(
        &self,
        who: &Principal,
        id: &InstanceId,
        req: RenameInstance,
    ) -> CoreResult<RenamedInstance> {
        authorize(who, Access::Manage)?;
        if self.java_source(id).is_some() {
            // 자바는 앱의 이름만 바꾼다 (서버 목록 문구는 설정의 motd)
            let name = validate_name(&req.name)?;
            self.save_manifest_name(id, &name)?;
            self.admin_log(who, id, "server.rename", serde_json::json!({ "name": name }));
            return Ok(RenamedInstance { instance: self.get_instance(who, id)?, restart_required: false });
        }
        self.ensure_bedrock(id)?;
        let name = validate_name(&req.name)?;
        settings::validate_change("server-name", &name)?;

        let _guard = self.external_ops.lock().await;
        let (path, text, _) = self.read_server_properties(id)?;
        let changed = properties::get(&text, "server-name") != Some(name.as_str());
        if changed {
            let next = properties::apply(&text, &[("server-name", name.clone())]);
            write_atomic(&path, next.as_bytes()).map_err(|e| CoreError::io(&path, e))?;
        }
        if let Err(e) = self.save_manifest_name(id, &name) {
            // 두 이름이 어긋나지 않도록 되돌린다
            if changed {
                write_atomic(&path, text.as_bytes()).map_err(|e| CoreError::io(&path, e))?;
            }
            return Err(e);
        }
        self.admin_log(who, id, "server.rename", serde_json::json!({ "name": name }));
        let (_, text, revision) = self.read_server_properties(id)?;
        let restart_required = self.properties_view(id, text, revision).restart_required;
        Ok(RenamedInstance {
            instance: self.get_instance(who, id)?,
            restart_required,
        })
    }

    fn save_manifest_name(&self, id: &InstanceId, name: &str) -> CoreResult<()> {
        let mut instances = self.instances.write().expect("instances lock");
        let record = instances
            .get_mut(id)
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        if record.manifest.name == name {
            return Ok(());
        }
        let mut manifest = record.manifest.clone();
        manifest.name = name.to_owned();
        manifest.save(&self.instance_dir(id).join(INSTANCE_FILE))?;
        record.manifest = manifest;
        Ok(())
    }

    /// 서버 삭제. 정지 상태에서만, 이름을 정확히 입력해야 한다.
    pub async fn delete_instance(
        &self,
        who: &Principal,
        id: &InstanceId,
        req: DeleteInstance,
    ) -> CoreResult<DeletedInstance> {
        authorize(who, Access::Admin)?;
        let name = self
            .instances
            .read()
            .expect("instances lock")
            .get(id)
            .map(|r| r.manifest.name.clone())
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        if req.confirm_name != name {
            return Err(CoreError::InvalidInput("server name does not match".into()));
        }
        let runtime = self.runtime(id);
        {
            let _guard = self.external_ops.lock().await;
            // 백업 목록 잠금 안에서 삭제 잠금을 걸어 새 백업이 끼어들지 못하게 한다
            let backups = self.backups_running.lock().expect("backups lock");
            if backups.contains_key(id) {
                return Err(CoreError::Conflict("wait until the backup finishes".into()));
            }
            runtime.lock_for_delete()?;
        }
        let result = self.finish_delete(id, req.keep_world).await;
        match &result {
            Ok(done) => self.engine_admin_log(
                who,
                "instance.delete",
                serde_json::json!({ "id": id.as_str(), "name": name, "worldCopy": done.world_copy.is_some() }),
            ),
            Err(_) => runtime.unlock_after_failed_delete(),
        }
        result
    }

    async fn finish_delete(&self, id: &InstanceId, keep_world: bool) -> CoreResult<DeletedInstance> {
        let dir = self.instance_dir(id);
        let world_copy = if keep_world {
            let source = dir.clone();
            let root = self.data_root.backups_dir().join(WORLD_COPIES_DIR);
            let label = id.to_string();
            run_blocking(move || make_world_copy(&source, &root, &label)).await?
        } else {
            None
        };

        let trash = self.data_root.instances_dir().join(format!("{DELETING_PREFIX}{id}"));
        {
            let _guard = self.external_ops.lock().await;
            // 기록 파일이 열려 있으면 Windows에서 폴더를 옮길 수 없다
            self.histories.flush();
            let log_dir = dir.join("logs");
            let logs = Arc::clone(&self.logs);
            let closing = log_dir.clone();
            let _ = tokio::task::spawn_blocking(move || logs.close_dir(&closing)).await;
            let moved = move_with_retry(&dir, &trash).await;
            self.logs.release_dir(&log_dir);
            if let Err(e) = moved {
                tracing::warn!("cannot move server folder for deletion: {e}");
                if let Some(copy) = &world_copy {
                    let path = copy.path.clone();
                    let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(path)).await;
                }
                return Err(CoreError::Conflict(
                    "server folder is in use; close programs using it and try again".into(),
                ));
            }
            self.instances.write().expect("instances lock").remove(id);
            self.runtimes.lock().expect("runtimes lock").remove(id);
            self.histories.forget(id);
            self.forget_discord(id);
        }
        let _ = self.events.send(EngineEvent::InstanceRemoved {
            instance_id: id.clone(),
        });

        let removed = tokio::task::spawn_blocking(move || {
            let _low = BackgroundPriority::enter();
            std::fs::remove_dir_all(&trash)
        })
        .await;
        let cleanup_pending = !matches!(removed, Ok(Ok(())));
        if cleanup_pending {
            tracing::warn!("server folder {id} was not fully removed; will retry at next start");
        }
        Ok(DeletedInstance {
            world_copy,
            cleanup_pending,
        })
    }

    /// 셸이 시작할 때 한 번 등록한다. 등록하지 않은 셸(Headless)은 폴더 열기를 제공하지 않는다.
    pub fn set_folder_opener(&self, opener: OpenFolder) {
        let _ = self.folder_opener.set(FolderOpener(opener));
    }

    pub(super) fn can_open_folder(&self, who: &Principal) -> bool {
        *who == Principal::LocalUi && self.folder_opener.get().is_some()
    }

    /// 엔진 데이터 폴더(설정·서버·백업이 있는 곳)를 파일 탐색기로 연다. 이 기기 앞의 사용자만 쓸 수 있다.
    pub fn open_data_folder(&self, who: &Principal) -> CoreResult<()> {
        authorize(who, Access::Read)?;
        if *who != Principal::LocalUi {
            return Err(CoreError::PermissionDenied);
        }
        let opener = self
            .folder_opener
            .get()
            .ok_or_else(|| CoreError::Unsupported("opening folders needs the desktop app".into()))?;
        let dir = std::path::absolute(self.data_root.path()).map_err(|e| CoreError::io(self.data_root.path(), e))?;
        (opener.0)(&dir).map_err(|e| CoreError::io(&dir, e))
    }

    /// 서버 폴더를 이 기기의 파일 탐색기로 연다. 이 기기 앞의 사용자만 쓸 수 있다.
    pub fn open_server_folder(&self, who: &Principal, id: &InstanceId) -> CoreResult<()> {
        authorize(who, Access::Read)?;
        if *who != Principal::LocalUi {
            return Err(CoreError::PermissionDenied);
        }
        self.get_instance(who, id)?;
        let opener = self
            .folder_opener
            .get()
            .ok_or_else(|| CoreError::Unsupported("opening folders needs the desktop app".into()))?;
        let dir = self.instance_dir(id).join(SERVER_DIR);
        let dir = std::path::absolute(&dir).map_err(|e| CoreError::io(&dir, e))?;
        if !dir.is_dir() {
            return Err(CoreError::InvalidFile {
                path: dir,
                message: "server folder not found".into(),
            });
        }
        (opener.0)(&dir).map_err(|e| CoreError::io(&dir, e))
    }
}

async fn run_blocking<T: Send + 'static>(
    job: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> CoreResult<T> {
    tokio::task::spawn_blocking(job)
        .await
        .map_err(|e| CoreError::Internal(format!("background job failed: {e}")))?
}

pub(super) async fn move_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    let mut attempt = 1;
    loop {
        match tokio::fs::rename(from, to).await {
            Ok(()) => return Ok(()),
            Err(e) if attempt >= MOVE_ATTEMPTS => return Err(e),
            Err(_) => {
                attempt += 1;
                tokio::time::sleep(MOVE_RETRY).await;
            }
        }
    }
}

/// 월드와 설정 파일을 `root/<id>-<시각>/`에 복사하고 원본과 대조한다. 월드가 없으면 `None`.
fn make_world_copy(instance_dir: &Path, root: &Path, label: &str) -> CoreResult<Option<WorldCopy>> {
    let _low = BackgroundPriority::enter();
    let server = instance_dir.join(SERVER_DIR);
    let worlds = server.join("worlds");
    let has_world = std::fs::read_dir(&worlds).is_ok_and(|mut d| d.next().is_some());
    if !has_world {
        return Ok(None);
    }
    let folder = format!("{label}-{}", now_rfc3339().replace(':', "-"));
    let done = root.join(&folder);
    let partial = root.join(format!("{PARTIAL_PREFIX}{folder}"));

    let result = (|| -> CoreResult<u64> {
        std::fs::create_dir_all(&partial).map_err(|e| CoreError::io(&partial, e))?;
        let copied = partial.join("worlds");
        copy_tree(&worlds, &copied).map_err(|e| CoreError::io(&worlds, e))?;
        let source = tree_stats(&worlds).map_err(|e| CoreError::io(&worlds, e))?;
        let target = tree_stats(&copied).map_err(|e| CoreError::io(&copied, e))?;
        if source != target {
            return Err(CoreError::Internal("world copy does not match the original".into()));
        }
        for name in COPIED_FILES {
            let from = server.join(name);
            if from.is_file() {
                std::fs::copy(&from, partial.join(name)).map_err(|e| CoreError::io(&from, e))?;
            }
        }
        let manifest = instance_dir.join(INSTANCE_FILE);
        std::fs::copy(&manifest, partial.join(INSTANCE_FILE)).map_err(|e| CoreError::io(&manifest, e))?;
        std::fs::rename(&partial, &done).map_err(|e| CoreError::io(&done, e))?;
        Ok(source.1)
    })();

    match result {
        Ok(bytes) => Ok(Some(WorldCopy { path: done, bytes })),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&partial);
            Err(e)
        }
    }
}

/// 폴더 복사. 링크는 따라가지 않고 오류로 처리해 폴더 밖의 파일을 끌어오지 않는다.
fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_symlink() {
            return Err(io::Error::other(format!(
                "world folder contains a link: {}",
                entry.path().display()
            )));
        } else if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// (파일 수, 전체 바이트)
fn tree_stats(dir: &Path) -> io::Result<(u64, u64)> {
    let (mut files, mut bytes) = (0, 0);
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            let (f, b) = tree_stats(&entry.path())?;
            files += f;
            bytes += b;
        } else {
            files += 1;
            bytes += entry.metadata()?.len();
        }
    }
    Ok((files, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_copy_contains_world_and_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let instance = tmp.path().join("instance");
        let world = instance.join(SERVER_DIR).join("worlds").join("월드").join("db");
        std::fs::create_dir_all(&world).unwrap();
        std::fs::write(world.join("000001.ldb"), vec![7u8; 4096]).unwrap();
        std::fs::write(instance.join(SERVER_DIR).join("server.properties"), "a=1\r\n").unwrap();
        std::fs::write(instance.join(INSTANCE_FILE), "id = 'x'\n").unwrap();

        let root = tmp.path().join("copies");
        let copy = make_world_copy(&instance, &root, "ID").unwrap().unwrap();
        assert_eq!(copy.bytes, 4096);
        assert!(!copy.path.file_name().unwrap().to_string_lossy().contains(':'));
        let saved = std::fs::read(copy.path.join("worlds/월드/db/000001.ldb")).unwrap();
        assert_eq!(saved, vec![7u8; 4096]);
        assert!(copy.path.join("server.properties").is_file());
        assert!(copy.path.join(INSTANCE_FILE).is_file());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    }

    #[test]
    fn empty_world_folder_needs_no_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let instance = tmp.path().join("instance");
        std::fs::create_dir_all(instance.join(SERVER_DIR).join("worlds")).unwrap();
        let root = tmp.path().join("copies");
        assert!(make_world_copy(&instance, &root, "ID").unwrap().is_none());
        assert!(!root.exists());
    }

    #[test]
    fn failed_copy_leaves_no_partial_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let instance = tmp.path().join("instance");
        let worlds = instance.join(SERVER_DIR).join("worlds");
        std::fs::create_dir_all(&worlds).unwrap();
        std::fs::write(worlds.join("level.dat"), "x").unwrap();
        // instance.toml이 없어 복사 도중 실패한다
        let root = tmp.path().join("copies");
        assert!(make_world_copy(&instance, &root, "ID").is_err());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    }
}
