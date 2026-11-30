//! 월드 주기 초기화 (야생 서버)
//!
//! 순서: 게임 안 예고(실행 중일 때) → 저장·정지 → 초기화 전 백업 → 지금 월드를 `world-reset/<시각>/`으로 치움
//! → 시드 정하기 → 실행 중이었으면 다시 시작. 예전 월드는 `keep_old_worlds`개만 남기고, 백업은 백업 목록에 남는다.
//! 놓친 예약(엔진이 꺼져 있던 동안)은 늦게 하지 않고 다음 예약으로 넘긴다.
//! 실행기는 예약 백업 실행기와 같은 방식이다: 가장 이른 예고 시각까지 잠들고, 예약을 바꾸면 깨운다.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Engine, backup::CreateBackup, logs::actor};
use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus, Principal,
    authz::{Access, authorize},
    backup::BackupReason,
    instance::{INSTANCE_FILE, SERVER_DIR, ServerKind, WorldResetPolicy},
    provision::properties,
    schedule,
    task::{TaskInfo, TaskKind, TaskStep},
    util::format_rfc3339_utc,
};

/// 치운 예전 월드를 두는 폴더 (인스턴스 폴더 아래, 서버 폴더 밖)
pub const RESET_DIR: &str = "world-reset";
const MAX_SLEEP: Duration = Duration::from_secs(3600);
const SCHEDULE_ACTOR: &str = "schedule";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateWorldReset {
    pub schedule: String,
    pub weekday: u8,
    pub every_weeks: u32,
    pub day_of_month: u8,
    pub at_minutes: u32,
    pub utc_offset_minutes: i32,
    pub seed: String,
    #[serde(default)]
    pub fixed_seed: String,
    #[serde(default)]
    pub warn_minutes: Vec<u32>,
    pub keep_old_worlds: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunWorldReset {
    /// 실행 중이면 예약에 적은 시간만큼 게임 안에 먼저 알린다
    #[serde(default)]
    pub warn: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldResetView {
    /// 이 서버에서 쓸 수 있는지 (프록시는 월드가 없다)
    pub supported: bool,
    pub schedule: String,
    pub weekday: u8,
    pub every_weeks: u32,
    pub day_of_month: u8,
    pub at_minutes: u32,
    pub utc_offset_minutes: i32,
    pub seed: String,
    pub fixed_seed: String,
    pub warn_minutes: Vec<u32>,
    pub keep_old_worlds: u32,
    pub next_run_at: Option<String>,
    pub last_run_at: Option<String>,
    pub last_result: Option<String>,
    pub last_seed: Option<String>,
    /// 초기화할 월드 폴더 (서버 폴더 기준)
    pub worlds: Vec<String>,
    /// 남아 있는 예전 월드 (`world-reset/` 아래 폴더 이름)
    pub old_worlds: Vec<String>,
}

/// 진행 중인 예약 초기화 (서버 → 예약 버전). 예약을 바꾸면 버전이 바뀌어 기다리던 실행이 멈춘다.
#[derive(Debug, Default)]
pub(super) struct ResetState {
    generation: HashMap<InstanceId, u64>,
    pending: HashMap<InstanceId, u64>,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn utc(secs: u64) -> String {
    format_rfc3339_utc(UNIX_EPOCH + Duration::from_secs(secs))
}

/// 초기화할 월드 폴더: 자바는 `level-name`과 `_nether`·`_the_end`, 베드락은 `worlds/<level-name>`
pub(super) fn world_dirs(kind: ServerKind, server_dir: &Path, properties_text: &str) -> Vec<String> {
    let level = properties::get(properties_text, "level-name")
        .map(str::trim)
        .filter(|l| !l.is_empty());
    let candidates: Vec<String> = match kind {
        ServerKind::Java => {
            let level = level.unwrap_or("world");
            vec![level.to_owned(), format!("{level}_nether"), format!("{level}_the_end")]
        }
        ServerKind::Bedrock => vec![format!("worlds/{}", level.unwrap_or("Bedrock level"))],
    };
    candidates
        .into_iter()
        .filter(|w| crate::backup::is_safe_relative(w) && server_dir.join(w).is_dir())
        .collect()
}

/// 새 시드 (`random`은 숫자 하나를 뽑아 기록해 둔다 — 마음에 든 월드를 다시 만들 수 있게)
fn pick_seed(p: &WorldResetPolicy, current: Option<&str>) -> Option<String> {
    match p.seed.as_str() {
        "keep" => current.map(str::to_owned),
        "fixed" => Some(p.fixed_seed.clone()),
        _ => {
            let mut bytes = [0u8; 8];
            getrandom::fill(&mut bytes).ok()?;
            Some(i64::from_le_bytes(bytes).to_string())
        }
    }
}

/// `world-reset/` 아래 예전 월드를 최근 `keep`개만 남긴다 (이름이 시각이라 정렬하면 오래된 것이 앞)
fn prune_old_worlds(root: &Path, keep: usize) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(root)
        .map(|it| {
            it.flatten()
                .filter(|e| e.path().is_dir())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    while names.len() > keep {
        let name = names.remove(0);
        let path = root.join(&name);
        if let Err(e) = std::fs::remove_dir_all(&path) {
            tracing::warn!("cannot remove old world {}: {e}", path.display());
        }
    }
    names
}

fn list_old_worlds(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(root)
        .map(|it| it.flatten().filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().into_string().ok()).collect())
        .unwrap_or_default();
    names.sort();
    names
}

/// 게임 안 예고 문구
fn warning_text(minutes: u32) -> String {
    format!("say [월드 초기화] {minutes}분 뒤 이 서버의 월드가 새로 만들어져요. 지금 월드는 백업으로 남아요.")
}

impl Engine {
    fn reset_policy(&self, id: &InstanceId) -> CoreResult<(WorldResetPolicy, ServerKind, bool)> {
        let instances = self.instances.read().expect("instances lock");
        let m = &instances
            .get(id)
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?
            .manifest;
        let proxy = m.source.software.is_some_and(|s| s.is_proxy());
        Ok((m.world_reset.clone(), m.kind, !proxy))
    }

    fn reset_view(&self, id: &InstanceId, now: u64) -> CoreResult<WorldResetView> {
        let (p, kind, supported) = self.reset_policy(id)?;
        let server_dir = self.instance_dir(id).join(SERVER_DIR);
        let text = std::fs::read_to_string(server_dir.join("server.properties")).unwrap_or_default();
        Ok(WorldResetView {
            supported,
            next_run_at: if supported { schedule::next_reset(&p, now).map(|t| utc(t.max(now))) } else { None },
            last_run_at: p.last_run.map(utc),
            worlds: if supported { world_dirs(kind, &server_dir, &text) } else { Vec::new() },
            old_worlds: list_old_worlds(&self.instance_dir(id).join(RESET_DIR)),
            schedule: p.schedule,
            weekday: p.weekday,
            every_weeks: p.every_weeks,
            day_of_month: p.day_of_month,
            at_minutes: p.at_minutes,
            utc_offset_minutes: p.utc_offset_minutes,
            seed: p.seed,
            fixed_seed: p.fixed_seed,
            warn_minutes: p.warn_minutes,
            keep_old_worlds: p.keep_old_worlds,
            last_result: p.last_result,
            last_seed: p.last_seed,
        })
    }

    pub fn world_reset(&self, who: &Principal, id: &InstanceId) -> CoreResult<WorldResetView> {
        authorize(who, Access::Read)?;
        self.reset_view(id, now_secs())
    }

    fn update_reset_policy(
        &self,
        id: &InstanceId,
        f: impl FnOnce(&mut WorldResetPolicy) -> CoreResult<()>,
    ) -> CoreResult<WorldResetPolicy> {
        let mut instances = self.instances.write().expect("instances lock");
        let record = instances
            .get_mut(id)
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        let mut manifest = record.manifest.clone();
        f(&mut manifest.world_reset)?;
        if manifest != record.manifest {
            manifest.save(&self.instance_dir(id).join(INSTANCE_FILE))?;
            record.manifest = manifest;
        }
        Ok(record.manifest.world_reset.clone())
    }

    /// 초기화 예약을 바꾼다. 기다리던 예약 실행(예고 중 포함)은 멈춘다.
    pub fn update_world_reset(&self, who: &Principal, id: &InstanceId, req: UpdateWorldReset) -> CoreResult<WorldResetView> {
        authorize(who, Access::Admin)?;
        let (_, _, supported) = self.reset_policy(id)?;
        if !supported && req.schedule != "off" {
            return Err(CoreError::Unsupported("a proxy has no world to reset".into()));
        }
        let now = now_secs();
        let mut warn = req.warn_minutes.clone();
        warn.sort_unstable_by(|a, b| b.cmp(a));
        warn.dedup();
        let saved = self.update_reset_policy(id, |p| {
            let mut next = p.clone();
            next.schedule = req.schedule.clone();
            next.weekday = req.weekday;
            next.every_weeks = req.every_weeks;
            next.day_of_month = req.day_of_month;
            next.at_minutes = req.at_minutes;
            next.utc_offset_minutes = req.utc_offset_minutes;
            next.seed = req.seed.clone();
            next.fixed_seed = req.fixed_seed.trim().to_owned();
            next.warn_minutes = warn;
            next.keep_old_worlds = req.keep_old_worlds;
            next.since = Some(now);
            schedule::validate_reset(&next)?;
            *p = next;
            Ok(())
        })?;
        {
            let mut state = self.reset_state.lock().expect("reset lock");
            *state.generation.entry(id.clone()).or_default() += 1;
            state.pending.remove(id);
        }
        self.admin_log(
            who,
            id,
            "world.resetSchedule",
            json!({
                "schedule": saved.schedule,
                "weekday": saved.weekday,
                "everyWeeks": saved.every_weeks,
                "dayOfMonth": saved.day_of_month,
                "atMinutes": saved.at_minutes,
                "seed": saved.seed,
                "warnMinutes": saved.warn_minutes,
                "keepOldWorlds": saved.keep_old_worlds,
            }),
        );
        self.reset_wake.notify_one();
        self.reset_view(id, now)
    }

    /// 지금 초기화한다 (사람만, 되돌리려면 백업 복원). 작업으로 진행 상황을 알린다.
    pub fn run_world_reset(self: &Arc<Self>, who: &Principal, id: &InstanceId, req: RunWorldReset) -> CoreResult<TaskInfo> {
        authorize(who, Access::Admin)?;
        // 월드를 통째로 바꾸는 일이라 에이전트는 사람 승인(M5) 전까지 할 수 없다
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        let (_, _, supported) = self.reset_policy(id)?;
        if !supported {
            return Err(CoreError::Unsupported("a proxy has no world to reset".into()));
        }
        self.start_reset(actor(who), id, req.warn, None)
    }

    /// 초기화 작업을 띄운다. `generation`이 있으면 예약 실행이고, 예약이 바뀌면 멈춘다.
    fn start_reset(self: &Arc<Self>, by: String, id: &InstanceId, warn: bool, generation: Option<u64>) -> CoreResult<TaskInfo> {
        {
            let running = self.backups_running.lock().expect("backups lock");
            if running.contains_key(id) {
                return Err(CoreError::Conflict("wait until the backup finishes".into()));
            }
        }
        let task = self.tasks.start(TaskKind::WorldReset, Some(id.clone()));
        let engine = Arc::clone(self);
        let (id, task_id) = (id.clone(), task.id.clone());
        tokio::spawn(async move {
            let result = engine.reset_steps(&task_id, &id, warn, generation).await;
            let now = now_secs();
            match result {
                Ok(Some((seed, backup))) => {
                    let _ = engine.update_reset_policy(&id, |p| {
                        p.last_run = Some(now);
                        p.last_result = Some("ok".into());
                        p.last_seed = seed.clone();
                        Ok(())
                    });
                    engine.tasks.update(&task_id, |t| t.detail = seed.clone());
                    engine.tasks.succeed(&task_id);
                    engine.admin_log_by(&by, &id, "world.reset", json!({ "seed": seed, "safetyBackup": backup }));
                }
                Ok(None) => {
                    engine.tasks.fail(&task_id, &CoreError::Conflict("the reset schedule changed; nothing was reset".into()));
                }
                Err(e) => {
                    tracing::warn!("resetting the world of {id} failed: {e}");
                    if generation.is_some() {
                        let _ = engine.update_reset_policy(&id, |p| {
                            p.last_run = Some(now);
                            p.last_result = Some("failed".into());
                            Ok(())
                        });
                    }
                    engine.tasks.fail(&task_id, &e);
                    engine.admin_log_by(&by, &id, "world.resetFail", json!({ "error": e.to_string() }));
                }
            }
            engine.reset_state.lock().expect("reset lock").pending.remove(&id);
            engine.reset_wake.notify_one();
        });
        Ok(task)
    }

    fn reset_cancelled(&self, id: &InstanceId, generation: Option<u64>) -> bool {
        generation.is_some_and(|g| self.reset_state.lock().expect("reset lock").generation.get(id).copied().unwrap_or(0) != g)
    }

    /// 초기화 단계들. 예약이 바뀌어 멈추면 `Ok(None)`.
    async fn reset_steps(
        self: &Arc<Self>,
        task_id: &str,
        id: &InstanceId,
        warn: bool,
        generation: Option<u64>,
    ) -> CoreResult<Option<(Option<String>, String)>> {
        let (policy, kind, _) = self.reset_policy(id)?;
        let runtime = self.runtime(id);

        // 1. 게임 안 예고 (큰 것부터, 마지막 예고 뒤 그 분만큼 기다린다)
        if warn && runtime.status() == InstanceStatus::Running && !policy.warn_minutes.is_empty() {
            self.tasks.set_step(task_id, TaskStep::Countdown);
            let mut minutes: Vec<u32> = policy.warn_minutes.clone();
            minutes.sort_unstable_by(|a, b| b.cmp(a));
            for (i, m) in minutes.iter().enumerate() {
                if self.reset_cancelled(id, generation) {
                    return Ok(None);
                }
                if runtime.status() == InstanceStatus::Running {
                    let _ = runtime.send_command(&warning_text(*m));
                }
                let until_next = minutes.get(i + 1).map_or(*m, |n| m - n);
                tokio::time::sleep(Duration::from_secs(u64::from(until_next) * 60)).await;
            }
        }
        if self.reset_cancelled(id, generation) {
            return Ok(None);
        }

        // 2. 저장하고 정지
        let was_active = runtime.is_active();
        if was_active {
            self.tasks.set_step(task_id, TaskStep::StopServer);
            let spec = self.launch_spec(id)?;
            runtime.stop(&spec.stop_command, super::STOP_GRACE)?;
            let stopped = runtime
                .wait_for(super::STOP_GRACE + Duration::from_secs(15), |s| {
                    matches!(s, InstanceStatus::Stopped | InstanceStatus::Crashed)
                })
                .await;
            if !stopped {
                return Err(CoreError::Conflict("server did not stop in time".into()));
            }
        }

        // 정지한 동안 다른 시작·백업을 막는다
        {
            let mut running = self.backups_running.lock().expect("backups lock");
            if running.contains_key(id) {
                return Err(CoreError::Conflict("wait until the backup finishes".into()));
            }
            if runtime.lock_for_backup()? {
                return Err(CoreError::Conflict("the server started again; try later".into()));
            }
            running.insert(id.clone(), task_id.to_owned());
        }
        let result = self.swap_world(task_id, id, &runtime, kind, &policy).await;
        runtime.unlock_after_backup();
        self.backups_running.lock().expect("backups lock").remove(id);
        let done = result?;

        // 6. 다시 시작 (실행 중이었을 때만)
        if was_active {
            self.tasks.set_step(task_id, TaskStep::Register);
            let spec = self.launch_spec(id)?;
            runtime.start(&spec)?;
        }
        Ok(Some(done))
    }

    /// 백업 → 월드 치우기 → 시드. (시드, 백업 이름)
    async fn swap_world(
        &self,
        task_id: &str,
        id: &InstanceId,
        runtime: &Arc<crate::runtime::InstanceRuntime>,
        kind: ServerKind,
        policy: &WorldResetPolicy,
    ) -> CoreResult<(Option<String>, String)> {
        // 3. 지금 월드를 백업한다 (되돌릴 길은 이 백업뿐이다)
        self.tasks.set_step(task_id, TaskStep::SafetyBackup);
        let (backup, _, _) = self
            .run_backup(task_id, id, runtime, false, &CreateBackup::default(), BackupReason::BeforeReset)
            .await?;

        // 4. 월드 폴더를 옆으로 치운다
        self.tasks.set_step(task_id, TaskStep::Install);
        let instance_dir = self.instance_dir(id);
        let server_dir = instance_dir.join(SERVER_DIR);
        let props_path = server_dir.join("server.properties");
        let text = tokio::fs::read_to_string(&props_path)
            .await
            .map_err(|e| CoreError::io(&props_path, e))?;
        let worlds = world_dirs(kind, &server_dir, &text);
        let root = instance_dir.join(RESET_DIR);
        let aside: PathBuf = root.join(crate::util::now_rfc3339().replace(':', "-"));
        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        for w in &worlds {
            let from = server_dir.join(w);
            let to = aside.join(w);
            if let Some(parent) = to.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|e| CoreError::io(parent, e))?;
            }
            if let Err(e) = super::manage::move_with_retry(&from, &to).await {
                // 반쯤 치운 상태로 두지 않는다
                for (back_from, back_to) in moved.iter().rev() {
                    let _ = super::manage::move_with_retry(back_to, back_from).await;
                }
                return Err(CoreError::Conflict(format!(
                    "the world folder is in use; close programs using it and try again ({e})"
                )));
            }
            moved.push((from, to));
        }

        // 5. 시드
        self.tasks.set_step(task_id, TaskStep::Configure);
        let seed = pick_seed(policy, properties::get(&text, "level-seed").filter(|s| !s.is_empty()));
        if policy.seed != "keep" {
            let value = seed.clone().unwrap_or_default();
            let next = properties::apply(&text, &[("level-seed", value)]);
            crate::util::write_atomic(&props_path, next.as_bytes()).map_err(|e| CoreError::io(&props_path, e))?;
        }
        self.world_census.lock().expect("census lock").remove(id);

        let keep = policy.keep_old_worlds as usize;
        let root_clone = root.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let _low = crate::util::BackgroundPriority::enter();
            prune_old_worlds(&root_clone, keep);
        })
        .await;
        Ok((seed, backup))
    }

    /// 초기화 예약 실행기. 예약 백업 실행기가 함께 띄운다 (끝나지 않는다).
    pub(super) async fn run_reset_scheduler(self: Arc<Self>) {
        loop {
            let now = now_secs();
            let mut soonest: Option<u64> = None;
            let mut due: Vec<(InstanceId, u64)> = Vec::new();
            {
                let instances = self.instances.read().expect("instances lock");
                let state = self.reset_state.lock().expect("reset lock");
                for (id, record) in instances.iter() {
                    let p = &record.manifest.world_reset;
                    if state.pending.contains_key(id) || record.manifest.source.software.is_some_and(|s| s.is_proxy()) {
                        continue;
                    }
                    let Some(at) = schedule::next_reset(p, now) else { continue };
                    // 예고를 시작할 시각
                    let lead = u64::from(p.warn_minutes.iter().copied().max().unwrap_or(0)) * 60;
                    let start = at.saturating_sub(lead);
                    if start <= now {
                        due.push((id.clone(), at));
                    } else {
                        soonest = Some(soonest.map_or(start, |s| s.min(start)));
                    }
                }
            }
            for (id, _) in &due {
                let generation = {
                    let mut state = self.reset_state.lock().expect("reset lock");
                    let g = state.generation.get(id).copied().unwrap_or(0);
                    state.pending.insert(id.clone(), g);
                    g
                };
                if let Err(e) = self.start_reset(SCHEDULE_ACTOR.to_owned(), id, true, Some(generation)) {
                    tracing::warn!("scheduled world reset of {id} could not start: {e}");
                    self.reset_state.lock().expect("reset lock").pending.remove(id);
                    let _ = self.update_reset_policy(id, |p| {
                        p.last_run = Some(now);
                        p.last_result = Some("failed".into());
                        Ok(())
                    });
                    self.admin_log_by(SCHEDULE_ACTOR, id, "world.resetFail", json!({ "error": e.to_string() }));
                }
            }
            let sleep = soonest.map(|t| Duration::from_secs(t.saturating_sub(now)).min(MAX_SLEEP));
            tokio::select! {
                () = async {
                    match sleep {
                        Some(d) => tokio::time::sleep(d).await,
                        None => std::future::pending().await,
                    }
                } => {}
                () = self.reset_wake.notified() => {}
            }
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_resets_every_dimension_bedrock_its_level() {
        let tmp = tempfile::tempdir().unwrap();
        let server = tmp.path();
        for d in ["wild", "wild_nether", "wild_the_end", "plugins", "worlds/My level"] {
            std::fs::create_dir_all(server.join(d)).unwrap();
        }
        assert_eq!(world_dirs(ServerKind::Java, server, "level-name=wild\n"), ["wild", "wild_nether", "wild_the_end"]);
        assert_eq!(world_dirs(ServerKind::Bedrock, server, "level-name=My level\n"), ["worlds/My level"]);
        // a level name that climbs out of the server folder is ignored
        assert!(world_dirs(ServerKind::Java, server, "level-name=../wild\n").is_empty());
    }

    #[test]
    fn seeds_follow_the_mode() {
        let p = |seed: &str| WorldResetPolicy { seed: seed.into(), fixed_seed: "12345".into(), ..WorldResetPolicy::default() };
        assert_eq!(pick_seed(&p("keep"), Some("777")), Some("777".into()));
        assert_eq!(pick_seed(&p("fixed"), Some("777")), Some("12345".into()));
        let random = pick_seed(&p("random"), Some("777")).unwrap();
        assert!(random.parse::<i64>().is_ok());
    }

    #[test]
    fn only_the_newest_old_worlds_stay() {
        let tmp = tempfile::tempdir().unwrap();
        for d in ["2026-11-01T00-00-00Z", "2026-11-08T00-00-00Z", "2026-11-15T00-00-00Z"] {
            std::fs::create_dir_all(tmp.path().join(d).join("world")).unwrap();
        }
        assert_eq!(prune_old_worlds(tmp.path(), 1), ["2026-11-15T00-00-00Z"]);
        assert_eq!(list_old_worlds(tmp.path()), ["2026-11-15T00-00-00Z"]);
        assert!(prune_old_worlds(tmp.path(), 0).is_empty());
    }

    #[test]
    fn warnings_go_through_say() {
        assert!(warning_text(5).starts_with("say [월드 초기화] 5분"));
    }
}
