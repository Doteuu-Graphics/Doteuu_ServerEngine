//! 오래 걸리는 작업(다운로드·설치·백업 등)의 진행 상태. API는 작업 ID로 조회한다.

use std::{collections::HashMap, sync::Mutex};

use serde::Serialize;
use tokio::sync::broadcast;

use crate::{
    CoreError, InstanceId,
    events::EngineEvent,
    util::{new_ulid, now_rfc3339},
};

/// 끝난 작업을 최대 몇 개까지 기억할지
const KEEP_FINISHED: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskKind {
    CreateInstance,
    Backup,
    Restore,
    CloudUpload,
    CloudDownload,
    Update,
    /// 자바 런타임 설치 (M6-c)
    InstallRuntime,
    /// 자바 네트워크 만들기 (M6-d)
    CreateNetwork,
    /// 연결한 배포의 서버 명세 적용 (M7)
    ApplyManifest,
    /// 월드 주기 초기화
    WorldReset,
    /// 엔진 자체 업데이트 받기
    AppUpdate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskState {
    Running,
    Succeeded,
    Failed,
}

/// 작업 단계: 인스턴스 생성(M1 명세 §4)은 Resolve~Register, 백업(M3 명세 §4)은 Snapshot·Archive·Verify
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskStep {
    Resolve,
    Download,
    Verify,
    Install,
    Configure,
    Register,
    /// 실행 중인 월드의 저장을 멈추고 파일을 복사한다
    Snapshot,
    /// 백업 파일로 묶는다
    Archive,
    /// 복원 전에 현재 상태를 백업한다
    SafetyBackup,
    /// 클라우드에 올리기 전에 암호화한다
    Encrypt,
    /// 클라우드에 올린다
    Upload,
    /// 받은 백업의 암호를 푼다
    Decrypt,
    /// 게임 안에 미리 알리고 기다린다
    Countdown,
    /// 저장하고 서버를 멈춘다
    StopServer,
    /// 데이터베이스를 되돌린다
    Database,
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

/// 작업 목록. 변화가 생길 때마다 [`EngineEvent::Task`]를 발행한다.
#[derive(Debug)]
pub(crate) struct TaskManager {
    tasks: Mutex<HashMap<String, TaskInfo>>,
    events: broadcast::Sender<EngineEvent>,
}

impl TaskManager {
    pub fn new(events: broadcast::Sender<EngineEvent>) -> Self {
        Self {
            tasks: Mutex::new(HashMap::new()),
            events,
        }
    }

    fn emit(&self, task: TaskInfo) {
        let _ = self.events.send(EngineEvent::Task { task });
    }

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
        {
            let mut tasks = self.tasks.lock().expect("tasks lock");
            prune(&mut tasks);
            tasks.insert(info.id.clone(), info.clone());
        }
        self.emit(info.clone());
        info
    }

    /// 작업 정보를 바꾸고 이벤트를 발행한다 (다운로드 진행률은 호출 측에서 512KB 간격으로 제한됨)
    pub fn update(&self, id: &str, f: impl FnOnce(&mut TaskInfo)) {
        let updated = {
            let mut tasks = self.tasks.lock().expect("tasks lock");
            tasks.get_mut(id).map(|task| {
                f(task);
                task.clone()
            })
        };
        if let Some(task) = updated {
            self.emit(task);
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
        let m = TaskManager::new(broadcast::channel(16).0);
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
        let m = TaskManager::new(broadcast::channel(16).0);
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
