//! 자동 백업 예약 실행기 (M3-3, M3 명세 §6, D-053)
//!
//! 엔진 전체에서 타이머 하나만 쓴다: 모든 서버의 다음 예약 시각 중 가장 이른 시각까지 잠들고,
//! 예약을 바꾸면 깨운다. 컴퓨터가 절전에 들어가면 잠든 시간이 멈출 수 있어 최대 1시간마다 벽시계를 다시 본다.
//! 예약 백업은 `scheduled`로 표시하고, 보관 정책은 이 백업에만 적용한다(직접 만든 백업은 지우지 않는다).

use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Engine, backup::CreateBackup};
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    backup::BackupReason,
    instance::{BackupPolicy, INSTANCE_FILE, SERVER_DIR},
    provision::properties,
    schedule,
    util::format_rfc3339_utc,
};

/// 잠들어 있을 최대 시간 (절전 뒤 벽시계 확인)
const MAX_SLEEP: Duration = Duration::from_secs(3600);
/// 서버가 바쁘면(시작·정지 중, 다른 백업) 다시 시도할 때까지
const RETRY_BUSY_SECS: u64 = 5 * 60;
/// 관리 로그·디스코드에 남는 예약 실행 주체
const SCHEDULE_ACTOR: &str = "schedule";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateBackupSchedule {
    pub schedule: String,
    pub every_hours: u32,
    pub at_minutes: u32,
    pub weekday: u8,
    pub utc_offset_minutes: i32,
    pub keep_last: u32,
    #[serde(default)]
    pub keep_daily: u32,
    #[serde(default)]
    pub keep_weekly: u32,
    pub skip_unchanged: bool,
    pub catch_up: bool,
    #[serde(default)]
    pub include_server_software: bool,
    /// 예약 백업을 Google Drive에도 올린다
    #[serde(default)]
    pub cloud_upload: bool,
    #[serde(default = "default_cloud_keep")]
    pub cloud_keep_last: u32,
}

fn default_cloud_keep() -> u32 {
    7
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupScheduleView {
    pub schedule: String,
    pub every_hours: u32,
    pub at_minutes: u32,
    pub weekday: u8,
    pub utc_offset_minutes: i32,
    pub keep_last: u32,
    pub keep_daily: u32,
    pub keep_weekly: u32,
    pub skip_unchanged: bool,
    pub catch_up: bool,
    pub include_server_software: bool,
    pub cloud_upload: bool,
    pub cloud_keep_last: u32,
    pub next_run_at: Option<String>,
    pub last_run_at: Option<String>,
    /// `ok`, `skipped`, `failed`
    pub last_result: Option<String>,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn utc(secs: u64) -> String {
    format_rfc3339_utc(UNIX_EPOCH + Duration::from_secs(secs))
}

fn view(p: &BackupPolicy, now: u64) -> BackupScheduleView {
    BackupScheduleView {
        schedule: p.schedule.clone(),
        every_hours: p.every_hours,
        at_minutes: p.at_minutes,
        weekday: p.weekday,
        utc_offset_minutes: p.utc_offset_minutes,
        keep_last: p.keep_last,
        keep_daily: p.keep_daily,
        keep_weekly: p.keep_weekly,
        skip_unchanged: p.skip_unchanged,
        catch_up: p.catch_up,
        include_server_software: p.include_server_software,
        cloud_upload: p.cloud_upload,
        cloud_keep_last: p.cloud_keep_last,
        // 이미 지났으면 곧 실행한다
        next_run_at: schedule::next_run(p, now).map(|t| utc(t.max(now))),
        last_run_at: p.last_run.map(utc),
        last_result: p.last_result.clone(),
    }
}

impl Engine {
    pub fn backup_schedule(&self, who: &Principal, id: &InstanceId) -> CoreResult<BackupScheduleView> {
        authorize(who, Access::Read)?;
        let instances = self.instances.read().expect("instances lock");
        let record = instances
            .get(id)
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        Ok(view(&record.manifest.backup, now_secs()))
    }

    /// 예약·보관 정책을 바꾼다. 예약 시각이 바뀌면 그때부터 다시 센다.
    pub fn update_backup_schedule(
        &self,
        who: &Principal,
        id: &InstanceId,
        req: UpdateBackupSchedule,
    ) -> CoreResult<BackupScheduleView> {
        authorize(who, Access::Manage)?;
        self.ensure_exists(id)?;
        let now = now_secs();
        let saved = self.update_backup_policy(id, |p| {
            let timing_changed = p.schedule != req.schedule
                || p.every_hours != req.every_hours
                || p.at_minutes != req.at_minutes
                || p.weekday != req.weekday
                || p.utc_offset_minutes != req.utc_offset_minutes;
            let mut next = p.clone();
            next.schedule = req.schedule.clone();
            next.every_hours = req.every_hours;
            next.at_minutes = req.at_minutes;
            next.weekday = req.weekday;
            next.utc_offset_minutes = req.utc_offset_minutes;
            next.keep_last = req.keep_last;
            next.keep_daily = req.keep_daily;
            next.keep_weekly = req.keep_weekly;
            next.skip_unchanged = req.skip_unchanged;
            next.catch_up = req.catch_up;
            next.include_server_software = req.include_server_software;
            next.cloud_upload = req.cloud_upload;
            next.cloud_keep_last = req.cloud_keep_last;
            if timing_changed {
                next.since = Some(now);
            }
            schedule::validate(&next)?;
            *p = next;
            Ok(())
        })?;
        self.admin_log(
            who,
            id,
            "backup.schedule",
            json!({
                "schedule": saved.schedule,
                "everyHours": saved.every_hours,
                "atMinutes": saved.at_minutes,
                "weekday": saved.weekday,
                "keepLast": saved.keep_last,
                "keepDaily": saved.keep_daily,
                "keepWeekly": saved.keep_weekly,
            }),
        );
        self.backup_wake.notify_one();
        Ok(view(&saved, now))
    }

    /// `instance.toml`의 백업 정책을 고쳐 저장한다. 저장한 정책을 돌려준다.
    fn update_backup_policy(
        &self,
        id: &InstanceId,
        f: impl FnOnce(&mut BackupPolicy) -> CoreResult<()>,
    ) -> CoreResult<BackupPolicy> {
        let mut instances = self.instances.write().expect("instances lock");
        let record = instances
            .get_mut(id)
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        let mut manifest = record.manifest.clone();
        f(&mut manifest.backup)?;
        if manifest != record.manifest {
            manifest.save(&self.instance_dir(id).join(INSTANCE_FILE))?;
            record.manifest = manifest;
        }
        Ok(record.manifest.backup.clone())
    }

    /// 예약 백업 실행기(와 월드 초기화 실행기). 셸이 엔진을 연 뒤 한 번 띄운다 (끝나지 않는다).
    pub async fn run_backup_scheduler(self: Arc<Self>) {
        // 월드 초기화 예약도 같은 때 띄운다 (셸은 이 함수 하나만 부른다)
        tokio::spawn(Arc::clone(&self).run_reset_scheduler());
        tokio::spawn(Arc::clone(&self).run_restart_scheduler());
        tokio::spawn(Arc::clone(&self).run_maintenance());
        tokio::spawn(Arc::clone(&self).start_database_if_installed());
        loop {
            let now = now_secs();
            let mut due = Vec::new();
            let mut soonest: Option<u64> = None;
            let mut unanchored = Vec::new();
            {
                let instances = self.instances.read().expect("instances lock");
                let retry = self.backup_retry.lock().expect("retry lock");
                for (id, record) in instances.iter() {
                    let policy = &record.manifest.backup;
                    if policy.schedule != "off" && policy.since.is_none() && policy.last_run.is_none() {
                        unanchored.push(id.clone());
                        continue;
                    }
                    let Some(at) = schedule::next_run(policy, now) else { continue };
                    let at = retry.get(id).map_or(at, |r| at.max(*r));
                    if at <= now {
                        due.push(id.clone());
                    } else {
                        soonest = Some(soonest.map_or(at, |s| s.min(at)));
                    }
                }
            }
            // 손으로 고친 파일처럼 기준 시각이 없으면 지금부터 센다
            for id in unanchored {
                let _ = self.update_backup_policy(&id, |p| {
                    p.since = Some(now);
                    Ok(())
                });
            }
            if !due.is_empty() {
                for id in due {
                    self.scheduled_backup(&id, now).await;
                }
                continue;
            }
            let sleep = soonest.map(|t| Duration::from_secs(t - now).min(MAX_SLEEP));
            tokio::select! {
                () = async {
                    match sleep {
                        Some(d) => tokio::time::sleep(d).await,
                        None => std::future::pending().await,
                    }
                } => {}
                () = self.backup_wake.notified() => {}
            }
        }
    }

    /// 예약 백업 한 번. 어떤 결과든 실행 기록을 남겨 같은 예약이 되풀이되지 않게 한다
    /// (서버가 바쁘면 기록하지 않고 5분 뒤 다시 시도).
    async fn scheduled_backup(self: &Arc<Self>, id: &InstanceId, now: u64) {
        let Some(policy) = self
            .instances
            .read()
            .expect("instances lock")
            .get(id)
            .map(|r| r.manifest.backup.clone())
        else {
            return;
        };
        self.backup_retry.lock().expect("retry lock").remove(id);

        let signature = self.world_signature(id).await;
        if policy.skip_unchanged
            && policy.last_run.is_some()
            && signature.is_some()
            && signature == policy.last_signature
            && !self.players_since(id, policy.last_run.unwrap_or(0))
        {
            self.record_run(id, now, "skipped", signature);
            return;
        }

        let req = CreateBackup {
            include_server_software: policy.include_server_software,
        };
        let handle = match self.spawn_backup(SCHEDULE_ACTOR.to_owned(), id, req, BackupReason::Scheduled) {
            Ok((_, handle)) => handle,
            Err(CoreError::Conflict(reason)) => {
                tracing::info!("scheduled backup of {id} postponed: {reason}");
                self.backup_retry
                    .lock()
                    .expect("retry lock")
                    .insert(id.clone(), now + RETRY_BUSY_SECS);
                return;
            }
            Err(e) => {
                tracing::warn!("scheduled backup of {id} could not start: {e}");
                self.admin_log_by(SCHEDULE_ACTOR, id, "backup.fail", json!({ "error": e.to_string() }));
                self.record_run(id, now, "failed", None);
                return;
            }
        };
        match handle.await {
            Ok(Ok(name)) => {
                self.record_run(id, now, "ok", signature);
                self.prune_scheduled(id).await;
                if policy.cloud_upload {
                    self.upload_scheduled(id, &name, policy.cloud_keep_last, SCHEDULE_ACTOR).await;
                }
            }
            // 실패는 작업 이벤트와 관리 로그(`backup.fail`, 디스코드)로 이미 알렸다
            _ => self.record_run(id, now, "failed", None),
        }
    }

    fn record_run(&self, id: &InstanceId, at: u64, result: &str, signature: Option<u64>) {
        let saved = self.update_backup_policy(id, |p| {
            p.last_run = Some(at);
            p.last_result = Some(result.to_owned());
            if signature.is_some() {
                p.last_signature = signature;
            }
            Ok(())
        });
        if let Err(e) = saved {
            tracing::warn!("cannot record scheduled backup of {id}: {e}");
        }
    }

    /// 월드 `db` 폴더의 파일 이름·크기·수정 시각 지문
    async fn world_signature(&self, id: &InstanceId) -> Option<u64> {
        if let Some(source) = self.java_source(id) {
            // 자바: 월드 폴더 파일의 (경로, 크기, 수정 시각). 프록시는 월드가 없어 늘 백업한다.
            let server = self.instance_dir(id).join(SERVER_DIR);
            let text = std::fs::read_to_string(server.join("server.properties")).ok()?;
            let plan = super::backup_java::JavaBackupPlan::new(&server, Some(&text), &source, true);
            if plan.worlds.is_empty() {
                return None;
            }
            return tokio::task::spawn_blocking(move || {
                let mut files = Vec::new();
                for w in &plan.worlds {
                    crate::backup::collect_files(&server.join(w), &format!("{w}/"), &mut |_, _, _| Ok(true), &mut files)
                        .ok()?;
                }
                let mut h = std::hash::DefaultHasher::new();
                for f in &files {
                    let modified = std::fs::metadata(&f.path).ok().and_then(|m| m.modified().ok());
                    std::hash::Hash::hash(&(&f.name, f.limit, modified), &mut h);
                }
                Some(std::hash::Hasher::finish(&h))
            })
            .await
            .ok()
            .flatten();
        }
        let (_, text, _) = self.read_server_properties(id).ok()?;
        let level = properties::get(&text, "level-name").unwrap_or("Bedrock level").to_owned();
        let world = self.instance_dir(id).join(SERVER_DIR).join("worlds").join(level);
        tokio::task::spawn_blocking(move || {
            let db = crate::world::db_signature(&world.join("db")).ok()?;
            let level = std::fs::metadata(world.join("level.dat")).ok()?;
            let mut h = std::hash::DefaultHasher::new();
            std::hash::Hash::hash(&(db, level.len(), level.modified().ok()), &mut h);
            Some(std::hash::Hasher::finish(&h))
        })
        .await
        .ok()
        .flatten()
    }

    /// `since` 이후 이 서버에 접속한 플레이어가 있었는지 (지금 접속 중 포함)
    fn players_since(&self, id: &InstanceId, since: u64) -> bool {
        if self.runtime(id).online_count() > 0 {
            return true;
        }
        let history = self.histories.of(id, &self.instance_dir(id));
        history
            .summaries()
            .values()
            .any(|s| s.online_since.is_some() || schedule::parse_utc(&s.last_seen).is_some_and(|t| t >= since))
    }

    /// 보관 정책에 따라 오래된 예약 백업을 지운다
    async fn prune_scheduled(&self, id: &InstanceId) {
        let Some(policy) = self
            .instances
            .read()
            .expect("instances lock")
            .get(id)
            .map(|r| r.manifest.backup.clone())
        else {
            return;
        };
        let dir = self.backup_dir(id);
        let removed = tokio::task::spawn_blocking(move || {
            let (list, _) = super::backup::read_backups(&dir);
            let scheduled: Vec<(String, u64)> = list
                .iter()
                .filter(|b| b.reason == BackupReason::Scheduled)
                .filter_map(|b| schedule::parse_utc(&b.created_at).map(|t| (b.name.clone(), t)))
                .collect();
            let mut removed = Vec::new();
            for name in schedule::to_delete(&scheduled, &policy) {
                match std::fs::remove_file(dir.join(&name)) {
                    Ok(()) => removed.push(name),
                    Err(e) => tracing::warn!("cannot remove old backup {name}: {e}"),
                }
            }
            removed
        })
        .await
        .unwrap_or_default();
        if !removed.is_empty() {
            self.admin_log_by(SCHEDULE_ACTOR, id, "backup.prune", json!({ "names": removed }));
        }
    }
}
