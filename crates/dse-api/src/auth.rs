use axum::{
    extract::{Request, State},
    http::{StatusCode, header::AUTHORIZATION},
    middleware::Next,
    response::Response,
};
use dse_core::Principal;

use crate::ApiState;

/// 32바이트 난수 토큰 (16진수 64자)
pub fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("OS random source unavailable");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `Authorization: Bearer <로컬 토큰>` 검사 후 [`Principal::LocalUi`]를 요청에 붙인다.
/// (M4에서 원격 세션, M5에서 MCP 토큰 주체가 추가된다)
pub async fn require_local_token(
    State(state): State<ApiState>,
    mut req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let presented = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));

    match presented.and_then(|t| principal_for(&state, t)) {
        Some(who) => {
            req.extensions_mut().insert(who);
            Ok(next.run(req).await)
        }
        None => Err(StatusCode::UNAUTHORIZED),
    }
}

/// 토큰에 해당하는 호출 주체 (M1: 로컬 토큰 → LocalUi만)
pub fn principal_for(state: &ApiState, token: &str) -> Option<Principal> {
    constant_time_eq(token.as_bytes(), state.local_token.as_bytes()).then_some(Principal::LocalUi)
}

/// 길이가 같을 때 비교 시간이 내용과 무관한 비교
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_hex() {
        let a = generate_token();
        let b = generate_token();
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn constant_time_eq_works() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }
}
