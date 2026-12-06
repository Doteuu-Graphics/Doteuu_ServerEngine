//! 베드락 서버 버전 업데이트 (M2-7, M2 명세 §5.6, D-057)
//!
//! 정지 상태에서만 한다. 순서: 새 버전 확인 → 공식 zip 받기(캐시) → **업데이트 전 자동 백업**(`beforeUpdate`) →
//! `server/` 옆의 `.server-new`에 새 버전을 풀고 지킬 것을 옮긴다 → `server`를 `.server-old`로 비키고 바꿔 넣는다 →
//! `instance.toml`의 버전을 고친다. 바꿔 넣지 못하면 원래 폴더를 되돌리고, 엔진이 그 사이에 멈추면 다음 시작 때 되돌린다.
//!
//! 지키는 것: `worlds/` 전체, `allowlist.json`, `permissions.json`, `server.properties`(새 버전의 기본 파일에 기존 값을 덮어 새 항목은 기본값),
//! 그리고 사용자가 더한 파일(이전 버전의 공식 zip에 없는 파일 — 애드온, 수집 애드온 등). 이전 zip이 캐시에 없으면
//! 새 버전 zip에 없는 파일을 사용자 파일로 본다.

use std::{io, path::Path, sync::Arc};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Engine, backup::CreateBackup, logs::actor, manage::move_with_retry};
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    backup::{BackupReason, OfficialFiles},
    instance::{Channel, INSTANCE_FILE, SERVER_DIR, SourceType},
    provision::{
        bedrock::{self, BedrockPlatform, BedrockRelease},
        http_client, properties,
    },
    runtime::InstanceRuntime,
    task::{TaskInfo, TaskKind, TaskStep},
    util::{BackgroundPriority, write_atomic},
};

/// 새 버전을 준비하는 폴더 (`instances/<id>/.server-new`)
pub(super) const NEW_SERVER_DIR: &str = ".server-new";
/// 바꿔 넣는 동안 비켜 둔 이전 버전 (`instances/<id>/.server-old`)
pub(super) const OLD_SERVER_DIR: &str = ".server-old";
/// 그대로 옮기는 설정 파일
const KEEP_FILES: [&str; 2] = ["allowlist.json", "permissions.json"];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheck {
    pub current: Option<String>,
    pub latest: String,
    pub channel: Channel,
    pub update_available: bool,
    /// 이 기기에 이미 받아 둔 버전이라 다시 받지 않는다
    pub cached: bool,
    /// 자바(Paper·Velocity): 지금 빌드와 최신 빌드. 업데이트 요청에는 `latest`(버전)만 보낸다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_build: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_build: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInstance {
    /// 없으면 최신 버전 (모드 서버는 지금 게임 버전)
    #[serde(default)]
    pub version: Option<String>,
    /// 모드 서버의 로더 판. 없으면 그 게임 버전에 권하는 판.
    #[serde(default)]
    pub loader: Option<String>,
}

impl Engine {
    /// 공식 최신 버전과 비교한다 (사용자가 요청할 때만 네트워크를 쓴다)
    pub async fn check_update(&self, who: &Principal, id: &InstanceId) -> CoreResult<UpdateCheck> {
        authorize(who, Access::Read)?;
        if let Some(source) = self.java_source(id) {
            return self.check_java_update(source).await;
        }
        self.ensure_bedrock(id)?;
        let (current, channel) = self.updatable(id)?;
        let platform = platform()?;
        let latest = bedrock::resolve_latest(http_client()?, channel, platform).await?;
        let cached = self.data_root.downloads_dir().join(latest.cache_file_name()).is_file();
        Ok(UpdateCheck {
            update_available: current.as_deref().is_none_or(|c| newer(&latest.version, c)),
            current,
            latest: latest.version,
            channel,
            cached,
            current_build: None,
            latest_build: None,
        })
    }

    /// 업데이트를 시작한다. 서버가 정지해 있어야 한다.
    pub fn update_instance(self: &Arc<Self>, who: &Principal, id: &InstanceId, req: UpdateInstance) -> CoreResult<TaskInfo> {
        authorize(who, Access::Admin)?;
        // 월드가 새 버전으로 바뀌면 되돌리기 어렵다. 에이전트는 사람 승인(M5) 전까지 할 수 없다.
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        if let Some(source) = self.java_source(id) {
            return self.start_java_update(who, id, source, req);
        }
        self.ensure_bedrock(id)?;
        let (current, channel) = self.updatable(id)?;
        if let Some(v) = &req.version
            && !bedrock::is_valid_version(v)
        {
            return Err(CoreError::InvalidInput(format!("invalid version: {v}")));
        }
        let platform = platform()?;
        let mut running = self.backups_running.lock().expect("backups lock");
        if running.contains_key(id) {
            return Err(CoreError::Conflict("wait until the backup finishes".into()));
        }
        let runtime = self.runtime(id);
        if runtime.lock_for_backup()? {
            return Err(CoreError::Conflict("stop the server before updating it".into()));
        }
        let task = self.tasks.start(TaskKind::Update, Some(id.clone()));
        running.insert(id.clone(), task.id.clone());
        drop(running);

        let engine = Arc::clone(self);
        let (id, task_id, by) = (id.clone(), task.id.clone(), actor(who));
        tokio::spawn(async move {
            let result = engine
                .run_update(&task_id, &id, &runtime, current.clone(), channel, req.version, platform)
                .await;
            runtime.unlock_after_backup();
            engine.backups_running.lock().expect("backups lock").remove(&id);
            match result {
                Ok((version, safety)) => {
                    engine.tasks.update(&task_id, |t| t.detail = Some(version.clone()));
                    engine.tasks.succeed(&task_id);
                    engine.admin_log_by(
                        &by,
                        &id,
                        "server.update",
                        json!({ "from": current, "to": version, "safetyBackup": safety }),
                    );
                }
                Err(e) => {
                    tracing::warn!("updating {id} failed: {e}");
                    engine.tasks.fail(&task_id, &e);
                    engine.admin_log_by(&by, &id, "server.updateFail", json!({ "error": e.to_string() }));
                }
            }
        });
        Ok(task)
    }

    /// 업데이트할 수 있는 서버인지와 (지금 버전, 채널)
    fn updatable(&self, id: &InstanceId) -> CoreResult<(Option<String>, Channel)> {
        self.ensure_bedrock(id)?;
        let instances = self.instances.read().expect("instances lock");
        let source = &instances
            .get(id)
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?
            .manifest
            .source;
        if source.source_type != SourceType::Vanilla {
            return Err(CoreError::Unsupported("only servers installed by the engine can be updated".into()));
        }
        Ok((source.version.clone(), source.channel.unwrap_or(Channel::Release)))
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_update(
        &self,
        task_id: &str,
        id: &InstanceId,
        runtime: &Arc<InstanceRuntime>,
        current: Option<String>,
        channel: Channel,
        wanted: Option<String>,
        platform: BedrockPlatform,
    ) -> CoreResult<(String, String)> {
        // 1. 버전과 공식 zip
        self.tasks.set_step(task_id, TaskStep::Resolve);
        let version = match wanted {
            Some(v) => v,
            None => bedrock::resolve_latest(http_client()?, channel, platform).await?.version,
        };
        if current.as_deref() == Some(version.as_str()) {
            return Err(CoreError::Conflict(format!("the server is already on {version}")));
        }
        let new_zip = self.official_zip(task_id, &version, channel, platform).await?;
        let old_zip = current.as_deref().map(|v| {
            let release = BedrockRelease::official(v, channel, platform).ok();
            release.map(|r| self.data_root.downloads_dir().join(r.cache_file_name()))
        });

        // 2. 지금 상태를 남긴다 (새 버전이 월드를 바꾸면 되돌릴 길은 이 백업뿐이다)
        self.tasks.set_step(task_id, TaskStep::SafetyBackup);
        let (safety, _, _) = self
            .run_backup("", id, runtime, false, &CreateBackup::default(), BackupReason::BeforeUpdate)
            .await?;

        let instance_dir = self.instance_dir(id);
        let server = instance_dir.join(SERVER_DIR);
        let staged = instance_dir.join(NEW_SERVER_DIR);
        let aside = instance_dir.join(OLD_SERVER_DIR);
        let result = async {
            // 3. 새 버전을 옆에 풀고 지킬 것을 옮긴다
            self.tasks.set_step(task_id, TaskStep::Install);
            {
                let (zip, server, staged) = (new_zip.clone(), server.clone(), staged.clone());
                let old_zip = old_zip.flatten().filter(|p| p.is_file());
                tokio::task::spawn_blocking(move || {
                    let _low = BackgroundPriority::enter();
                    if staged.exists() {
                        std::fs::remove_dir_all(&staged).map_err(|e| CoreError::io(&staged, e))?;
                    }
                    bedrock::extract_zip(&zip, &staged)?;
                    bedrock::ensure_executable(&staged, platform)?;
                    let new_official = OfficialFiles::load(&zip)?;
                    let old_official = match old_zip {
                        Some(p) => Some(OfficialFiles::load(&p)?),
                        None => None,
                    };
                    carry_over(&server, &staged, old_official.as_ref(), &new_official)
                })
                .await
                .map_err(|e| CoreError::Internal(format!("background job failed: {e}")))??;
            }

            // 4. 바꿔 넣는다
            self.tasks.set_step(task_id, TaskStep::Register);
            if let Err(e) = move_with_retry(&server, &aside).await {
                return Err(CoreError::Conflict(format!(
                    "the server folder is in use; close programs using it and try again ({e})"
                )));
            }
            if let Err(e) = move_with_retry(&staged, &server).await {
                if let Err(back) = move_with_retry(&aside, &server).await {
                    tracing::error!("cannot put the previous server folder back for {id}: {back}");
                }
                return Err(CoreError::io(&server, e));
            }
            // 5. 버전 기록
            let saved = {
                let mut instances = self.instances.write().expect("instances lock");
                let record = instances
                    .get_mut(id)
                    .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
                let mut manifest = record.manifest.clone();
                manifest.source.version = Some(version.clone());
                manifest
                    .save(&instance_dir.join(INSTANCE_FILE))
                    .map(|()| record.manifest = manifest)
            };
            if let Err(e) = saved {
                // 기록하지 못하면 이전 버전으로 되돌린다 (버전과 파일이 어긋나지 않게)
                let _ = move_with_retry(&server, &staged).await;
                let _ = move_with_retry(&aside, &server).await;
                return Err(e);
            }
            self.world_census.lock().expect("census lock").remove(id);
            Ok(())
        }
        .await;

        let cleanup = move || {
            let _low = BackgroundPriority::enter();
            for dir in [staged, aside] {
                if let Err(e) = std::fs::remove_dir_all(&dir)
                    && e.kind() != io::ErrorKind::NotFound
                {
                    tracing::warn!("cannot remove {}: {e}", dir.display());
                }
            }
        };
        let _ = tokio::task::spawn_blocking(cleanup).await;
        result.map(|()| (version, safety))
    }
}

/// 이전 서버 폴더에서 새 폴더로 지킬 것을 옮긴다
fn carry_over(from: &Path, to: &Path, old_official: Option<&OfficialFiles>, new_official: &OfficialFiles) -> CoreResult<()> {
    let mut files = Vec::new();
    crate::backup::collect_files(from, "", &mut |_, _, _| Ok(true), &mut files).map_err(|e| CoreError::io(from, e))?;
    for file in files {
        let rel = file.name.as_str();
        let keep = rel.starts_with("worlds/")
            || KEEP_FILES.contains(&rel)
            || match old_official {
                // 이전 버전에 없던 파일 = 사용자가 더한 파일
                Some(old) => !old.contains(rel),
                // 이전 zip이 없으면 새 버전에 없는 파일을 사용자 파일로 본다
                None => !new_official.contains(rel),
            };
        if rel == "server.properties" || !keep {
            continue;
        }
        let target = to.join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        std::fs::copy(&file.path, &target).map_err(|e| CoreError::io(&file.path, e))?;
    }
    merge_properties(&from.join("server.properties"), &to.join("server.properties"))
}

/// 새 버전의 `server.properties`에 기존 값을 덮는다. 새로 생긴 항목은 새 버전의 기본값, 주석·순서는 새 파일을 따른다.
fn merge_properties(old: &Path, new: &Path) -> CoreResult<()> {
    let old_text = std::fs::read_to_string(old).map_err(|e| CoreError::io(old, e))?;
    let new_text = match std::fs::read_to_string(new) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(CoreError::io(new, e)),
    };
    let values: Vec<(&str, String)> = properties::entries(&old_text).map(|(k, v)| (k, v.to_owned())).collect();
    let merged = properties::with_newlines_of(&properties::apply(&new_text, &values), &old_text);
    write_atomic(new, merged.as_bytes()).map_err(|e| CoreError::io(new, e))
}

/// 점으로 나눈 숫자 버전 비교: `a`가 `b`보다 높은지
fn newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| v.split('.').map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    parse(a) > parse(b)
}

fn platform() -> CoreResult<BedrockPlatform> {
    BedrockPlatform::current()
        .ok_or_else(|| CoreError::Unsupported("Bedrock Dedicated Server cannot run on this platform".into()))
}

/// 엔진 시작 때: 업데이트가 중간에 멈춰 남은 폴더를 정리한다
pub(super) fn recover_interrupted(instance_dir: &Path) {
    let server = instance_dir.join(SERVER_DIR);
    let staged = instance_dir.join(NEW_SERVER_DIR);
    let aside = instance_dir.join(OLD_SERVER_DIR);
    if aside.exists() {
        if server.exists() {
            let _ = std::fs::remove_dir_all(&aside);
        } else {
            tracing::warn!("restoring the previous server folder in {}", instance_dir.display());
            let _ = std::fs::rename(&aside, &server);
        }
    }
    if staged.exists() {
        let _ = std::fs::remove_dir_all(&staged);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_numerically() {
        assert!(newer("1.26.70.1", "1.26.66.1"));
        assert!(newer("1.27.0.0", "1.26.99.99"));
        assert!(!newer("1.26.66.1", "1.26.66.1"));
        assert!(!newer("1.9.0", "1.10.0"));
    }

    #[test]
    fn properties_keep_old_values_and_gain_new_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let old = tmp.path().join("old.properties");
        let new = tmp.path().join("new.properties");
        std::fs::write(&old, "server-name=내 서버\r\nserver-port=19300\r\nlevel-name=월드\r\n").unwrap();
        std::fs::write(&new, "# new comment\nserver-name=Dedicated Server\nserver-port=19132\nnew-option=true\nlevel-name=Bedrock level\n").unwrap();
        merge_properties(&old, &new).unwrap();
        let text = std::fs::read_to_string(&new).unwrap();
        assert!(text.contains("server-name=내 서버"));
        assert!(text.contains("server-port=19300"));
        assert!(text.contains("level-name=월드"));
        assert!(text.contains("new-option=true"));
        assert!(text.contains("# new comment"));
        assert!(text.contains("\r\n"), "keeps the old line endings");
    }

    #[test]
    fn user_files_and_worlds_are_carried_over() {
        let tmp = tempfile::tempdir().unwrap();
        let (from, to) = (tmp.path().join("old"), tmp.path().join("new"));
        for (path, body) in [
            ("bedrock_server.exe", "old exe"),
            ("server.properties", "level-name=W\n"),
            ("allowlist.json", "[{\"name\":\"a\"}]"),
            ("worlds/W/db/000005.ldb", "world"),
            ("behavior_packs/vanilla_1.20/manifest.json", "old pack"),
            ("behavior_packs/dse_collector/manifest.json", "addon"),
        ] {
            std::fs::create_dir_all(from.join(path).parent().unwrap()).unwrap();
            std::fs::write(from.join(path), body).unwrap();
        }
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(to.join("bedrock_server.exe"), "new exe").unwrap();
        std::fs::write(to.join("server.properties"), "level-name=Bedrock level\nnew-key=1\n").unwrap();
        std::fs::write(to.join("allowlist.json"), "[]").unwrap();

        let zip_of = |entries: &[&str]| {
            let path = tmp.path().join(format!("z{}.zip", entries.len()));
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            for e in entries {
                zip.start_file(*e, zip::write::SimpleFileOptions::default()).unwrap();
            }
            zip.finish().unwrap();
            OfficialFiles::load(&path).unwrap()
        };
        let old = zip_of(&["bedrock_server.exe", "server.properties", "allowlist.json", "behavior_packs/vanilla_1.20/manifest.json"]);
        let new = zip_of(&["bedrock_server.exe", "server.properties", "allowlist.json"]);
        carry_over(&from, &to, Some(&old), &new).unwrap();
        assert_eq!(std::fs::read_to_string(to.join("bedrock_server.exe")).unwrap(), "new exe");
        assert_eq!(std::fs::read_to_string(to.join("worlds/W/db/000005.ldb")).unwrap(), "world");
        assert_eq!(std::fs::read_to_string(to.join("allowlist.json")).unwrap(), "[{\"name\":\"a\"}]");
        assert!(to.join("behavior_packs/dse_collector/manifest.json").is_file(), "user add-on kept");
        assert!(!to.join("behavior_packs/vanilla_1.20").exists(), "old official pack not copied");
        let props = std::fs::read_to_string(to.join("server.properties")).unwrap();
        assert!(props.contains("level-name=W") && props.contains("new-key=1"));
    }

    #[test]
    fn interrupted_swaps_are_recovered() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::create_dir_all(dir.join(OLD_SERVER_DIR)).unwrap();
        std::fs::write(dir.join(OLD_SERVER_DIR).join("x"), "old").unwrap();
        std::fs::create_dir_all(dir.join(NEW_SERVER_DIR)).unwrap();
        recover_interrupted(dir);
        assert_eq!(std::fs::read_to_string(dir.join(SERVER_DIR).join("x")).unwrap(), "old");
        assert!(!dir.join(OLD_SERVER_DIR).exists() && !dir.join(NEW_SERVER_DIR).exists());
    }
}
