//! 서버용 UDP 포트 탐색

use std::{collections::HashSet, io, net::UdpSocket};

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

/// 포트 쌍이 사용 가능한지: 다른 인스턴스가 쓰지 않고(`taken`) 실제로 열 수 있어야 한다.
pub fn pair_available(v4: u16, v6: u16, taken: &HashSet<u16>) -> bool {
    v4 != v6 && !taken.contains(&v4) && !taken.contains(&v6) && udp4_free(v4) && udp6_free(v6)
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
    fn same_port_for_both_is_rejected() {
        assert!(!pair_available(42_000, 42_000, &HashSet::new()));
    }
}
