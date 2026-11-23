//! 권한 검사. 모든 서비스 함수는 시작할 때 [`authorize`]를 호출한다. (ARCHITECTURE.md §10.1)

use crate::{CoreError, CoreResult, Principal};

/// 작업이 요구하는 권한 수준. MCP 토큰 Scope(read/operate/manage/admin)와 대응한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access {
    /// 상태·목록·로그·설정 조회
    Read,
    /// 시작/정지, 콘솔 명령, 백업 생성
    Operate,
    /// 설정 변경, 업데이트, 인스턴스 생성
    Manage,
    /// 삭제, 복원, 강제 종료
    Admin,
    /// 원격 접속·비밀번호·토큰·MCP 설정 — 사람만 가능
    Security,
}

pub fn authorize(who: &Principal, access: Access) -> CoreResult<()> {
    match who {
        Principal::LocalUi | Principal::RemoteUser { .. } => Ok(()),
        // 에이전트는 어떤 Scope로도 Security 불가.
        Principal::Agent { .. } if access == Access::Security => Err(CoreError::PermissionDenied),
        // TODO(M5): 토큰 저장소의 Scope·허용 인스턴스로 판정. 그 전까지 에이전트는 전부 거부.
        Principal::Agent { .. } => Err(CoreError::PermissionDenied),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn humans_allowed_agents_denied_for_now() {
        assert!(authorize(&Principal::LocalUi, Access::Security).is_ok());
        let agent = Principal::Agent {
            token_id: "t".into(),
        };
        assert!(authorize(&agent, Access::Read).is_err());
        assert!(authorize(&agent, Access::Security).is_err());
    }
}
