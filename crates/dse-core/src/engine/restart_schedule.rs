//! 예약 재시작 (운영 로드맵 R3)
//!
//! 정한 시각에 서버가 실행 중이면 게임 안에 미리 알리고(`say`) 저장·정지한 뒤 다시 시작한다. 꺼져 있으면 건너뛴다.
//! 놓친 예약은 늦게 하지 않는다. 실행기는 예약 백업 실행기가 함께 띄우고, 가장 이른 예고 시각까지 잠든다.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Engine, control::STOP_GRACE};
use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus, Principal,
    authz::{Access, authorize},
    instance::{INSTANCE_FILE, RestartSchedule},
    schedule,
    util::format_rfc3339_utc,
};

const MAX_SLEEP: Duration = Duration::from_secs(3600);
const SCHEDULE_ACTOR: &str = "schedule";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRestartSchedule {
    pub schedule: String,
    pub weekday: u8,
    pub at_minutes: u32,
    pub utc_offset_minutes: i32,
    #[serde(default)]
    pub warn_minutes: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestartScheduleView {
    pub schedule: String,
    pub weekday: u8,
    pub at_minutes: u32,
    pub utc_offset_minutes: i32,
    pub warn_minutes: Vec<u32>,
    pub next_run_at: Option<String>,
    pub last_run_at: Option<String>,
    pub last_result: Option<String>,
}

/// 예약 버전(바꾸면 기다리던 실행이 멈춘다)과 진행 중인 것
#[derive(Debug, Default)]
pub(super) struct RestartState {
    generation: HashMap<InstanceId, u64>,
    pending: HashMap<InstanceId, u64>,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn utc(secs: u64) -> String {
    format_rfc3339_utc(UNIX_EPOCH + Duration::from_secs(secs))
}

fn warning_text(minutes: u32) -> String {
    format!("say [재시작] {minutes}분 뒤 서버를 다시 시작해요. 잠시 뒤 다시 접속해 주세요.")
}

fn view(p: &RestartSchedule, now: u64) -> RestartScheduleView {
    RestartScheduleView {
        schedule: p.schedule.clone(),
        weekday: p.weekday,
        at_minutes: p.at_minutes,
        utc_offset_minutes: p.utc_offset_minutes,
        warn_minutes: p.warn_minutes.clone(),
        next_run_at: schedule::next_restart(p, now).map(|t| utc(t.max(now))),
        last_run_at: p.last_run.map(utc),
        last_result: p.last_result.clone(),
    }
}

impl Engine {
    pub fn restart_schedule(&self, who: &Principal, id: &InstanceId) -> CoreResult<RestartScheduleView> {
        authorize(who, Access::Read)?;
        let instances = self.instances.read().expect("instances lock");
        let m = &instances.get(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?.manifest;
        Ok(view(&m.restart_schedule, now_secs()))
    }

    fn update_restart_policy(&self, id: &InstanceId, f: impl FnOnce(&mut RestartSchedule) -> CoreResult<()>) -> CoreResult<RestartSchedule> {
        let mut instances = self.instances.write().expect("instances lock");
        let record = instances.get_mut(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        let mut manifest = record.manifest.clone();
        f(&mut manifest.restart_schedule)?;
        if manifest != record.manifest {
            manifest.save(&self.instance_dir(id).join(INSTANCE_FILE))?;
            record.manifest = manifest;
        }
        Ok(record.manifest.restart_schedule.clone())
    }

    pub fn update_restart_schedule(&self, who: &Principal, id: &InstanceId, req: UpdateRestartSchedule) -> CoreResult<RestartScheduleView> {
        authorize(who, Access::Manage)?;
        let now = now_secs();
        let mut warn = req.warn_minutes;
        warn.sort_unstable_by(|a, b| b.cmp(a));
        warn.dedup();
        let saved = self.update_restart_policy(id, |p| {
            let next = RestartSchedule {
                schedule: req.schedule,
                weekday: req.weekday,
                at_minutes: req.at_minutes,
                utc_offset_minutes: req.utc_offset_minutes,
                warn_minutes: warn,
                since: Some(now),
                ..p.clone()
            };
            schedule::validate_restart(&next)?;
            *p = next;
            Ok(())
        })?;
        {
            let mut state = self.restart_state.lock().expect("restart lock");
            *state.generation.entry(id.clone()).or_default() += 1;
            state.pending.remove(id);
        }
        self.admin_log(
            who,
            id,
            "server.restartSchedule",
            json!({ "schedule": saved.schedule, "weekday": saved.weekday, "atMinutes": saved.at_minutes, "warnMinutes": saved.warn_minutes }),
        );
        self.restart_wake.notify_one();
        Ok(view(&saved, now))
    }

    fn restart_cancelled(&self, id: &InstanceId, generation: u64) -> bool {
        self.restart_state.lock().expect("restart lock").generation.get(id).copied().unwrap_or(0) != generation
    }

    /// 예약 재시작 한 번: 예고 → 정지 → 시작. 결과(`ok`, `skipped`, `failed`, 바뀌면 `None`).
    async fn scheduled_restart(self: &Arc<Self>, id: &InstanceId, generation: u64) -> Option<&'static str> {
        let policy = self.instances.read().expect("instances lock").get(id)?.manifest.restart_schedule.clone();
        let runtime = self.runtime(id);
        if runtime.status() != InstanceStatus::Running {
            return Some("skipped");
        }
        let mut minutes = policy.warn_minutes.clone();
        minutes.sort_unstable_by(|a, b| b.cmp(a));
        for (i, m) in minutes.iter().enumerate() {
            if self.restart_cancelled(id, generation) {
                return None;
            }
            if runtime.status() == InstanceStatus::Running {
                let _ = runtime.send_command(&warning_text(*m));
            }
            let until_next = minutes.get(i + 1).map_or(*m, |n| m - n);
            tokio::time::sleep(Duration::from_secs(u64::from(until_next) * 60)).await;
        }
        if self.restart_cancelled(id, generation) {
            return None;
        }
        // 예고하는 동안 누가 멈췄으면 그대로 둔다
        if runtime.status() != InstanceStatus::Running {
            return Some("skipped");
        }
        let result: CoreResult<()> = async {
            let spec = self.launch_spec(id)?;
            runtime.stop(&spec.stop_command, STOP_GRACE)?;
            let stopped = runtime
                .wait_for(STOP_GRACE + Duration::from_secs(15), |s| matches!(s, InstanceStatus::Stopped | InstanceStatus::Crashed))
                .await;
            if !stopped {
                return Err(CoreError::Conflict("server did not stop in time".into()));
            }
            runtime.start(&spec)
        }
        .await;
        match result {
            Ok(()) => {
                self.admin_log_by(SCHEDULE_ACTOR, id, "server.restart", json!({ "scheduled": true }));
                Some("ok")
            }
            Err(e) => {
                tracing::warn!("scheduled restart of {id} failed: {e}");
                self.admin_log_by(SCHEDULE_ACTOR, id, "server.restartFail", json!({ "error": e.to_string() }));
                Some("failed")
            }
        }
    }

    /// 예약 재시작 실행기 (끝나지 않는다)
    pub(super) async fn run_restart_scheduler(self: Arc<Self>) {
        loop {
            let now = now_secs();
            let mut soonest: Option<u64> = None;
            let mut due = Vec::new();
            {
                let instances = self.instances.read().expect("instances lock");
                let state = self.restart_state.lock().expect("restart lock");
                for (id, record) in instances.iter() {
                    let p = &record.manifest.restart_schedule;
                    if state.pending.contains_key(id) {
                        continue;
                    }
                    let Some(at) = schedule::next_restart(p, now) else { continue };
                    let lead = u64::from(p.warn_minutes.iter().copied().max().unwrap_or(0)) * 60;
                    let start = at.saturating_sub(lead);
                    if start <= now {
                        due.push((id.clone(), at));
                    } else {
                        soonest = Some(soonest.map_or(start, |s| s.min(start)));
                    }
                }
            }
            for (id, at) in due {
                let generation = {
                    let mut state = self.restart_state.lock().expect("restart lock");
                    let g = state.generation.get(&id).copied().unwrap_or(0);
                    state.pending.insert(id.clone(), g);
                    g
                };
                let engine = Arc::clone(&self);
                tokio::spawn(async move {
                    let result = engine.scheduled_restart(&id, generation).await;
                    if let Some(result) = result {
                        let _ = engine.update_restart_policy(&id, |p| {
                            // 예약 시각으로 적는다 (예고 중에 건너뛰어도 같은 예약이 되풀이되지 않게)
                            p.last_run = Some(at.max(now_secs()));
                            p.last_result = Some(result.into());
                            Ok(())
                        });
                    }
                    engine.restart_state.lock().expect("restart lock").pending.remove(&id);
                    engine.restart_wake.notify_one();
                });
            }
            let sleep = soonest.map(|t| Duration::from_secs(t.saturating_sub(now)).min(MAX_SLEEP));
            tokio::select! {
                () = async {
                    match sleep {
                        Some(d) => tokio::time::sleep(d).await,
                        None => std::future::pending().await,
                    }
                } => {}
                () = self.restart_wake.notified() => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn warnings_go_through_say() {
        assert!(super::warning_text(5).starts_with("say [재시작] 5분"));
    }
}
