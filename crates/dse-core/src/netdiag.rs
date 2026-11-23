//! 외부 접속 진단 (M1.5 명세 §3.5, §7)
//!
//! 사용자가 요청할 때만 실행하고, 공유기 설정은 **읽기만** 한다.
//! - 공인 IP: Cloudflare `cdn-cgi/trace` (IPv4 주소로 직접 요청)
//! - 공유기: SSDP로 UPnP 장치를 찾고, 제어 포트가 열려 있으면 WAN 주소를 읽는다
//! - 둘을 비교해 이중 NAT·CGNAT를 판별하고, 이 환경에 맞는 외부 접속 방식을 고른다

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket},
    time::Duration,
};

use serde::Serialize;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::{net::TcpStream, time::Instant};

use crate::{
    network::{AddressKind, host_addresses},
    provision::{
        http_client,
        ports::{PortBlock, count_free_pairs},
    },
    util::now_rfc3339,
};

const SSDP_ADDR: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(239, 255, 255, 250), 1900);
const SSDP_SEARCH: &str = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n";
const SSDP_WAIT: Duration = Duration::from_millis(2500);
const CONTROL_TIMEOUT: Duration = Duration::from_millis(1500);
const PUBLIC_IP_URL: &str = "https://1.1.1.1/cdn-cgi/trace";
const PUBLIC_IP_TIMEOUT: Duration = Duration::from_secs(6);

/// 공유기의 UPnP 상태
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UpnpState {
    /// UPnP 장치가 응답하지 않음
    NotFound,
    /// 장치는 응답하지만 제어할 수 없음 (공유기 설정에서 꺼져 있는 경우가 많음)
    ControlClosed,
    /// 포트 자동 개방 가능
    Available,
}

/// 공유기 바깥의 NAT 구조
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NatKind {
    /// 공유기가 공인 IP를 직접 가짐
    Direct,
    /// 공유기 앞에 다른 공유기·모뎀이 또 있음
    DoubleNat,
    /// 통신사 공유 IP (포트를 열 수 없음)
    Cgnat,
    /// 공유기 WAN 주소를 읽지 못해 판별 불가
    Unknown,
}

/// 이 환경에 맞는 외부 접속 방식
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ExternalRoute {
    /// 공유기에 포트 묶음이 포워딩돼 있음 (사용자 확인)
    PortBlockReady,
    /// 포트 자동 개방 가능
    AutoPort,
    /// 공유기에서 UPnP를 한 번 켜면 자동 개방 가능
    EnableUpnp,
    /// 공유기에 포트 묶음을 한 번 포워딩
    ForwardPortBlock,
    /// 앞단 공유기·모뎀까지 설정하거나 브리지 모드 필요
    UpstreamNat,
    /// 공인 IP가 없어 릴레이 필요
    NeedsRelay,
    /// 인터넷 연결 확인 실패
    Offline,
}

/// 진단 결과
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkDiagnosis {
    pub checked_at: String,
    pub lan_ip: Option<Ipv4Addr>,
    pub public_ip: Option<Ipv4Addr>,
    pub router_wan_ip: Option<Ipv4Addr>,
    pub upnp: UpnpState,
    pub nat: NatKind,
    pub route: ExternalRoute,
    pub port_block: PortBlock,
    /// 묶음에 들어가는 서버 수
    pub port_capacity: u16,
    /// 지금 새 서버에 쓸 수 있는 자리 수
    pub ports_free: u16,
}

/// 진단 실행. `taken`은 등록된 서버들이 쓰는 포트
pub async fn diagnose(
    block: PortBlock,
    taken: std::collections::HashSet<u16>,
    block_forwarded: bool,
) -> NetworkDiagnosis {
    let lan_ip = primary_lan_ip();
    let (upnp_result, public_ip) = tokio::join!(probe_upnp(lan_ip), fetch_public_ip());
    let (upnp, router_wan_ip) = upnp_result;
    let nat = classify_nat(router_wan_ip, public_ip);
    let ports_free = tokio::task::spawn_blocking(move || count_free_pairs(block, &taken))
        .await
        .unwrap_or(0);
    NetworkDiagnosis {
        checked_at: now_rfc3339(),
        lan_ip,
        public_ip,
        router_wan_ip,
        upnp,
        nat,
        route: choose_route(public_ip, upnp, nat, block_forwarded),
        port_block: block,
        port_capacity: block.capacity(),
        ports_free,
    }
}

/// 공유기 WAN 주소와 실제 공인 IP를 비교해 NAT 구조를 판별한다
pub fn classify_nat(router_wan: Option<Ipv4Addr>, public: Option<Ipv4Addr>) -> NatKind {
    let Some(wan) = router_wan else {
        return NatKind::Unknown;
    };
    let o = wan.octets();
    if o[0] == 100 && (64..128).contains(&o[1]) {
        NatKind::Cgnat
    } else if wan.is_private() || wan.is_link_local() {
        NatKind::DoubleNat
    } else {
        match public {
            Some(p) if p == wan => NatKind::Direct,
            Some(_) => NatKind::DoubleNat,
            None => NatKind::Unknown,
        }
    }
}

/// 진단 결과에 맞는 외부 접속 방식을 고른다
pub fn choose_route(
    public: Option<Ipv4Addr>,
    upnp: UpnpState,
    nat: NatKind,
    block_forwarded: bool,
) -> ExternalRoute {
    if public.is_none() {
        return ExternalRoute::Offline;
    }
    match (nat, upnp) {
        (NatKind::Cgnat, _) => ExternalRoute::NeedsRelay,
        (NatKind::DoubleNat, _) => ExternalRoute::UpstreamNat,
        _ if block_forwarded => ExternalRoute::PortBlockReady,
        (_, UpnpState::Available) => ExternalRoute::AutoPort,
        (_, UpnpState::ControlClosed) => ExternalRoute::EnableUpnp,
        (_, UpnpState::NotFound) => ExternalRoute::ForwardPortBlock,
    }
}

/// 인터넷으로 나가는 LAN 주소 (Tailscale·가상 어댑터 제외)
fn primary_lan_ip() -> Option<Ipv4Addr> {
    let lan: Vec<Ipv4Addr> = host_addresses()
        .into_iter()
        .filter(|a| a.kind == AddressKind::Lan)
        .map(|a| a.ip)
        .collect();
    // UDP connect는 패킷을 보내지 않고 경로만 고른다
    let routed = UdpSocket::bind(("0.0.0.0", 0))
        .and_then(|s| s.connect(("1.1.1.1", 53)).map(|()| s))
        .and_then(|s| s.local_addr())
        .ok()
        .and_then(|a| match a.ip() {
            IpAddr::V4(ip) => Some(ip),
            IpAddr::V6(_) => None,
        });
    routed
        .filter(|ip| lan.contains(ip))
        .or_else(|| lan.first().copied())
}

async fn probe_upnp(lan_ip: Option<Ipv4Addr>) -> (UpnpState, Option<Ipv4Addr>) {
    let Some(lan_ip) = lan_ip else {
        return (UpnpState::NotFound, None);
    };
    let Some(control) = discover_gateway(lan_ip).await else {
        return (UpnpState::NotFound, None);
    };
    let open = tokio::time::timeout(CONTROL_TIMEOUT, TcpStream::connect(control))
        .await
        .is_ok_and(|r| r.is_ok());
    if !open {
        return (UpnpState::ControlClosed, None);
    }
    match read_wan_ip(lan_ip).await {
        Some(wan) => (UpnpState::Available, Some(wan)),
        None => (UpnpState::ControlClosed, None),
    }
}

/// SSDP로 공유기를 찾아 장치 설명 주소(host:port)를 돌려준다
async fn discover_gateway(lan_ip: Ipv4Addr) -> Option<SocketAddr> {
    let socket = ssdp_socket(lan_ip).ok()?;
    for _ in 0..2 {
        socket.send_to(SSDP_SEARCH.as_bytes(), SSDP_ADDR).await.ok()?;
    }
    let deadline = Instant::now() + SSDP_WAIT;
    let mut buf = [0u8; 2048];
    loop {
        let (n, from) = tokio::time::timeout_at(deadline, socket.recv_from(&mut buf))
            .await
            .ok()?
            .ok()?;
        let text = String::from_utf8_lossy(&buf[..n]);
        if let Some(endpoint) = ssdp_location(&text).and_then(|l| location_endpoint(&l))
            // 응답한 장치 자신을 가리키는 주소만 믿는다
            && endpoint.ip() == from.ip()
        {
            return Some(endpoint);
        }
    }
}

fn ssdp_socket(lan_ip: Ipv4Addr) -> std::io::Result<tokio::net::UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.bind(&SocketAddrV4::new(lan_ip, 0).into())?;
    // PC에 어댑터가 여러 개면(Tailscale·WSL 등) 멀티캐스트가 엉뚱한 곳으로 나간다
    socket.set_multicast_if_v4(&lan_ip)?;
    socket.set_multicast_ttl_v4(2)?;
    socket.set_nonblocking(true)?;
    tokio::net::UdpSocket::from_std(socket.into())
}

async fn read_wan_ip(lan_ip: Ipv4Addr) -> Option<Ipv4Addr> {
    let mut options = igd_next::SearchOptions::default();
    options.bind_addr = SocketAddr::from((lan_ip, 0));
    options.timeout = Some(Duration::from_secs(3));
    options.single_search_timeout = Some(Duration::from_secs(2));
    let gateway = igd_next::aio::tokio::search_gateway(options).await.ok()?;
    match gateway.get_external_ip().await.ok()? {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(_) => None,
    }
}

async fn fetch_public_ip() -> Option<Ipv4Addr> {
    let client = http_client().ok()?;
    let body = client
        .get(PUBLIC_IP_URL)
        .timeout(PUBLIC_IP_TIMEOUT)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .text()
        .await
        .ok()?;
    parse_trace_ip(&body)
}

/// `cdn-cgi/trace` 응답의 `ip=` 줄
fn parse_trace_ip(body: &str) -> Option<Ipv4Addr> {
    body.lines()
        .find_map(|l| l.strip_prefix("ip="))
        .and_then(|v| v.trim().parse().ok())
}

/// SSDP 응답의 `LOCATION` 헤더
fn ssdp_location(response: &str) -> Option<String> {
    response.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("location")
            .then(|| value.trim().to_owned())
    })
}

/// `http://192.168.0.1:5000/rootDesc.xml` → `192.168.0.1:5000`
fn location_endpoint(location: &str) -> Option<SocketAddr> {
    let rest = location.strip_prefix("http://")?;
    let authority = rest.split('/').next()?;
    if authority.contains(':') {
        authority.parse().ok()
    } else {
        Some(SocketAddr::new(authority.parse().ok()?, 80))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> Ipv4Addr {
        s.parse().unwrap()
    }

    #[test]
    fn nat_classification() {
        let public = Some(ip("203.0.113.7"));
        assert_eq!(classify_nat(Some(ip("203.0.113.7")), public), NatKind::Direct);
        assert_eq!(classify_nat(Some(ip("192.168.1.2")), public), NatKind::DoubleNat);
        assert_eq!(classify_nat(Some(ip("10.0.0.2")), public), NatKind::DoubleNat);
        assert_eq!(classify_nat(Some(ip("100.64.1.2")), public), NatKind::Cgnat);
        assert_eq!(classify_nat(Some(ip("100.127.255.1")), public), NatKind::Cgnat);
        // 공유기 WAN이 공인 IP여도 실제 나가는 IP와 다르면 앞단 NAT가 있다
        assert_eq!(classify_nat(Some(ip("198.51.100.9")), public), NatKind::DoubleNat);
        assert_eq!(classify_nat(None, public), NatKind::Unknown);
        assert_eq!(classify_nat(Some(ip("198.51.100.9")), None), NatKind::Unknown);
    }

    #[test]
    fn route_selection() {
        let public = Some(ip("203.0.113.7"));
        use ExternalRoute as R;
        assert_eq!(choose_route(None, UpnpState::Available, NatKind::Direct, false), R::Offline);
        assert_eq!(choose_route(public, UpnpState::Available, NatKind::Direct, false), R::AutoPort);
        assert_eq!(choose_route(public, UpnpState::ControlClosed, NatKind::Unknown, false), R::EnableUpnp);
        assert_eq!(choose_route(public, UpnpState::NotFound, NatKind::Unknown, false), R::ForwardPortBlock);
        assert_eq!(choose_route(public, UpnpState::Available, NatKind::DoubleNat, true), R::UpstreamNat);
        assert_eq!(choose_route(public, UpnpState::Available, NatKind::Cgnat, true), R::NeedsRelay);
        assert_eq!(choose_route(public, UpnpState::ControlClosed, NatKind::Unknown, true), R::PortBlockReady);
    }

    #[test]
    fn parses_trace() {
        let body = "fl=1\nh=1.1.1.1\nip=203.0.113.7\nts=1\n";
        assert_eq!(parse_trace_ip(body), Some(ip("203.0.113.7")));
        assert_eq!(parse_trace_ip("ip=2001:db8::1\n"), None);
        assert_eq!(parse_trace_ip("nothing"), None);
    }

    #[test]
    fn parses_ssdp_location() {
        let r = "HTTP/1.1 200 OK\r\nST: x\r\nLocation: http://192.168.0.1:5000/rootDesc.xml\r\n\r\n";
        let location = ssdp_location(r).unwrap();
        assert_eq!(location, "http://192.168.0.1:5000/rootDesc.xml");
        assert_eq!(location_endpoint(&location), "192.168.0.1:5000".parse().ok());
        assert_eq!(location_endpoint("http://192.168.0.1/d.xml"), "192.168.0.1:80".parse().ok());
        assert_eq!(location_endpoint("https://192.168.0.1/d.xml"), None);
        assert_eq!(location_endpoint("http://evil.example/d.xml"), None);
    }
}
