//! A UPnP media renderer (a DLNA DMR, such as a TV): finding it on the
//! network, reading its description, and calling its AVTransport actions.

use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use quick_xml::events::Event;
use quick_xml::Reader;

use crate::soap;
use crate::time::{format_hms, parse_hms};

pub const MEDIA_RENDERER: &str = "urn:schemas-upnp-org:device:MediaRenderer:1";
pub const AV_TRANSPORT: &str = "urn:schemas-upnp-org:service:AVTransport:1";
pub const RENDERING_CONTROL: &str = "urn:schemas-upnp-org:service:RenderingControl:1";

/// A renderer, by its description.
#[derive(Debug, Clone)]
pub struct Renderer {
    /// The URL of its description.
    pub location: String,
    /// "uuid:..."
    pub udn: String,
    pub friendly_name: String,
    pub manufacturer: String,
    pub model_name: String,
    /// The control URL of its AVTransport service, absolute.
    pub av_transport: String,
    /// The control URL of its RenderingControl service, absolute, if any.
    pub rendering_control: Option<String>,
}

/// The state of a renderer's transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportInfo {
    /// PLAYING, PAUSED_PLAYBACK, STOPPED, TRANSITIONING, NO_MEDIA_PRESENT
    pub state: String,
    /// OK, ERROR_OCCURRED
    pub status: String,
}

/// Where a renderer is in its track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionInfo {
    pub duration: Option<Duration>,
    pub position: Option<Duration>,
    pub uri: String,
}

/// Reads a renderer's description, fetched from `location` (the base of
/// relative URLs, unless the description has a URLBase).
pub fn parse_description(location: &str, xml: &str) -> anyhow::Result<Renderer> {
    let mut reader = Reader::from_str(xml);
    let mut path: Vec<String> = Vec::new();
    let mut text = String::new();
    let mut fields: HashMap<String, String> = HashMap::new();
    let mut services: Vec<(String, String)> = Vec::new(); // type, control URL
    let (mut service_type, mut control_url) = (String::new(), String::new());
    loop {
        match reader.read_event()? {
            Event::Start(e) => {
                path.push(String::from_utf8_lossy(e.local_name().as_ref()).into_owned());
                text.clear();
            }
            Event::Text(t) => text.push_str(&t.unescape()?),
            Event::End(_) => {
                let p = path.join("/");
                let v = text.trim().to_string();
                match p.as_str() {
                    "root/URLBase" | "root/device/UDN" | "root/device/friendlyName"
                    | "root/device/manufacturer" | "root/device/modelName" | "root/device/deviceType" => {
                        fields.insert(p.clone(), v);
                    }
                    "root/device/serviceList/service/serviceType" => service_type = v,
                    "root/device/serviceList/service/controlURL" => control_url = v,
                    "root/device/serviceList/service" => {
                        services.push((std::mem::take(&mut service_type), std::mem::take(&mut control_url)))
                    }
                    _ => {}
                }
                path.pop();
                text.clear();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let base = fields.get("root/URLBase").filter(|b| !b.is_empty()).cloned().unwrap_or_else(|| location.to_string());
    let field = |k: &str| fields.get(k).cloned().unwrap_or_default();
    let control = |t: &str| services.iter().find(|(st, _)| st == t).map(|(_, u)| resolve(&base, u));
    Ok(Renderer {
        location: location.to_string(),
        udn: field("root/device/UDN"),
        friendly_name: field("root/device/friendlyName"),
        manufacturer: field("root/device/manufacturer"),
        model_name: field("root/device/modelName"),
        av_transport: control(AV_TRANSPORT).ok_or_else(|| anyhow!("{location} has no AVTransport service"))?,
        rendering_control: control(RENDERING_CONTROL),
    })
}

/// `url` resolved against `base` (absolute URLs, absolute paths and
/// relative paths; enough for device descriptions).
fn resolve(base: &str, url: &str) -> String {
    if url.contains("://") {
        return url.to_string();
    }
    let scheme_end = base.find("://").map(|i| i + 3).unwrap_or(0);
    let host_end = base[scheme_end..].find('/').map(|i| scheme_end + i).unwrap_or(base.len());
    if let Some(stripped) = url.strip_prefix('/') {
        return format!("{}/{}", &base[..host_end], stripped);
    }
    let dir_end = base[host_end..].rfind('/').map(|i| host_end + i + 1).unwrap_or(base.len());
    if dir_end == base.len() && !base.ends_with('/') {
        return format!("{base}/{url}");
    }
    format!("{}{}", &base[..dir_end], url)
}

impl Renderer {
    /// Fetches the description at `location`.
    pub fn fetch(agent: &ureq::Agent, location: &str) -> anyhow::Result<Renderer> {
        let xml = agent.get(location).call().with_context(|| format!("fetching {location}"))?.into_string()?;
        parse_description(location, &xml)
    }

    /// The IP address of its description's host.
    pub fn ip(&self) -> Option<IpAddr> {
        let rest = self.location.split("://").nth(1)?;
        let host = rest.split(['/', ':']).next()?;
        host.parse().ok()
    }

    fn av(&self, agent: &ureq::Agent, action: &str, args: &[(&str, &str)]) -> anyhow::Result<HashMap<String, String>> {
        let mut all = vec![("InstanceID", "0")];
        all.extend_from_slice(args);
        soap::call(agent, &self.av_transport, AV_TRANSPORT, action, &all)
    }

    pub fn set_uri(&self, agent: &ureq::Agent, uri: &str, metadata: &str) -> anyhow::Result<()> {
        self.av(agent, "SetAVTransportURI", &[("CurrentURI", uri), ("CurrentURIMetaData", metadata)]).map(|_| ())
    }

    pub fn play(&self, agent: &ureq::Agent) -> anyhow::Result<()> {
        self.av(agent, "Play", &[("Speed", "1")]).map(|_| ())
    }

    pub fn pause(&self, agent: &ureq::Agent) -> anyhow::Result<()> {
        self.av(agent, "Pause", &[]).map(|_| ())
    }

    pub fn stop(&self, agent: &ureq::Agent) -> anyhow::Result<()> {
        self.av(agent, "Stop", &[]).map(|_| ())
    }

    /// Seeks to `to` from the start of the track.
    pub fn seek(&self, agent: &ureq::Agent, to: Duration) -> anyhow::Result<()> {
        self.av(agent, "Seek", &[("Unit", "REL_TIME"), ("Target", &format_hms(to))]).map(|_| ())
    }

    fn rc(&self, agent: &ureq::Agent, action: &str, args: &[(&str, &str)]) -> anyhow::Result<HashMap<String, String>> {
        let url = self.rendering_control.as_deref().ok_or_else(|| anyhow!("the renderer has no RenderingControl"))?;
        let mut all = vec![("InstanceID", "0"), ("Channel", "Master")];
        all.extend_from_slice(args);
        soap::call(agent, url, RENDERING_CONTROL, action, &all)
    }

    /// The volume (0 to 100 on most renderers) and whether it is muted.
    pub fn volume(&self, agent: &ureq::Agent) -> anyhow::Result<(u32, bool)> {
        let v = self.rc(agent, "GetVolume", &[])?.get("CurrentVolume").and_then(|v| v.trim().parse().ok()).unwrap_or(0);
        let m = self.rc(agent, "GetMute", &[])?.get("CurrentMute").map(|m| m.trim() == "1" || m.trim() == "true").unwrap_or(false);
        Ok((v, m))
    }

    pub fn set_volume(&self, agent: &ureq::Agent, volume: u32) -> anyhow::Result<()> {
        self.rc(agent, "SetVolume", &[("DesiredVolume", &volume.to_string())]).map(|_| ())
    }

    pub fn set_mute(&self, agent: &ureq::Agent, mute: bool) -> anyhow::Result<()> {
        self.rc(agent, "SetMute", &[("DesiredMute", if mute { "1" } else { "0" })]).map(|_| ())
    }

    pub fn transport_info(&self, agent: &ureq::Agent) -> anyhow::Result<TransportInfo> {
        let out = self.av(agent, "GetTransportInfo", &[])?;
        Ok(TransportInfo {
            state: out.get("CurrentTransportState").cloned().unwrap_or_default(),
            status: out.get("CurrentTransportStatus").cloned().unwrap_or_default(),
        })
    }

    pub fn position_info(&self, agent: &ureq::Agent) -> anyhow::Result<PositionInfo> {
        let out = self.av(agent, "GetPositionInfo", &[])?;
        let time = |k: &str| out.get(k).and_then(|v| parse_hms(v));
        Ok(PositionInfo {
            duration: time("TrackDuration"),
            position: time("RelTime"),
            uri: out.get("TrackURI").cloned().unwrap_or_default(),
        })
    }
}

impl std::fmt::Display for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ip = self.ip().map(|i| i.to_string()).unwrap_or_default();
        write!(f, "{} ({} {}, {}, {})", self.friendly_name, self.manufacturer, self.model_name, ip, self.udn)
    }
}

/// The LOCATION of an SSDP response, if it is one.
fn ssdp_location(response: &str) -> Option<String> {
    let mut lines = response.lines();
    if !lines.next()?.starts_with("HTTP/1.1 200") {
        return None;
    }
    lines.find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case("location").then(|| v.trim().to_string())
    })
}

/// The descriptions' locations of the renderers answering a search within
/// `wait`; at `to` (a renderer's address), or by multicast when none.
pub fn search(to: Option<IpAddr>, wait: Duration) -> anyhow::Result<BTreeSet<String>> {
    search_for(MEDIA_RENDERER, to, wait)
}

/// The descriptions' locations of what answers a search for `st`.
pub fn search_for(st: &str, to: Option<IpAddr>, wait: Duration) -> anyhow::Result<BTreeSet<String>> {
    let msg = format!(
        "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: {}\r\nST: {st}\r\n\r\n",
        wait.as_secs().max(1)
    );
    // to an address: from any; to all: from every interface's address (the
    // default route may be a VPN's), else from any
    let mut sockets = Vec::new();
    match to {
        Some(ip) => {
            let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
            s.send_to(msg.as_bytes(), (ip, 1900))?;
            sockets.push(s);
        }
        None => {
            let locals: Vec<Ipv4Addr> = crate::netid::current().iter().flat_map(|n| n.addresses.iter().map(|a| a.0)).filter(|a| !a.is_loopback()).collect();
            for local in &locals {
                let Ok(s) = UdpSocket::bind((*local, 0)) else { continue };
                if s.set_multicast_ttl_v4(2).is_ok() && s.send_to(msg.as_bytes(), (Ipv4Addr::new(239, 255, 255, 250), 1900)).is_ok() {
                    sockets.push(s);
                }
            }
            if sockets.is_empty() {
                let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
                s.send_to(msg.as_bytes(), (Ipv4Addr::new(239, 255, 255, 250), 1900))?;
                sockets.push(s);
            }
        }
    }
    let found = std::sync::Mutex::new(BTreeSet::new());
    let deadline = Instant::now() + wait;
    std::thread::scope(|scope| {
        for socket in &sockets {
            let found = &found;
            scope.spawn(move || {
                let mut buf = [0u8; 4096];
                loop {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() || socket.set_read_timeout(Some(left)).is_err() {
                        break;
                    }
                    match socket.recv_from(&mut buf) {
                        Ok((n, _)) => {
                            if let Some(l) = ssdp_location(&String::from_utf8_lossy(&buf[..n])) {
                                found.lock().unwrap().insert(l);
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
        }
    });
    Ok(found.into_inner().unwrap())
}

/// The renderer `which` names: a description URL, an IP address, a UDN, or
/// a part of its friendly name.
pub fn find(agent: &ureq::Agent, which: &str) -> anyhow::Result<Renderer> {
    if which.starts_with("http://") || which.starts_with("https://") {
        return Renderer::fetch(agent, which);
    }
    let ip: Option<IpAddr> = which.parse().ok();
    let locations = search(ip, Duration::from_secs(2))?;
    let mut matching = Vec::new();
    for l in &locations {
        let r = match Renderer::fetch(agent, l) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let name = which.to_lowercase();
        if ip.is_some()
            || r.udn.eq_ignore_ascii_case(which)
            || r.udn.trim_start_matches("uuid:").eq_ignore_ascii_case(which)
            || r.friendly_name.to_lowercase().contains(&name)
        {
            matching.push(r);
        }
    }
    match matching.len() {
        0 => bail!("no renderer {which:?} answered"),
        1 => Ok(matching.remove(0)),
        _ => bail!(
            "{which:?} names several renderers: {}",
            matching.iter().map(|r| r.to_string()).collect::<Vec<_>>().join("; ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samsung_description() {
        let xml = std::fs::read_to_string("tests/data/samsung-ue55h6200.xml").unwrap();
        let r = parse_description("http://192.168.1.13:7676/smp_15_", &xml).unwrap();
        assert_eq!(r.udn, "uuid:00000000-0000-1000-0000-000000000000");
        assert_eq!(r.friendly_name, "[TV]Samsung LED55");
        assert_eq!(r.model_name, "UE55H6200");
        assert_eq!(r.av_transport, "http://192.168.1.13:7676/smp_23_");
        assert_eq!(r.rendering_control.as_deref(), Some("http://192.168.1.13:7676/smp_17_"));
        assert_eq!(r.ip(), Some("192.168.1.13".parse().unwrap()));
    }

    #[test]
    fn resolving() {
        assert_eq!(resolve("http://a:1/desc.xml", "/ctl"), "http://a:1/ctl");
        assert_eq!(resolve("http://a:1/dev/desc.xml", "ctl"), "http://a:1/dev/ctl");
        assert_eq!(resolve("http://a:1", "ctl"), "http://a:1/ctl");
        assert_eq!(resolve("http://a:1/x", "http://b/ctl"), "http://b/ctl");
    }

    #[test]
    fn ssdp_response_location() {
        let r = "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nLOCATION: http://192.168.1.13:7676/smp_15_\r\nST: x\r\n\r\n";
        assert_eq!(ssdp_location(r).as_deref(), Some("http://192.168.1.13:7676/smp_15_"));
        assert_eq!(ssdp_location("NOTIFY * HTTP/1.1\r\nLOCATION: x\r\n\r\n"), None);
    }
}
