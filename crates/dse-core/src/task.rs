//! 오래 걸리는 작업(다운로드·설치·백업 등)의 진행 상태. API는 작업 ID로 조회한다.

use std::{collections::HashMap, sync::Mutex};

use serde::Serialize;

use crate::{
    CoreError, InstanceId,
    util::{new_ulid, now_rfc3339},
};

/// 끝난 작업을 최대 몇 개까지 기억할지
const KEEP_FINISHED: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskKind {
    CreateInstance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskState {
    Running,
    Succeeded,
    Failed,
}

/// 인스턴스 생성 단계 (M1 명세 §4)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskStep {
    Resolve,
    Download,
    Verify,
    Install,
    Configure,
    Register,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub done: u64,
    pub total: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskFailure {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskInfo {
    pub id: String,
    pub kind: TaskKind,
    pub state: TaskState,
    pub step: Option<TaskStep>,
    pub progress: Option<Progress>,
    /// 작업 대상/결과 인스턴스
    pub instance_id: Option<InstanceId>,
    /// 작업 중 알게 된 버전 등 부가 정보
    pub detail: Option<String>,
    pub error: Option<TaskFailure>,
    pub created_at: String,
    pub finished_at: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct TaskManager {
    tasks: Mutex<HashMap<String, TaskInfo>>,
}

impl TaskManager {
    pub fn start(&self, kind: TaskKind, instance_id: Option<InstanceId>) -> TaskInfo {
        let info = TaskInfo {
            id: new_ulid(),
            kind,
            state: TaskState::Running,
            step: None,
            progress: None,
            instance_id,
            detail: None,
            error: None,
            created_at: now_rfc3339(),
            finished_at: None,
        };
        let mut tasks = self.tasks.lock().expect("tasks lock");
        prune(&mut tasks);
        tasks.insert(info.id.clone(), info.clone());
        info
    }

    pub fn update(&self, id: &str, f: impl FnOnce(&mut TaskInfo)) {
        if let Some(task) = self.tasks.lock().expect("tasks lock").get_mut(id) {
            f(task);
        }
    }

    pub fn set_step(&self, id: &str, step: TaskStep) {
        self.update(id, |t| {
            t.step = Some(step);
            t.progress = None;
        });
    }

    pub fn succeed(&self, id: &str) {
        self.update(id, |t| {
            t.state = TaskState::Succeeded;
            t.progress = None;
            t.finished_at = Some(now_rfc3339());
        });
    }

    pub fn fail(&self, id: &str, err: &CoreError) {
        self.update(id, |t| {
            t.state = TaskState::Failed;
            t.error = Some(TaskFailure {
                code: err.code(),
                message: err.to_string(),
            });
            t.finished_at = Some(now_rfc3339());
        });
    }

    pub fn get(&self, id: &str) -> Option<TaskInfo> {
        self.tasks.lock().expect("tasks lock").get(id).cloned()
    }
}

/// 끝난 작업이 많아지면 오래된 것부터 지운다 (ULID라 ID 순서 = 생성 순서)
fn prune(tasks: &mut HashMap<String, TaskInfo>) {
    let mut finished: Vec<String> = tasks
        .values()
        .filter(|t| t.state != TaskState::Running)
        .map(|t| t.id.clone())
        .collect();
    if finished.len() <= KEEP_FINISHED {
        return;
    }
    finished.sort();
    for id in &finished[..finished.len() - KEEP_FINISHED] {
        tasks.remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle() {
        let m = TaskManager::default();
        let t = m.start(TaskKind::CreateInstance, None);
        m.set_step(&t.id, TaskStep::Download);
        m.update(&t.id, |t| {
            t.progress = Some(Progress {
                done: 5,
                total: Some(10),
            })
        });
        assert_eq!(m.get(&t.id).unwrap().progress.unwrap().done, 5);
        m.fail(&t.id, &CoreError::Network("boom".into()));
        let got = m.get(&t.id).unwrap();
        assert_eq!(got.state, TaskState::Failed);
        assert_eq!(got.error.unwrap().code, "network_error");
        assert!(got.finished_at.is_some());
    }

    #[test]
    fn prunes_old_finished_tasks() {
        let m = TaskManager::default();
        for _ in 0..KEEP_FINISHED + 10 {
            let t = m.start(TaskKind::CreateInstance, None);
            m.succeed(&t.id);
        }
        let running = m.start(TaskKind::CreateInstance, None);
        let tasks = m.tasks.lock().unwrap();
        assert!(tasks.len() <= KEEP_FINISHED + 1);
        assert!(tasks.contains_key(&running.id));
    }
}
