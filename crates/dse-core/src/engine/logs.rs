//! 서버 로그와 관리 로그 (M2.6-1, D-031)
//!
//! 서버 출력은 런타임이 저장소에 바로 넣는다. 여기서는 사람이나 에이전트가 엔진으로 한 작업을
//! 관리 로그에 남기고 저장된 로그를 읽는다. 서버가 없는 작업은 엔진 전체의 `logs/admin/`에 남긴다.

use std::sync::Arc;

use serde::Deserialize;
use serde_json::Value;

use super::Engine;
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    logstore::{LogKind, LogPage, LogSink},
    util::BackgroundPriority,
};

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadLogs {
    pub kind: LogKind,
    /// 이 시각(마이크로초)보다 오래된 기록을 읽는다
    #[serde(default)]
    pub before: Option<u64>,
    #[serde(default)]
    pub limit: Option<usize>,
}

const DEFAULT_PAGE: usize = 200;

/// 세션 ID는 비밀값이라 남기지 않는다
fn actor(who: &Principal) -> String {
    match who {
        Principal::LocalUi => "local".to_owned(),
        Principal::RemoteUser { .. } => "remote".to_owned(),
        Principal::Agent { token_id } => format!("agent:{token_id}"),
    }
}

fn detail_of(detail: Value) -> Option<Value> {
    (!detail.is_null()).then_some(detail)
}

impl Engine {
    pub(super) fn instance_log(&self, id: &InstanceId) -> LogSink {
        LogSink::new(Arc::clone(&self.logs), self.instance_dir(id).join("logs")).with_tap(self.event_tap(id))
    }

    /// 서버 하나에 대한 작업을 남긴다. 디스크를 기다리지 않는다.
    pub(super) fn admin_log(&self, who: &Principal, id: &InstanceId, action: &str, detail: Value) {
        self.instance_log(id).admin(action, &actor(who), detail_of(detail));
    }

    /// 특정 서버에 속하지 않는 작업을 남긴다
    pub(super) fn engine_admin_log(&self, who: &Principal, action: &str, detail: Value) {
        LogSink::new(Arc::clone(&self.logs), self.data_root.logs_dir()).admin(action, &actor(who), detail_of(detail));
    }

    /// 저장된 로그를 최근 쪽부터 한 쪽씩 읽는다
    pub async fn read_logs(&self, who: &Principal, id: &InstanceId, req: ReadLogs) -> CoreResult<LogPage> {
        authorize(who, Access::Read)?;
        self.get_instance(who, id)?;
        let store = Arc::clone(&self.logs);
        let root = self.instance_dir(id).join("logs");
        let path = root.clone();
        tokio::task::spawn_blocking(move || {
            let _low = BackgroundPriority::enter();
            store.read_page(&root, req.kind, req.before, req.limit.unwrap_or(DEFAULT_PAGE))
        })
        .await
        .map_err(|e| CoreError::Internal(format!("log read failed: {e}")))?
        .map_err(|e| CoreError::io(path, e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ids_are_not_logged() {
        assert_eq!(actor(&Principal::LocalUi), "local");
        assert_eq!(actor(&Principal::RemoteUser { session_id: "secret".into() }), "remote");
        assert_eq!(actor(&Principal::Agent { token_id: "t1".into() }), "agent:t1");
    }
}
