//! DIAL: how phones find a screen for YouTube on the network and start it.
//! The screen answers SSDP searches for DIAL devices with the URL of its
//! description, whose Application-URL header says where its apps are;
//! a phone casting POSTs its pairing code to the YouTube app there.
//! As peer-dial (yt-cast-receiver's DIAL server) does.

use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use quick_xml::escape::escape;
use socket2::{Domain, Protocol, Socket, Type};
use tiny_http::{Header, Method, Request, Response};

pub const DEVICE_TYPE: &str = "urn:dial-multiscreen-org:device:dial:1";
pub const SERVICE_TYPE: &str = "urn:dial-multiscreen-org:service:dial:1";
const SSDP_ADDR: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
const SERVER: &str = "Windows/10.0 UPnP/1.1 cast-relay/0.1";

/// The DIAL screen.
pub struct Dial {
    pub uuid: String,
    /// Its name in the apps (changed when another Cast Relay offers the
    /// same device, see receiver::run_all).
    pub name: std::sync::Mutex<String>,
    /// Pairing codes of phones launching the YouTube app.
    pub launches: Sender<String>,
}

fn header(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("valid header")
}

fn xml(body: String) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_string(body).with_header(header("Content-Type", "application/xml"))
}

/// The device description.
pub fn device_description(base: &str, uuid: &str, name: &str) -> String {
    format!(
        concat!(
            r#"<?xml version="1.0"?><root xmlns="urn:schemas-upnp-org:device-1-0">"#,
            "<specVersion><major>1</major><minor>0</minor></specVersion><URLBase>{base}</URLBase>",
            "<device><deviceType>{dt}</deviceType><friendlyName>{name}</friendlyName>",
            "<manufacturer>Cast Relay</manufacturer><modelName>Cast Relay</modelName><UDN>uuid:{uuid}</UDN>",
            "<serviceList><service><serviceType>{st}</serviceType><serviceId>urn:dial-multiscreen-org:serviceId:dial</serviceId>",
            "<controlURL>/dial/notfound</controlURL><eventSubURL>/dial/notfound</eventSubURL><SCPDURL>/dial/notfound</SCPDURL>",
            "</service></serviceList></device></root>"
        ),
        base = escape(base),
        dt = DEVICE_TYPE,
        name = escape(name),
        uuid = escape(uuid),
        st = SERVICE_TYPE
    )
}

/// The YouTube app's description: always running (the screen is there).
pub fn app_description() -> String {
    concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?><service xmlns="urn:dial-multiscreen-org:schemas:dial" dialVer="1.7">"#,
        r#"<name>YouTube</name><options allowStop="false"/><state>running</state><link rel="run" href="run"/></service>"#
    )
    .to_string()
}

/// The pairing code in a launch's body ("pairingCode=...&theme=cl&...").
pub fn pairing_code(body: &str) -> Option<String> {
    body.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == "pairingCode" && !v.is_empty()).then(|| decode(v))
    })
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    out.push(v);
                    i += 2;
                } else {
                    out.push(b'%');
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Dial {
    /// Answers a request under /dial.
    pub fn handle(&self, mut req: Request) {
        let host = req
            .headers()
            .iter()
            .find(|h| h.field.equiv("Host"))
            .map(|h| h.value.as_str().to_string())
            .unwrap_or_default();
        let base = format!("http://{host}/dial");
        let path = req.url().split('?').next().unwrap_or("").to_string();
        let remote = req.remote_addr().map(|a| a.to_string()).unwrap_or_default();
        crate::debug!("dial: {remote} {} {path}", req.method());
        let _ = match (req.method().clone(), path.as_str()) {
            (Method::Get, "/dial/device-desc.xml") => {
                let name = self.name.lock().unwrap().clone();
                let r = xml(device_description(&base, &self.uuid, &name))
                    .with_header(header("Application-URL", &format!("{base}/apps")));
                req.respond(r)
            }
            (Method::Get, "/dial/apps") => req.respond(Response::empty(204)),
            (Method::Get, "/dial/apps/YouTube") => req.respond(xml(app_description())),
            (Method::Post, "/dial/apps/YouTube") => {
                let mut body = String::new();
                let _ = req.as_reader().take(64 * 1024).read_to_string(&mut body);
                match pairing_code(&body) {
                    Some(code) => {
                        let _ = self.launches.send(code);
                        req.respond(
                            Response::empty(201).with_header(header("Location", &format!("{base}/apps/YouTube/run"))),
                        )
                    }
                    None => {
                        crate::info!("dial: a launch without a pairing code: {body}");
                        req.respond(Response::empty(400))
                    }
                }
            }
            (Method::Delete, p) if p.starts_with("/dial/apps/YouTube/") => req.respond(Response::empty(405)),
            _ => req.respond(Response::empty(404)),
        };
    }
}

/// The ST of an M-SEARCH request, if it is one.
pub fn search_target(msg: &str) -> Option<String> {
    let mut lines = msg.lines();
    if !lines.next()?.starts_with("M-SEARCH") {
        return None;
    }
    lines.find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case("ST").then(|| v.trim().to_string())
    })
}

/// Whether the screen answers a search for `st`.
pub fn answers(st: &str, uuid: &str) -> bool {
    st == DEVICE_TYPE || st == SERVICE_TYPE || st == "upnp:rootdevice" || st == "ssdp:all" || st == format!("uuid:{uuid}")
}

fn ssdp_socket(local: Ipv4Addr) -> anyhow::Result<UdpSocket> {
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    // the port is shared with Windows' SSDP service and other servers (dms)
    s.set_reuse_address(true)?;
    s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, 1900)).into())?;
    s.join_multicast_v4(&SSDP_ADDR, &local)?;
    s.set_multicast_if_v4(&local)?;
    s.set_multicast_ttl_v4(2)?;
    Ok(s.into())
}

/// Announces the screen and answers searches on the interface of `local`,
/// in the background.
pub fn serve_ssdp(local: Ipv4Addr, port: u16, uuid: String) -> anyhow::Result<()> {
    let socket = ssdp_socket(local)?;
    let location = format!("http://{local}:{port}/dial/device-desc.xml");
    let reply = UdpSocket::bind((local, 0))?;
    let nuuid = uuid.clone();
    let notify = move |nts: &str| {
        let uuid = &nuuid;
        for nt in [DEVICE_TYPE.to_string(), SERVICE_TYPE.to_string(), "upnp:rootdevice".to_string(), format!("uuid:{uuid}")] {
            let usn = if nt.starts_with("uuid:") { nt.clone() } else { format!("uuid:{uuid}::{nt}") };
            let msg = format!(
                "NOTIFY * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nCACHE-CONTROL: max-age=1800\r\nLOCATION: {location}\r\nNT: {nt}\r\nNTS: {nts}\r\nSERVER: {SERVER}\r\nUSN: {usn}\r\n\r\n"
            );
            let _ = reply.send_to(msg.as_bytes(), SocketAddrV4::new(SSDP_ADDR, 1900));
        }
    };
    let location = format!("http://{local}:{port}/dial/device-desc.xml");
    let reply_socket = UdpSocket::bind((local, 0))?;
    // not announced nor answering on a network not served (allowed_networks)
    let served = move || crate::server::network_served(IpAddr::V4(local));
    if served() {
        notify("ssdp:alive");
    }
    thread::spawn(move || {
        let mut buf = [0u8; 2048];
        let mut announced = Instant::now();
        socket.set_read_timeout(Some(Duration::from_secs(60))).ok();
        loop {
            if announced.elapsed() > Duration::from_secs(600) {
                if served() {
                    notify("ssdp:alive");
                }
                announced = Instant::now();
            }
            let Ok((n, from)) = socket.recv_from(&mut buf) else { continue };
            if !served() || !crate::server::allowed(from.ip()) {
                continue;
            }
            let msg = String::from_utf8_lossy(&buf[..n]);
            // a device announcing itself: perhaps a new one to offer
            if msg.starts_with("NOTIFY") && msg.contains("MediaRenderer") && msg.contains("ssdp:alive") {
                crate::receiver::look_again();
            }
            let Some(st) = search_target(&msg) else { continue };
            // the YouTube app looking for screens (its cast button): the
            // devices looked for too
            if st.starts_with("urn:dial") || st == "ssdp:all" {
                crate::receiver::look_again();
            }
            let sts: Vec<String> = if st == "ssdp:all" {
                vec![DEVICE_TYPE.into(), SERVICE_TYPE.into()]
            } else if answers(&st, &uuid) {
                vec![st.clone()]
            } else {
                continue;
            };
            for st in sts {
                let usn = if st.starts_with("uuid:") { st.clone() } else { format!("uuid:{uuid}::{st}") };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nEXT:\r\nLOCATION: {location}\r\nSERVER: {SERVER}\r\nST: {st}\r\nUSN: {usn}\r\nCONFIGID.UPNP.ORG: 7337\r\nBOOTID.UPNP.ORG: 7337\r\n\r\n"
                );
                let _ = reply_socket.send_to(resp.as_bytes(), from);
            }
            if st.starts_with("urn:dial") {
                crate::debug!("ssdp: {from} searched {st}");
            }
        }
    });
    Ok(())
}

/// This computer's address on the network of `peer` (the one it reaches it
/// from).
pub fn local_address(peer: IpAddr) -> anyhow::Result<IpAddr> {
    let s = UdpSocket::bind(("0.0.0.0", 0))?;
    s.connect((peer, 1900))?;
    Ok(s.local_addr()?.ip())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches() {
        let m = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: urn:dial-multiscreen-org:service:dial:1\r\n\r\n";
        let st = search_target(m).unwrap();
        assert!(answers(&st, "u"));
        assert!(!answers("urn:schemas-upnp-org:device:MediaRenderer:1", "u"));
        assert!(answers("uuid:u", "u"));
        assert_eq!(search_target("NOTIFY * HTTP/1.1\r\nST: x\r\n\r\n"), None);
    }

    #[test]
    fn launch_body() {
        assert_eq!(pairing_code("pairingCode=abc-123&theme=cl&v=xyz").as_deref(), Some("abc-123"));
        assert_eq!(pairing_code("pairingCode=a%2Bb&theme=cl").as_deref(), Some("a+b"));
        assert_eq!(pairing_code("theme=cl"), None);
    }

    #[test]
    fn descriptions() {
        let d = device_description("http://10.0.0.2:8100/dial", "abc", "TV & co");
        assert!(d.contains("<URLBase>http://10.0.0.2:8100/dial</URLBase>"));
        assert!(d.contains("<friendlyName>TV &amp; co</friendlyName>"));
        assert!(d.contains("<deviceType>urn:dial-multiscreen-org:device:dial:1</deviceType>"));
        assert!(app_description().contains("<state>running</state>"));
    }
}
