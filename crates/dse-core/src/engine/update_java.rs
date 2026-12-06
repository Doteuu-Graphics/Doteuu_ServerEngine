//! 자바 서버 버전 업데이트 (M6-c). 명세: docs/specs/M6_JAVA.md §11.3
//!
//! 정지 상태에서만, 사람만(`Admin`) 한다. 순서: 새 버전·빌드 확인 → 공식 jar 받기(캐시, 해시 확인) →
//! 필요한 자바 런타임 설치 → **업데이트 전 자동 백업**(`beforeUpdate`) → `server.jar`만 바꿔 넣기 →
//! `instance.toml`의 버전·빌드·자바 버전·권장 플래그 기록. 월드·플러그인·설정은 그대로 두고, 서버가 다음 시작 때
//! 월드를 새 버전으로 바꾼다. 마인크래프트는 월드를 이전 버전으로 되돌리지 못하므로 낮은 버전으로는 바꾸지 않는다
//! (되돌리기는 `beforeUpdate` 백업 복원).
//!
//! 모드 서버(Fabric·NeoForge·Forge)는 `server.jar` 대신 로더 설치 파일을 다시 실행한다. 이전 판의 `libraries/`는
//! 옆으로 비켜 두었다가 설치가 끝나면 지운다 (실패하면 되돌린다). 모드는 게임 버전에 묶여 있으므로 업데이트 확인은
//! 지금 게임 버전의 새 로더 판만 본다 — 게임 버전은 사용자가 직접 골라야 바뀐다.

use std::sync::Arc;

use serde_json::json;

use super::{Engine, backup::CreateBackup, logs::actor, update::{UpdateCheck, UpdateInstance}};
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    backup::BackupReason,
    instance::{Channel, INSTANCE_FILE, JavaSoftware, SERVER_DIR, Source},
    provision::{http_client, java::{self, JavaRelease}, mod_loader},
    runtime::InstanceRuntime,
    task::{TaskInfo, TaskKind, TaskStep},
};

/// 버전·빌드 표시 (`26.3 #263`, 모드 서버는 `26.3 (0.20.1)`)
fn label(software: JavaSoftware, version: Option<&str>, build: Option<&str>) -> Option<String> {
    let v = version?;
    Some(match build {
        Some(b) if software.is_mod_server() => format!("{v} ({b})"),
        Some(b) => format!("{v} #{b}"),
        None => v.to_owned(),
    })
}

/// `target`이 `current`보다 새것인지 (버전이 같으면 빌드 번호·로더 판으로)
pub(super) fn is_newer(current: &Source, target: &JavaRelease) -> bool {
    let Some(cv) = current.version.as_deref() else { return true };
    match java::compare_versions(&target.version, cv) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => {
            // `263`, `0.20.1`, `26.3.0.119`, `21.0.0-beta` 모두 숫자 부분끼리 비교한다
            let num = |b: Option<&str>| b.map_or("0", |b| b.split(['-', '+']).next().unwrap_or("0")).to_owned();
            java::compare_versions(&num(target.build.as_deref()), &num(current.build.as_deref())) == std::cmp::Ordering::Greater
        }
    }
}

impl Engine {
    pub(super) async fn check_java_update(&self, source: Source) -> CoreResult<UpdateCheck> {
        let software = source.software.unwrap_or(JavaSoftware::Vanilla);
        let latest = if software.is_mod_server() {
            mod_loader::resolve(http_client()?, software, source.version.as_deref(), None).await?
        } else {
            java::resolve(http_client()?, software, None).await?
        };
        let cached = self.data_root.downloads_dir().join("java").join(latest.cache_file_name()).is_file();
        Ok(UpdateCheck {
            update_available: is_newer(&source, &latest),
            current: source.version.clone(),
            latest: latest.version.clone(),
            channel: Channel::Release,
            cached,
            current_build: source.build.clone(),
            latest_build: latest.build.clone(),
        })
    }

    /// 자바 업데이트 작업을 시작한다 (권한·사람 확인은 호출 측)
    pub(super) fn start_java_update(
        self: &Arc<Self>,
        who: &Principal,
        id: &InstanceId,
        source: Source,
        req: UpdateInstance,
    ) -> CoreResult<TaskInfo> {
        for v in [&req.version, &req.loader].into_iter().flatten() {
            if !java::is_valid_version(v) {
                return Err(CoreError::InvalidInput(format!("invalid version: {v}")));
            }
        }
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
            let software = source.software.unwrap_or(JavaSoftware::Vanilla);
            let from = label(software, source.version.as_deref(), source.build.as_deref());
            let result = engine.run_java_update(&task_id, &id, &runtime, source, req).await;
            runtime.unlock_after_backup();
            engine.backups_running.lock().expect("backups lock").remove(&id);
            match result {
                Ok((to, safety)) => {
                    engine.tasks.update(&task_id, |t| t.detail = Some(to.clone()));
                    engine.tasks.succeed(&task_id);
                    engine.admin_log_by(&by, &id, "server.update", json!({ "from": from, "to": to, "safetyBackup": safety }));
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

    async fn run_java_update(
        &self,
        task_id: &str,
        id: &InstanceId,
        runtime: &Arc<InstanceRuntime>,
        source: Source,
        req: UpdateInstance,
    ) -> CoreResult<(String, String)> {
        // 1. 버전과 공식 파일, 자바 런타임
        self.tasks.set_step(task_id, TaskStep::Resolve);
        let software = source.software.unwrap_or(JavaSoftware::Vanilla);
        let release = if software.is_mod_server() {
            let game = req.version.as_deref().or(source.version.as_deref());
            mod_loader::resolve(http_client()?, software, game, req.loader.as_deref()).await?
        } else {
            java::resolve(http_client()?, software, req.version.as_deref()).await?
        };
        let to = label(software, Some(&release.version), release.build.as_deref()).unwrap_or_default();
        if !is_newer(&source, &release) {
            return Err(CoreError::Conflict(format!(
                "{to} is not newer than the current version; restore a backup to go back"
            )));
        }
        let files = self.server_files_for(task_id, &release).await?;

        // 2. 지금 상태를 남긴다 (새 버전이 월드를 바꾸면 되돌릴 길은 이 백업뿐이다)
        self.tasks.set_step(task_id, TaskStep::SafetyBackup);
        let (safety, _, _) = self
            .run_backup("", id, runtime, false, &CreateBackup::default(), BackupReason::BeforeUpdate)
            .await?;

        // 3. 서버 프로그램을 바꿔 넣는다
        self.tasks.set_step(task_id, TaskStep::Install);
        let server = self.instance_dir(id).join(SERVER_DIR);
        if software.is_mod_server() {
            self.reinstall_mod_loader(task_id, &release, &files, &server).await?;
        } else {
            self.put_server_files(task_id, &release, &files, &server).await?;
        }

        // 4. 기록
        self.tasks.set_step(task_id, TaskStep::Register);
        let mut instances = self.instances.write().expect("instances lock");
        let record = instances.get_mut(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        let mut manifest = record.manifest.clone();
        manifest.source.version = Some(release.version.clone());
        manifest.source.build = release.build.clone();
        if let Some(java) = manifest.java.as_mut() {
            java.major = release.java_major;
            if software == JavaSoftware::Paper {
                java.flags = release.flags.clone();
            }
        }
        manifest.save(&self.instance_dir(id).join(INSTANCE_FILE))?;
        record.manifest = manifest;
        Ok((to, safety))
    }

    /// 모드 로더를 다시 설치한다. 이전 판의 `libraries/`는 비켜 두었다가 성공하면 지우고, 실패하면 되돌린다.
    async fn reinstall_mod_loader(
        &self,
        task_id: &str,
        release: &JavaRelease,
        files: &super::create_java::ServerFiles,
        server: &std::path::Path,
    ) -> CoreResult<()> {
        let libraries = server.join("libraries");
        let aside = server.join(".libraries-old");
        if aside.exists() {
            let _ = super::restore::remove_dir_low(aside.clone()).await;
        }
        let moved = libraries.is_dir();
        if moved {
            tokio::fs::rename(&libraries, &aside).await.map_err(|e| {
                CoreError::Conflict(format!("libraries folder is in use; close programs using it and try again ({e})"))
            })?;
        }
        match self.put_server_files(task_id, release, files, server).await {
            Ok(()) => {
                if moved {
                    let _ = super::restore::remove_dir_low(aside).await;
                }
                Ok(())
            }
            Err(e) => {
                if moved {
                    let _ = super::restore::remove_dir_low(libraries.clone()).await;
                    let _ = tokio::fs::rename(&aside, &libraries).await;
                }
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{instance::SourceType, provision::java::FileHash};

    fn release(version: &str, build: Option<&str>) -> JavaRelease {
        JavaRelease {
            software: JavaSoftware::Paper,
            version: version.into(),
            build: build.map(Into::into),
            url: String::new(),
            hash: FileHash::Sha256(String::new()),
            size: None,
            java_major: 25,
            flags: Vec::new(),
            vanilla: None,
        }
    }

    #[test]
    fn newer_means_higher_version_or_build() {
        let current = Source {
            source_type: SourceType::Vanilla,
            channel: None,
            version: Some("26.3".into()),
            software: Some(JavaSoftware::Paper),
            build: Some("263".into()),
        };
        assert!(is_newer(&current, &release("26.3", Some("264"))));
        assert!(is_newer(&current, &release("26.4", Some("1"))));
        assert!(!is_newer(&current, &release("26.3", Some("263"))));
        assert!(!is_newer(&current, &release("26.3", Some("100"))));
        assert!(!is_newer(&current, &release("26.2", Some("999"))));
        assert_eq!(label(JavaSoftware::Paper, Some("26.3"), Some("263")).as_deref(), Some("26.3 #263"));
        assert_eq!(label(JavaSoftware::Fabric, Some("26.3"), Some("0.20.1")).as_deref(), Some("26.3 (0.20.1)"));
        // 로더 판도 숫자 부분끼리 비교한다
        let neo = Source { software: Some(JavaSoftware::NeoForge), build: Some("26.3.0.9".into()), ..current.clone() };
        assert!(is_newer(&neo, &release("26.3", Some("26.3.0.119"))));
        assert!(!is_newer(&neo, &release("26.3", Some("26.3.0.1-beta"))));
    }
}
