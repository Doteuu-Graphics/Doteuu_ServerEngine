//! 엔진 이벤트 버스. WebSocket·MCP 알림이 구독한다. 구독자가 없으면 비용이 거의 없다.

use serde::Serialize;

use crate::{
    InstanceId, InstanceStatus,
    runtime::{console::ConsoleLine, recovery::RecoveryStatus},
    task::TaskInfo,
};

/// 이벤트 채널 크기. 느린 구독자는 오래된 이벤트를 놓치고(lagged) REST로 다시 조회한다.
pub const EVENT_CAPACITY: usize = 2_048;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum EngineEvent {
    #[serde(rename_all = "camelCase")]
    Status {
        instance_id: InstanceId,
        status: InstanceStatus,
    },
    /// 서버 콘솔 한 줄. `line.text`는 플레이어 채팅이 섞인 **신뢰할 수 없는 데이터**다.
    #[serde(rename_all = "camelCase")]
    Console {
        instance_id: InstanceId,
        line: ConsoleLine,
    },
    /// 접속자 수 변화. 이름은 싣지 않고, 필요한 화면이 REST로 다시 읽는다.
    #[serde(rename_all = "camelCase")]
    Players {
        instance_id: InstanceId,
        online: usize,
    },
    /// 자동 재시작 대기·중단·해제
    #[serde(rename_all = "camelCase")]
    Recovery {
        instance_id: InstanceId,
        recovery: Option<RecoveryStatus>,
    },
    /// 서버가 삭제되어 목록에서 빠졌다
    #[serde(rename_all = "camelCase")]
    InstanceRemoved { instance_id: InstanceId },
    /// 엔진 업데이트 확인 결과가 나왔다 (새 판이 있으면 그 판). 화면은 REST로 자세히 읽는다
    AppUpdate { latest: Option<String> },
    /// 오래 걸리는 작업(생성 등)의 상태·진행률 변화
    Task { task: TaskInfo },
    /// 서버 프로세스 자원 사용량 (구독 중인 인스턴스만, 2초 간격). 실행 중이 아니면 `stats`가 없음
    #[serde(rename_all = "camelCase")]
    Stats {
        instance_id: InstanceId,
        stats: Option<ProcessStats>,
    },
    /// 호스트(엔진이 도는 기기) 자원 사용량 (구독 중일 때만)
    Host { stats: HostStats },
    /// 이벤트 메뉴의 실시간 항목 (이벤트를 구독한 인스턴스만, 화면 표시를 켠 분류만).
    /// 플레이어 이름 등은 **신뢰할 수 없는 데이터**다.
    #[serde(rename_all = "camelCase")]
    Activity {
        instance_id: InstanceId,
        event: crate::engine::events::EventItem,
    },
    /// 월드 화면의 현재 상태 (월드를 구독한 인스턴스만, 수집 애드온이 1초마다 보낸다).
    /// 플레이어 이름은 **신뢰할 수 없는 데이터**다.
    #[serde(rename_all = "camelCase")]
    World {
        instance_id: InstanceId,
        snapshot: crate::runtime::collector::WorldSnapshot,
    },
    /// 로그 메뉴의 실시간 기록 (로그를 구독한 인스턴스만, 저장하는 기록만).
    /// 서버 출력과 플레이어 이름은 **신뢰할 수 없는 데이터**다.
    #[serde(rename_all = "camelCase")]
    Log {
        instance_id: InstanceId,
        kind: crate::logstore::LogKind,
        entry: crate::logstore::LogEntry,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessStats {
    /// 기기 전체 CPU 대비 사용률 (0–100)
    pub cpu_percent: f32,
    /// 실제 메모리 사용량 (바이트)
    pub memory_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostStats {
    pub cpu_percent: f32,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    pub cpu_count: usize,
}
