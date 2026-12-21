//! The networks this computer is on, told by their routers (the MAC
//! address of each interface's default gateway), as dms's netid: Cast Relay
//! serves only on networks allowed (config: allowed_networks), a laptop's
//! home, not a café's. Also the interfaces' addresses, to search on all of
//! them (not only the default route's, a VPN's).

use std::net::Ipv4Addr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The network an interface is on.
#[derive(Clone, Debug, PartialEq)]
pub struct Network {
    pub index: u32,
    /// The interface's name ("Ethernet").
    pub interface: String,
    /// Its IPv4 addresses and their prefix lengths.
    pub addresses: Vec<(Ipv4Addr, u8)>,
    /// Its default gateway, if any.
    pub gateway: Option<Ipv4Addr>,
    /// The gateway's MAC address, "aa:bb:cc:dd:ee:ff"; None when not known
    /// (or no gateway: a VPN's, a virtual interface).
    pub router: Option<String>,
}

impl Network {
    /// Whether the address is on the interface's network.
    pub fn has(&self, ip: Ipv4Addr) -> bool {
        self.addresses.iter().any(|(a, len)| {
            let mask = if *len == 0 { 0 } else { u32::MAX << (32 - u32::from(*len).min(32)) };
            u32::from(*a) & mask == u32::from(ip) & mask
        })
    }
}

/// The networks now, asked anew at most every few seconds (asking costs
/// milliseconds; a laptop moves).
pub fn current() -> Vec<Network> {
    static CACHE: Mutex<Option<(Instant, Vec<Network>)>> = Mutex::new(None);
    let mut c = CACHE.lock().unwrap();
    if let Some((at, n)) = c.as_ref() {
        if at.elapsed() < Duration::from_secs(5) {
            return n.clone();
        }
    }
    let n = ask();
    *c = Some((Instant::now(), n.clone()));
    n
}

/// A MAC address as Network::router has it: lower case, colons; None for
/// none.
pub fn normal_mac(mac: &str) -> Option<String> {
    let bytes: Vec<u8> = mac.split([':', '-']).map(|b| u8::from_str_radix(b.trim(), 16)).collect::<Result<_, _>>().ok()?;
    (bytes.len() == 6 && bytes.iter().any(|b| *b != 0)).then(|| bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":"))
}

#[cfg(windows)]
fn ask() -> Vec<Network> {
    use windows::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, SendARP, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
    let mut size = 15000u32;
    let mut buf: Vec<u64>;
    loop {
        buf = vec![0u64; size as usize / 8 + 1];
        let r = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_INET.0),
                GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
                None,
                Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
                &mut size,
            )
        };
        match r {
            0 => break,
            111 => continue, // ERROR_BUFFER_OVERFLOW
            _ => return Vec::new(),
        }
    }
    let ipv4 = |sa: *const windows::Win32::Networking::WinSock::SOCKADDR| -> Option<Ipv4Addr> {
        if sa.is_null() || unsafe { (*sa).sa_family } != AF_INET {
            return None;
        }
        let sin = unsafe { &*(sa as *const SOCKADDR_IN) };
        Some(Ipv4Addr::from(u32::from_be(unsafe { sin.sin_addr.S_un.S_addr })))
    };
    let mut networks = Vec::new();
    let mut a = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !a.is_null() {
        let ad = unsafe { &*a };
        a = ad.Next;
        if ad.OperStatus != IfOperStatusUp {
            continue;
        }
        let mut addresses = Vec::new();
        let mut u = ad.FirstUnicastAddress;
        while !u.is_null() {
            let ua = unsafe { &*u };
            if let Some(ip) = ipv4(ua.Address.lpSockaddr) {
                addresses.push((ip, ua.OnLinkPrefixLength));
            }
            u = ua.Next;
        }
        if addresses.is_empty() {
            continue;
        }
        let mut gateway = None;
        let mut g = ad.FirstGatewayAddress;
        while !g.is_null() {
            let ga = unsafe { &*g };
            if let Some(ip) = ipv4(ga.Address.lpSockaddr).filter(|ip| !ip.is_unspecified()) {
                gateway = Some(ip);
                break;
            }
            g = ga.Next;
        }
        // the gateway's MAC address: from the cache, else asked on the network
        let router = gateway.and_then(|ip| {
            let mut mac = [0u8; 8];
            let mut n = mac.len() as u32;
            let dest = u32::from_ne_bytes(ip.octets());
            if unsafe { SendARP(dest, 0, mac.as_mut_ptr() as *mut _, &mut n) } != 0 {
                return None;
            }
            normal_mac(&mac[..n as usize].iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":"))
        });
        let interface = unsafe { ad.FriendlyName.to_string() }.unwrap_or_default();
        networks.push(Network { index: unsafe { ad.Anonymous1.Anonymous.IfIndex }, interface, addresses, gateway, router });
    }
    networks
}

#[cfg(windows)]
/// The networks the computer is on that have a router: their routers and
/// the names Windows gives them ("Síť", a Wi-Fi's name).
pub fn named() -> Vec<(String, String)> {
    use std::os::windows::process::CommandExt;
    let names: std::collections::HashMap<u32, String> = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", "[Console]::OutputEncoding = [Text.Encoding]::UTF8; Get-NetConnectionProfile | ForEach-Object { \"$($_.InterfaceIndex)=$($_.Name)\" }"])
        .creation_flags(0x0800_0000)
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| {
                    let (i, n) = l.trim().split_once('=')?;
                    Some((i.parse().ok()?, n.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();
    crate::netid::current()
        .into_iter()
        .filter_map(|n| {
            let router = n.router?;
            let name = names.get(&n.index).cloned().unwrap_or_else(|| n.interface.clone());
            Some((router, name))
        })
        .collect()
}

#[cfg(not(windows))]
#[allow(dead_code)]
pub fn named() -> Vec<(String, String)> {
    current().into_iter().filter_map(|n| Some((n.router?, n.interface))).collect()
}

#[cfg(not(windows))]
fn ask() -> Vec<Network> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macs_and_subnets() {
        assert_eq!(normal_mac("98-3B-67-A5-C2-A0").as_deref(), Some("98:3b:67:a5:c2:a0"));
        assert_eq!(normal_mac("00:00:00:00:00:00"), None);
        let n = Network { index: 1, interface: "Ethernet".into(), addresses: vec![("192.168.1.10".parse().unwrap(), 24)], gateway: None, router: None };
        assert!(n.has("192.168.1.13".parse().unwrap()));
        assert!(!n.has("192.168.2.13".parse().unwrap()));
    }
}
