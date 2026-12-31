//! 서버용 포트 탐색
//!
//! BDS 1.26 기본 전송 방식 `transport=nethernet`(2026-11-23 실측)은 `server-port`에 **TCP**(IPv4·IPv6 겸용)를
//! 열고, 플레이어 데이터는 `server-udp-ports`의 **UDP**로 받는다. `raknet`은 같은 번호의 UDP를 쓴다.
//! 그래서 게임 포트는 TCP·UDP 양쪽이 모두 비어 있어야 한다.
//!
//! 새 서버의 포트는 항상 **포트 묶음** 안에서 고른다. 묶음을 공유기에 한 번만 포워딩해 두면
//! 이후 서버를 몇 개 만들어도 공유기를 다시 설정할 필요가 없다. (M1.5 명세 §3.3)

use std::{
    collections::HashSet,
    io,
    net::{Ipv4Addr, Ipv6Addr, TcpListener, UdpSocket},
};

use serde::Serialize;

/// 기본 포트 묶음: 서버당 2칸(게임 포트, IPv6 포트), 최대 30개 서버
pub const DEFAULT_PORT_BLOCK: PortBlock = PortBlock {
    start: 19132,
    end: 19191,
};

/// 비공개 서버가 쓰는 범위. 공유기에 포워딩하지 않아 인터넷에서 닿지 않는다 (같은 네트워크에서만 접속).
pub const LOCAL_ONLY_BLOCK: PortBlock = PortBlock {
    start: 19400,
    end: 19499,
};

/// 서버 포트를 할당하는 연속된 범위 (양 끝 포함)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortBlock {
    pub start: u16,
    pub end: u16,
}

impl PortBlock {
    /// 1024 이상이고 서버 1개(2칸) 이상 들어가는 범위만 허용
    pub fn new(start: u16, end: u16) -> Option<Self> {
        (start >= 1024 && end > start).then_some(Self { start, end })
    }

    /// 들어갈 수 있는 서버 수
    pub fn capacity(self) -> u16 {
        (u32::from(self.end) - u32::from(self.start)).div_ceil(2) as u16
    }

    pub fn contains(self, port: u16) -> bool {
        (self.start..=self.end).contains(&port)
    }

    pub fn overlaps(self, other: PortBlock) -> bool {
        self.start <= other.end && other.start <= self.end
    }

    /// (게임 포트, IPv6 포트) 쌍을 낮은 번호부터
    pub fn pairs(self) -> impl Iterator<Item = (u16, u16)> {
        (0..self.capacity()).map(move |i| (self.start + i * 2, self.start + i * 2 + 1))
    }
}

/// 시험 bind에 쓰는 주소. 실제 앱은 서버와 똑같이 모든 주소에서 확인한다.
/// 테스트는 이 PC 안에서만 확인한다: 모든 주소에서 열면 Windows 방화벽이 새로 빌드한 테스트
/// 프로그램마다 허용 창을 띄운다 (2027-01-01).
const PROBE_V4: Ipv4Addr = if cfg!(feature = "loopback-probe") { Ipv4Addr::LOCALHOST } else { Ipv4Addr::UNSPECIFIED };
const PROBE_V6: Ipv6Addr = if cfg!(feature = "loopback-probe") { Ipv6Addr::LOCALHOST } else { Ipv6Addr::UNSPECIFIED };

/// IPv4 UDP 포트를 지금 열 수 있는지 (Windows 예약 포트도 실패로 본다)
pub fn udp4_free(port: u16) -> bool {
    UdpSocket::bind((PROBE_V4, port)).is_ok()
}

/// IPv6 UDP 포트를 지금 열 수 있는지. IPv6가 없는 환경은 사용 가능으로 본다.
pub fn udp6_free(port: u16) -> bool {
    match UdpSocket::bind((PROBE_V6, port)) {
        Ok(_) => true,
        Err(e) => !matches!(
            e.kind(),
            io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
        ),
    }
}

/// IPv4 TCP 포트를 지금 열 수 있는지
pub fn tcp4_free(port: u16) -> bool {
    TcpListener::bind((PROBE_V4, port)).is_ok()
}

/// IPv6 TCP 포트를 지금 열 수 있는지. IPv6가 없는 환경은 사용 가능으로 본다.
pub fn tcp6_free(port: u16) -> bool {
    match TcpListener::bind((PROBE_V6, port)) {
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

/// OS가 지금 사용 중으로 기록한 포트 (TCP 대기 + UDP, IPv4·IPv6).
///
/// 시험 bind만으로는 부족하다: BDS는 포트를 재사용 허용(SO_REUSEADDR)으로 열어서, 실행 중인 서버의
/// 포트도 Windows에서는 bind가 성공해 버린다 (2026-11-23 실측). 그래서 OS 연결 표를 직접 읽는다.
pub fn os_ports_in_use() -> HashSet<u16> {
    os_table::listening_ports()
}

#[cfg(windows)]
mod os_table {
    use std::{collections::HashSet, ffi::c_void};

    use windows_sys::Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR},
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID,
            MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
            MIB_UDP6ROW_OWNER_PID, MIB_UDP6TABLE_OWNER_PID, MIB_UDPROW_OWNER_PID,
            MIB_UDPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER, UDP_TABLE_OWNER_PID,
        },
        Networking::WinSock::{AF_INET, AF_INET6},
    };

    /// 크기를 물어본 뒤 표를 읽는다. 그 사이 표가 커지면 다시 시도한다.
    fn read_table(call: impl Fn(*mut c_void, &mut u32) -> u32) -> Option<Vec<u64>> {
        let mut size = 0u32;
        let mut buf: Vec<u64> = Vec::new();
        for _ in 0..4 {
            match call(buf.as_mut_ptr().cast(), &mut size) {
                NO_ERROR => return Some(buf),
                ERROR_INSUFFICIENT_BUFFER => {
                    buf = vec![0u64; (size as usize).div_ceil(8) + 16];
                    size = (buf.len() * 8) as u32;
                }
                _ => return None,
            }
        }
        None
    }

    /// 표의 각 행에서 네트워크 바이트 순서의 로컬 포트를 꺼낸다
    macro_rules! collect_ports {
        ($out:ident, $buf:expr, $table:ty) => {
            if let Some(buf) = $buf.filter(|b| !b.is_empty()) {
                // SAFETY: OS가 이 형식으로 채운 8바이트 정렬 버퍼이고, 행 수는 표 머리의 값이다.
                unsafe {
                    let table = buf.as_ptr().cast::<$table>();
                    let first = std::ptr::addr_of!((*table).table).cast::<u8>();
                    let count = (*table).dwNumEntries as usize;
                    let rows = std::slice::from_raw_parts(
                        first.cast::<RowOf<$table>>(),
                        count,
                    );
                    $out.extend(rows.iter().map(|r| u16::from_be(r.dwLocalPort as u16)));
                }
            }
        };
    }

    /// 표 타입 → 행 타입
    trait HasRow {
        type Row;
    }
    type RowOf<T> = <T as HasRow>::Row;
    impl HasRow for MIB_TCPTABLE_OWNER_PID {
        type Row = MIB_TCPROW_OWNER_PID;
    }
    impl HasRow for MIB_TCP6TABLE_OWNER_PID {
        type Row = MIB_TCP6ROW_OWNER_PID;
    }
    impl HasRow for MIB_UDPTABLE_OWNER_PID {
        type Row = MIB_UDPROW_OWNER_PID;
    }
    impl HasRow for MIB_UDP6TABLE_OWNER_PID {
        type Row = MIB_UDP6ROW_OWNER_PID;
    }

    pub fn listening_ports() -> HashSet<u16> {
        let mut out = HashSet::new();
        let tcp = |family: u16| {
            read_table(move |p, s| unsafe {
                GetExtendedTcpTable(p, s, 0, u32::from(family), TCP_TABLE_OWNER_PID_LISTENER, 0)
            })
        };
        let udp = |family: u16| {
            read_table(move |p, s| unsafe {
                GetExtendedUdpTable(p, s, 0, u32::from(family), UDP_TABLE_OWNER_PID, 0)
            })
        };
        collect_ports!(out, tcp(AF_INET), MIB_TCPTABLE_OWNER_PID);
        collect_ports!(out, tcp(AF_INET6), MIB_TCP6TABLE_OWNER_PID);
        collect_ports!(out, udp(AF_INET), MIB_UDPTABLE_OWNER_PID);
        collect_ports!(out, udp(AF_INET6), MIB_UDP6TABLE_OWNER_PID);
        out
    }
}

#[cfg(target_os = "linux")]
mod os_table {
    use std::collections::HashSet;

    const TCP_LISTEN: &str = "0A";

    pub fn listening_ports() -> HashSet<u16> {
        let mut out = HashSet::new();
        for (file, listen_only) in [
            ("/proc/net/tcp", true),
            ("/proc/net/tcp6", true),
            ("/proc/net/udp", false),
            ("/proc/net/udp6", false),
        ] {
            let Ok(text) = std::fs::read_to_string(file) else {
                continue;
            };
            for line in text.lines().skip(1) {
                let mut fields = line.split_whitespace();
                let local = fields.nth(1);
                let state = fields.nth(1);
                if listen_only && state != Some(TCP_LISTEN) {
                    continue;
                }
                if let Some(port) = local
                    .and_then(|l| l.rsplit(':').next())
                    .and_then(|p| u16::from_str_radix(p, 16).ok())
                {
                    out.insert(port);
                }
            }
        }
        out
    }
}

/// 그 밖의 OS는 시험 bind로만 확인한다 (M7에서 보강)
#[cfg(not(any(windows, target_os = "linux")))]
mod os_table {
    pub fn listening_ports() -> std::collections::HashSet<u16> {
        std::collections::HashSet::new()
    }
}

/// 묶음 안에서 가장 낮은 빈 쌍을 찾는다. (19132/19133 → 19134/19135 → …)
pub fn find_free_pair(block: PortBlock, taken: &HashSet<u16>) -> Option<(u16, u16)> {
    block.pairs().find(|&(v4, v6)| pair_available(v4, v6, taken))
}

/// 묶음 안의 빈 쌍 수
pub fn count_free_pairs(block: PortBlock, taken: &HashSet<u16>) -> u16 {
    block
        .pairs()
        .filter(|&(v4, v6)| pair_available(v4, v6, taken))
        .count() as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(start: u16) -> PortBlock {
        PortBlock::new(start, start + 19).unwrap()
    }

    #[test]
    fn default_block_holds_thirty_servers() {
        assert_eq!(DEFAULT_PORT_BLOCK.capacity(), 30);
        let pairs: Vec<_> = DEFAULT_PORT_BLOCK.pairs().collect();
        assert_eq!(pairs[0], (19132, 19133));
        assert_eq!(pairs[29], (19190, 19191));
        assert!(DEFAULT_PORT_BLOCK.contains(19191));
        assert!(!DEFAULT_PORT_BLOCK.contains(19192));
        assert!(!DEFAULT_PORT_BLOCK.overlaps(LOCAL_ONLY_BLOCK));
    }

    #[test]
    fn invalid_blocks_are_rejected() {
        assert!(PortBlock::new(80, 200).is_none());
        assert!(PortBlock::new(20000, 20000).is_none());
        assert!(PortBlock::new(20001, 20000).is_none());
        assert_eq!(PortBlock::new(20000, 20001).unwrap().capacity(), 1);
        // 홀수 칸이면 마지막 칸은 쓰지 않는다
        let odd = PortBlock::new(20000, 20002).unwrap();
        assert_eq!(odd.pairs().collect::<Vec<_>>(), [(20000, 20001)]);
        // u16 끝에서도 넘치지 않는다
        assert_eq!(PortBlock::new(65534, 65535).unwrap().pairs().next(), Some((65534, 65535)));
    }

    #[test]
    fn skips_taken_ports() {
        let taken: HashSet<u16> = [40_132].into();
        let (v4, v6) = find_free_pair(block(40_132), &taken).unwrap();
        assert_ne!(v4, 40_132);
        assert_eq!(v6, v4 + 1);
    }

    #[test]
    fn stays_inside_the_block() {
        let b = PortBlock::new(45_132, 45_135).unwrap();
        let taken: HashSet<u16> = [45_132, 45_133, 45_134, 45_135].into();
        assert_eq!(find_free_pair(b, &taken), None);
        assert_eq!(count_free_pairs(b, &taken), 0);
        let one: HashSet<u16> = [45_132].into();
        assert_eq!(find_free_pair(b, &one), Some((45_134, 45_135)));
        assert_eq!(count_free_pairs(b, &one), 1);
    }

    #[test]
    fn skips_ports_in_use() {
        let _hold = UdpSocket::bind((PROBE_V4, 41_132)).unwrap();
        let (v4, _) = find_free_pair(block(41_132), &HashSet::new()).unwrap();
        assert_ne!(v4, 41_132);
    }

    #[test]
    fn skips_tcp_ports_in_use() {
        // nethernet은 게임 포트를 TCP로 연다
        let _hold = TcpListener::bind((PROBE_V6, 44_132)).unwrap();
        let (v4, _) = find_free_pair(block(44_132), &HashSet::new()).unwrap();
        assert_ne!(v4, 44_132);
    }

    /// BDS처럼 재사용 허용으로 연 포트도 OS 표에서 찾아야 한다
    #[test]
    fn os_table_sees_reuseaddr_sockets() {
        use socket2::{Domain, Protocol, Socket, Type};
        use std::net::SocketAddr;

        let tcp = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP)).unwrap();
        tcp.set_reuse_address(true).unwrap();
        tcp.bind(&SocketAddr::from((PROBE_V6, 46_132)).into()).unwrap();
        tcp.listen(1).unwrap();
        let udp = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).unwrap();
        udp.set_reuse_address(true).unwrap();
        udp.bind(&SocketAddr::from((PROBE_V4, 46_134)).into()).unwrap();

        let used = os_ports_in_use();
        assert!(used.contains(&46_132), "TCP listener not found");
        assert!(used.contains(&46_134), "UDP socket not found");

        let b = PortBlock::new(46_132, 46_137).unwrap();
        assert_eq!(find_free_pair(b, &used), Some((46_136, 46_137)));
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
