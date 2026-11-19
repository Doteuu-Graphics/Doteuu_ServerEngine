//! 이 기기의 접속 주소 (LAN / Tailscale) — 서버 접속 안내와 원격 접속(M4) 안내에 쓴다.

use std::net::Ipv4Addr;

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AddressKind {
    /// 같은 기기 (127.0.0.1)
    Loopback,
    /// 같은 공유기·사설망 (10/8, 172.16/12, 192.168/16)
    Lan,
    /// Tailscale (CGNAT 100.64.0.0/10)
    Tailscale,
    /// 그 밖의 주소 (공인 IP 등)
    Other,
    /// 가상 머신·WSL·Docker용 가상 어댑터 (다른 기기에서 쓰는 주소가 아님)
    Virtual,
}

/// 가상 어댑터로 보는 이름 조각 (대소문자 무시)
const VIRTUAL_ADAPTERS: &[&str] = &[
    "vethernet", "vmware", "virtualbox", "hyper-v", "wsl", "docker", "vmnet", "virbr", "veth",
    "br-", "npcap",
];

fn is_virtual_adapter(name: &str) -> bool {
    let name = name.to_lowercase();
    VIRTUAL_ADAPTERS.iter().any(|v| name.contains(v))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostAddress {
    pub ip: Ipv4Addr,
    pub kind: AddressKind,
    /// 네트워크 어댑터 이름
    pub interface: String,
}

pub fn classify(ip: Ipv4Addr) -> Option<AddressKind> {
    let o = ip.octets();
    if ip.is_loopback() {
        Some(AddressKind::Loopback)
    } else if ip.is_link_local() || ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() {
        None
    } else if o[0] == 100 && (64..128).contains(&o[1]) {
        Some(AddressKind::Tailscale)
    } else if ip.is_private() {
        Some(AddressKind::Lan)
    } else {
        Some(AddressKind::Other)
    }
}

/// 이 기기의 IPv4 주소 목록 (같은 기기 → Tailscale → LAN → 기타 순)
pub fn host_addresses() -> Vec<HostAddress> {
    let mut out: Vec<HostAddress> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|iface| match iface.ip() {
            std::net::IpAddr::V4(ip) => classify(ip).map(|kind| HostAddress {
                ip,
                kind: if kind == AddressKind::Lan && is_virtual_adapter(&iface.name) {
                    AddressKind::Virtual
                } else {
                    kind
                },
                interface: iface.name.clone(),
            }),
            std::net::IpAddr::V6(_) => None,
        })
        .collect();
    if !out.iter().any(|a| a.kind == AddressKind::Loopback) {
        out.push(HostAddress {
            ip: Ipv4Addr::LOCALHOST,
            kind: AddressKind::Loopback,
            interface: "loopback".into(),
        });
    }
    let rank = |k: AddressKind| match k {
        AddressKind::Loopback => 0,
        AddressKind::Tailscale => 1,
        AddressKind::Lan => 2,
        AddressKind::Other => 3,
        AddressKind::Virtual => 4,
    };
    out.sort_by_key(|a| (rank(a.kind), a.ip));
    out.dedup_by_key(|a| a.ip);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification() {
        let c = |s: &str| classify(s.parse().unwrap());
        assert_eq!(c("127.0.0.1"), Some(AddressKind::Loopback));
        assert_eq!(c("192.168.0.10"), Some(AddressKind::Lan));
        assert_eq!(c("10.1.2.3"), Some(AddressKind::Lan));
        assert_eq!(c("172.20.0.1"), Some(AddressKind::Lan));
        assert_eq!(c("100.101.102.103"), Some(AddressKind::Tailscale));
        assert_eq!(c("100.63.0.1"), Some(AddressKind::Other));
        assert_eq!(c("169.254.1.1"), None);
        assert_eq!(c("8.8.8.8"), Some(AddressKind::Other));
    }

    #[test]
    fn virtual_adapter_names() {
        assert!(is_virtual_adapter("vEthernet (Default Switch)"));
        assert!(is_virtual_adapter("VMware Network Adapter VMnet8"));
        assert!(is_virtual_adapter("docker0"));
        assert!(!is_virtual_adapter("이더넷"));
        assert!(!is_virtual_adapter("Wi-Fi"));
        assert!(!is_virtual_adapter("eth0"));
        assert!(!is_virtual_adapter("Tailscale"));
    }

    #[test]
    fn always_has_loopback() {
        let list = host_addresses();
        assert_eq!(list[0].kind, AddressKind::Loopback);
    }
}
