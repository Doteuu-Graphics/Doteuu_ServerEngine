//! 서버용 포트 탐색
//!
//! BDS 1.26 기본 전송 방식 `transport=nethernet`(2026-11-23 실측)은 `server-port`에 **TCP**(IPv4·IPv6 겸용)를
//! 열고, 플레이어 데이터는 `server-udp-ports`의 **UDP**로 받는다. `raknet`은 같은 번호의 UDP를 쓴다.
//! 그래서 게임 포트는 TCP·UDP 양쪽이 모두 비어 있어야 한다.

use std::{
    collections::HashSet,
    io,
    net::{TcpListener, UdpSocket},
};

/// 베드락 기본 포트 (IPv4, IPv6)
pub const BEDROCK_DEFAULT_PORTS: (u16, u16) = (19132, 19133);
/// 기본 포트부터 몇 쌍까지 찾아볼지
const SEARCH_PAIRS: u16 = 100;

/// IPv4 UDP 포트를 지금 열 수 있는지 (Windows 예약 포트도 실패로 본다)
pub fn udp4_free(port: u16) -> bool {
    UdpSocket::bind(("0.0.0.0", port)).is_ok()
}

/// IPv6 UDP 포트를 지금 열 수 있는지. IPv6가 없는 환경은 사용 가능으로 본다.
pub fn udp6_free(port: u16) -> bool {
    match UdpSocket::bind(("::", port)) {
        Ok(_) => true,
        Err(e) => !matches!(
            e.kind(),
            io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
        ),
    }
}

/// IPv4 TCP 포트를 지금 열 수 있는지
pub fn tcp4_free(port: u16) -> bool {
    TcpListener::bind(("0.0.0.0", port)).is_ok()
}

/// IPv6 TCP 포트를 지금 열 수 있는지. IPv6가 없는 환경은 사용 가능으로 본다.
pub fn tcp6_free(port: u16) -> bool {
    match TcpListener::bind(("::", port)) {
        Ok(_) => true,
        Err(e) => !matches!(
            e.kind(),
            io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
        ),
    }
}

/// 게임 포트로 쓸 수 있는지 (TCP·UDP, IPv4·IPv6 모두)
pub fn game_port_free(port: u16) -> bool {
    udp4_free(port) && udp6_free(port) && tcp4_free(port) && tcp6_free(port)
}

/// 포트 쌍이 사용 가능한지: 다른 인스턴스가 쓰지 않고(`taken`) 실제로 열 수 있어야 한다.
pub fn pair_available(v4: u16, v6: u16, taken: &HashSet<u16>) -> bool {
    v4 != v6
        && !taken.contains(&v4)
        && !taken.contains(&v6)
        && game_port_free(v4)
        && udp6_free(v6)
}

/// `server-udp-ports` 값에서 이 기기가 여는 포트들을 읽는다.
/// 형식: `19489`, `19400-19500`, `29489:19489`(공개:로컬), `IP:공개:로컬`, `[IPv6]:공개:로컬`
pub fn local_udp_ports(spec: &str) -> Vec<u16> {
    const MAX_RANGE: u16 = 1024;
    let local = spec.trim().rsplit(':').next().unwrap_or_default();
    match local.split_once('-') {
        Some((a, b)) => match (a.parse::<u16>(), b.parse::<u16>()) {
            (Ok(a), Ok(b)) if a <= b && b - a <= MAX_RANGE => (a..=b).collect(),
            _ => Vec::new(),
        },
        None => local.parse().ok().into_iter().collect(),
    }
}

/// 기본 포트부터 2씩 올려가며 빈 쌍을 찾는다. (19132/19133 → 19134/19135 → …)
pub fn find_free_pair(start: (u16, u16), taken: &HashSet<u16>) -> Option<(u16, u16)> {
    (0..SEARCH_PAIRS)
        .filter_map(|i| Some((start.0.checked_add(i * 2)?, start.1.checked_add(i * 2)?)))
        .find(|&(v4, v6)| pair_available(v4, v6, taken))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_taken_ports() {
        let start = (40_132, 40_133);
        let taken: HashSet<u16> = [40_132].into();
        let (v4, v6) = find_free_pair(start, &taken).unwrap();
        assert_ne!(v4, 40_132);
        assert_eq!(v6, v4 + 1);
    }

    #[test]
    fn skips_ports_in_use() {
        let start = (41_132, 41_133);
        let _hold = UdpSocket::bind(("0.0.0.0", 41_132)).unwrap();
        let (v4, _) = find_free_pair(start, &HashSet::new()).unwrap();
        assert_ne!(v4, 41_132);
    }

    #[test]
    fn skips_tcp_ports_in_use() {
        // nethernet은 게임 포트를 TCP로 연다
        let start = (44_132, 44_133);
        let _hold = TcpListener::bind(("::", 44_132)).unwrap();
        let (v4, _) = find_free_pair(start, &HashSet::new()).unwrap();
        assert_ne!(v4, 44_132);
    }

    #[test]
    fn same_port_for_both_is_rejected() {
        assert!(!pair_available(42_000, 42_000, &HashSet::new()));
    }

    #[test]
    fn parses_udp_port_specs() {
        assert_eq!(local_udp_ports("19489"), [19489]);
        assert_eq!(local_udp_ports("29489:19489"), [19489]);
        assert_eq!(local_udp_ports("12.19.20.18:19489:19490"), [19490]);
        assert_eq!(local_udp_ports("19400-19402"), [19400, 19401, 19402]);
        assert_eq!(
            local_udp_ports("[2001:db8::1]:21200-21201:19400-19401"),
            [19400, 19401]
        );
        assert!(local_udp_ports("").is_empty());
        assert!(local_udp_ports("abc").is_empty());
        assert!(local_udp_ports("5-1").is_empty());
    }
}
