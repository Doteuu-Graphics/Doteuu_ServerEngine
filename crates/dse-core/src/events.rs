//! 엔진 이벤트 버스. WebSocket(M1-5)·MCP 알림이 구독한다. 구독자가 없으면 비용이 거의 없다.

use serde::Serialize;

use crate::{
    InstanceId, InstanceStatus,
    runtime::console::ConsoleLine,
};

/// 이벤트 채널 크기. 느린 구독자는 오래된 이벤트를 놓치고(lagged) 다시 조회한다.
pub const EVENT_CAPACITY: usize = 2_048;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum EngineEvent {
    #[serde(rename_all = "camelCase")]
    Status {
        instance_id: InstanceId,
        status: InstanceStatus,
    },
    #[serde(rename_all = "camelCase")]
    Console {
        instance_id: InstanceId,
        line: ConsoleLine,
    },
}
