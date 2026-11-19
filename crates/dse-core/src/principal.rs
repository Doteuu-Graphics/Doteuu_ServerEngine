/// 서비스 호출 주체. 권한 검사와 감사 로그의 기준이 된다.
///
/// - M1: [`Principal::LocalUi`]만 사용
/// - M4: [`Principal::RemoteUser`] (비밀번호 로그인 세션)
/// - M5: [`Principal::Agent`] (MCP 토큰, Scope 제한)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    /// 같은 기기의 데스크톱/로컬 UI (실행 시 생성한 로컬 토큰으로 인증)
    LocalUi,
    /// 원격 브라우저 사용자 (로그인 세션)
    RemoteUser { session_id: String },
    /// AI 에이전트 (MCP 토큰)
    Agent { token_id: String },
}

impl Principal {
    /// 사람이 직접 조작하는 주체인지 (보안 설정 변경·승인 처리는 사람만 가능)
    pub fn is_human(&self) -> bool {
        !matches!(self, Principal::Agent { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_is_not_human() {
        assert!(Principal::LocalUi.is_human());
        assert!(Principal::RemoteUser { session_id: "s".into() }.is_human());
        assert!(!Principal::Agent { token_id: "t".into() }.is_human());
    }
}
