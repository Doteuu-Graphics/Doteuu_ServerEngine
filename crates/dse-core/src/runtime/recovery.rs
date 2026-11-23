//! 비정상 종료 자동 재시작 정책 (M2-5, D-036)
//!
//! 재시작 간격을 5초, 15초, 45초로 늘린다. 실행이 충분히 오래 유지된 뒤의 크래시는 새 문제로 보고
//! 횟수를 처음부터 센다. 별도 타이머 없이 종료 시점에 실행 시간을 계산하므로 유휴 비용이 없다.

use std::time::Duration;

use serde::Serialize;

/// 사용자가 정할 수 있는 최대 재시작 횟수
pub const MAX_RESTARTS: u32 = 10;
const BASE_DELAY: Duration = Duration::from_secs(5);
const MAX_DELAY: Duration = Duration::from_secs(300);
/// 이만큼 실행된 뒤의 크래시는 연속 크래시로 세지 않는다
const STABLE_AFTER: Duration = Duration::from_secs(600);
/// 화면에 보여 줄 마지막 로그 줄 수와 줄 길이
pub(super) const LAST_LINES: usize = 12;
pub(super) const LAST_LINE_CHARS: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestartPolicy {
    pub enabled: bool,
    pub max_restarts: u32,
    pub base_delay: Duration,
    pub stable_after: Duration,
}

impl Default for RestartPolicy {
    fn default() -> Self {
        Self::disabled()
    }
}

impl RestartPolicy {
    pub const fn disabled() -> Self {
        Self {
            enabled: false,
            max_restarts: 0,
            base_delay: BASE_DELAY,
            stable_after: STABLE_AFTER,
        }
    }

    /// `instance.toml`의 값으로 만든다. 손으로 고친 값도 허용 범위로 제한한다.
    pub fn new(enabled: bool, max_restarts: u32) -> Self {
        let max_restarts = max_restarts.min(MAX_RESTARTS);
        Self {
            enabled: enabled && max_restarts > 0,
            max_restarts,
            ..Self::disabled()
        }
    }

    /// `attempt`번째(1부터) 재시작 전 대기 시간
    pub fn delay(&self, attempt: u32) -> Duration {
        let factor = 3u32.saturating_pow(attempt.saturating_sub(1));
        self.base_delay.saturating_mul(factor).min(MAX_DELAY)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RecoveryState {
    /// 잠시 뒤 다시 시작한다
    Waiting,
    /// 횟수를 다 써서 멈췄다
    GaveUp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryStatus {
    pub state: RecoveryState,
    /// 대기 중이면 다음 시도 번호, 멈췄으면 사용한 횟수
    pub attempt: u32,
    pub max_attempts: u32,
    /// 다음 시도 시각 (대기 중일 때만)
    pub retry_at: Option<String>,
    /// 마지막 서버 출력. 플레이어 입력이 섞일 수 있는 **신뢰할 수 없는 데이터**다.
    pub last_lines: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_grows_and_is_capped() {
        let policy = RestartPolicy::new(true, 10);
        assert_eq!(policy.delay(1), Duration::from_secs(5));
        assert_eq!(policy.delay(2), Duration::from_secs(15));
        assert_eq!(policy.delay(3), Duration::from_secs(45));
        assert_eq!(policy.delay(4), Duration::from_secs(135));
        assert_eq!(policy.delay(5), MAX_DELAY);
        assert_eq!(policy.delay(u32::MAX), MAX_DELAY);
    }

    #[test]
    fn manifest_values_are_limited() {
        assert!(!RestartPolicy::new(false, 3).enabled);
        assert!(!RestartPolicy::new(true, 0).enabled);
        assert_eq!(RestartPolicy::new(true, 999).max_restarts, MAX_RESTARTS);
    }
}
