//! The HTTP server renderers fetch the stream from.

use std::io::{self, Read};
use std::net::{IpAddr, UdpSocket};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use anyhow::Context;
use tiny_http::{Header, Method, Response, Server};

use std::sync::atomic::{AtomicU16, Ordering};

use crate::dial::Dial;
use crate::stream::{self, Item};

/// The server: the item it serves at /stream/<n>.ts (n counts the items,
/// so that a renderer sees a new URL for each), and the DIAL screen at
/// /dial when there is one.
pub struct StreamServer {
    pub port: u16,
    item: Arc<Mutex<Option<Item>>>,
    count: Mutex<u64>,
}

/// The server's port (one server a process), for ffmpeg's playlists.
static PORT: AtomicU16 = AtomicU16::new(0);

/// The base URL of a stream's HLS segments on this server ("v": the video,
/// "a": the audio of the current item).
pub fn hls_base(kind: &str) -> String {
    format!("http://127.0.0.1:{}/hls/{kind}", PORT.load(Ordering::Relaxed))
}

fn header(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("valid header")
}

impl StreamServer {
    /// Listens on `port` (0: any) of every interface.
    pub fn start(port: u16, ffmpeg: String, dial: Option<Arc<Dial>>) -> anyhow::Result<StreamServer> {
        let server = Server::http(("0.0.0.0", port)).map_err(|e| anyhow::anyhow!("listening on port {port}: {e}"))?;
        let port = server.server_addr().to_ip().context("an IP address")?.port();
        PORT.store(port, Ordering::Relaxed);
        let item: Arc<Mutex<Option<Item>>> = Arc::default();
        let it = item.clone();
        thread::spawn(move || {
            for req in server.incoming_requests() {
                // only the clients allowed (local networks by default)
                if !req.remote_addr().is_some_and(|a| allowed(a.ip())) {
                    crate::info!("refused {} (not allowed: allowed_ips, allowed_networks)", req.remote_addr().map(|a| a.to_string()).unwrap_or_default());
                    let _ = req.respond(Response::empty(403));
                    continue;
                }
                if req.url().starts_with("/dial") {
                    if let Some(d) = dial.clone() {
                        thread::spawn(move || d.handle(req));
                        continue;
                    }
                }
                let item = it.lock().unwrap().clone();
                if req.url().starts_with("/hls/") {
                    thread::spawn(move || serve_segment(req, item));
                    continue;
                }
                if req.url().starts_with("/subtitle/") {
                    thread::spawn(move || serve_subtitles(req, item));
                    continue;
                }
                let ffmpeg = ffmpeg.clone();
                thread::spawn(move || serve(req, item, &ffmpeg));
            }
        });
        Ok(StreamServer { port, item, count: Mutex::new(0) })
    }

    pub fn set(&self, item: Item) {
        *self.item.lock().unwrap() = Some(item);
        *self.count.lock().unwrap() += 1;
    }

    /// The current item's number (in its stream's URL).
    pub fn count(&self) -> u64 {
        *self.count.lock().unwrap()
    }

    /// The current item, if any.
    pub fn item(&self) -> Option<Item> {
        self.item.lock().unwrap().clone()
    }

    pub fn clear(&self) {
        *self.item.lock().unwrap() = None;
    }

    /// The URL of the stream for a renderer at `renderer`: by the address
    /// this computer reaches it from.
    pub fn url_for(&self, renderer: IpAddr) -> anyhow::Result<String> {
        let s = UdpSocket::bind(("0.0.0.0", 0))?;
        s.connect((renderer, 1900))?;
        Ok(format!("http://{}:{}/stream/{}.ts", s.local_addr()?.ip(), self.port, self.count.lock().unwrap()))
    }
}

/// The URL of the current item's subtitles for a renderer reaching this
/// server at `host` (its Host header): short, as Samsung TVs ignore long
/// subtitle URLs (dms found ~140 characters the limit).
pub fn subtitle_url(host: &str, count: u64) -> String {
    format!("http://{host}/subtitle/{count}.srt")
}

/// The current item's subtitles as SubRip.
fn serve_subtitles(req: tiny_http::Request, item: Option<Item>) {
    let remote = req.remote_addr().map(|a| a.to_string()).unwrap_or_default();
    let text = item.filter(|i| i.subtitle_file()).and_then(|i| i.subtitle_cues());
    match text {
        Some(cues) => {
            let body = crate::subtitles::srt(&cues, std::time::Duration::ZERO);
            crate::info!("{remote} fetched the subtitles ({} bytes)", body.len());
            // with a length, not chunks: renderers may not take chunks
            let r = Response::from_string(body)
                .with_header(header("Content-Type", "text/srt; charset=utf-8"))
                .with_chunked_threshold(usize::MAX);
            let _ = req.respond(r);
        }
        None => {
            crate::info!("{remote} asked for subtitles there are none of");
            let _ = req.respond(Response::empty(404));
        }
    }
}

/// An HLS segment for ffmpeg: /hls/v/<n>.ts or /hls/a/<n>.ts of the
/// current item.
fn serve_segment(req: tiny_http::Request, item: Option<Item>) {
    let path = req.url().trim_start_matches("/hls/").to_string();
    let (kind, rest) = path.split_once('/').unwrap_or(("", ""));
    let n: Option<usize> = rest.strip_suffix(".ts").and_then(|n| n.parse().ok());
    let cache = item.and_then(|i| match kind {
        "v" => i.local_video.hls(),
        "a" => i.local_audio.hls(),
        k => k.strip_prefix('a').and_then(|n| n.parse::<usize>().ok()).and_then(|n| i.local_extra.get(n - 1)).and_then(|l| l.hls()),
    });
    let (Some(cache), true) = (cache, n.is_some() || rest == "init.mp4") else {
        let _ = req.respond(Response::empty(404));
        return;
    };
    let file = if rest == "init.mp4" { cache.init() } else { cache.segment(n.unwrap_or(usize::MAX), true) };
    match file.and_then(|p| Ok(std::fs::File::open(p)?)) {
        Ok(f) => {
            let len = f.metadata().map(|m| m.len() as usize).ok();
            let r = Response::new(200.into(), vec![header("Content-Type", "video/mp2t")], f, len, None)
                .with_chunked_threshold(usize::MAX);
            let _ = req.respond(r);
        }
        Err(e) => {
            crate::error!("hls {kind} {rest}: {e:#}");
            let _ = req.respond(Response::empty(502));
        }
    }
}

/// A reader counting what it gave; recording it, where it is in the
/// stream, when a file is given (see Item::record_file).
struct Counted {
    inner: Box<dyn Read + Send>,
    sent: Arc<Mutex<u64>>,
    record: Option<(std::fs::File, u64)>,
}

impl Read for Counted {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(b)?;
        *self.sent.lock().unwrap() += n as u64;
        if let Some((file, at)) = self.record.as_mut() {
            use std::io::{Seek, SeekFrom, Write};
            if file.seek(SeekFrom::Start(*at)).and_then(|_| file.write_all(&b[..n])).is_err() {
                self.record = None; // the disk full, say: no more recording
            } else {
                *at += n as u64;
            }
        }
        Ok(n)
    }
}

/// The item number in a stream's URL (/stream/<n>.ts).
fn item_count(req: &tiny_http::Request) -> u64 {
    req.url().trim_start_matches("/stream/").split('.').next().and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// The clients allowed (config: allowed_ips), as networks: an address
/// and the length of its prefix. Not set: those of local networks.
static ALLOWED: std::sync::OnceLock<Vec<(std::net::IpAddr, u8)>> = std::sync::OnceLock::new();

/// Sets the clients allowed: IP addresses and CIDR ranges ("192.168.1.0/24",
/// "0.0.0.0/0, ::/0" for all); empty: those of local networks. Wrong ones
/// are said and left out.
pub fn set_allowed(list: &[String]) {
    let nets: Vec<(std::net::IpAddr, u8)> = list
        .iter()
        .flat_map(|s| s.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter_map(|s| {
            let (ip, len) = s.split_once('/').unwrap_or((s, ""));
            let ip: std::net::IpAddr = ip.trim().parse().ok().or_else(|| {
                crate::error!("allowed_ips: {s} is no IP address or range");
                None
            })?;
            let max = if ip.is_ipv4() { 32 } else { 128 };
            let len = if len.is_empty() { max } else { len.trim().parse().ok().filter(|l| *l <= max)? };
            Some((ip, len))
        })
        .collect();
    if !nets.is_empty() {
        let _ = ALLOWED.set(nets);
    }
}

/// The routers of the networks served on (config: allowed_networks); not
/// set: all networks.
static NETWORKS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

pub fn set_networks(routers: Option<Vec<String>>) {
    if let Some(r) = routers {
        let _ = NETWORKS.set(r);
    }
}

/// Whether Cast Relay serves on the network of the address (a client's,
/// or this computer's own on an interface): its interface's router
/// allowed, or none (a VPN's); this computer itself always.
pub fn network_served(ip: std::net::IpAddr) -> bool {
    let Some(routers) = NETWORKS.get() else { return true };
    let std::net::IpAddr::V4(v4) = ip else { return ip.is_loopback() };
    if v4.is_loopback() {
        return true;
    }
    match crate::netid::current().iter().find(|n| n.has(v4)) {
        Some(n) => match (&n.gateway, &n.router) {
            (None, _) => true,
            (Some(_), Some(r)) => routers.iter().any(|a| a == r),
            (Some(_), None) => false,
        },
        None => false,
    }
}

/// Whether the client may be served: in allowed_ips (else on a local
/// network), on a network served.
pub fn allowed(ip: std::net::IpAddr) -> bool {
    let ip = match ip {
        std::net::IpAddr::V6(v) => v.to_ipv4_mapped().map(std::net::IpAddr::V4).unwrap_or(ip),
        _ => ip,
    };
    let by_ip = match ALLOWED.get() {
        None => local(ip),
        Some(nets) => nets.iter().any(|(net, len)| in_net(ip, *net, *len)),
    };
    by_ip && network_served(ip)
}

fn in_net(ip: std::net::IpAddr, net: std::net::IpAddr, len: u8) -> bool {
    let (a, b, bits) = match (ip, net) {
        (std::net::IpAddr::V4(a), std::net::IpAddr::V4(b)) => (u128::from(u32::from(a)) << 96, u128::from(u32::from(b)) << 96, len),
        (std::net::IpAddr::V6(a), std::net::IpAddr::V6(b)) => (u128::from(a), u128::from(b), len),
        _ => return false,
    };
    bits == 0 || (a ^ b) >> (128 - u32::from(bits)) == 0
}

/// An address on a local network: private, shared (CGNAT), link-local or
/// loopback, IPv4 or IPv6 (as dms's default allowed networks).
pub fn local(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v) => {
            let o = v.octets();
            v.is_private() || v.is_link_local() || v.is_loopback() || (o[0] == 100 && (64..128).contains(&o[1]))
        }
        std::net::IpAddr::V6(v) => {
            if let Some(v4) = v.to_ipv4_mapped() {
                return local(v4.into());
            }
            let s = v.segments()[0];
            v.is_loopback() || (s & 0xfe00) == 0xfc00 || (s & 0xffc0) == 0xfe80
        }
    }
}

fn serve(req: tiny_http::Request, item: Option<Item>, ffmpeg: &str) {
    let remote = req.remote_addr().map(|a| a.to_string()).unwrap_or_default();
    let range = req.headers().iter().find(|h| h.field.equiv("Range")).map(|h| h.value.as_str().to_string());
    let Some(item) = item.filter(|_| req.url().starts_with("/stream")) else {
        let _ = req.respond(Response::empty(404));
        return;
    };
    let host = req.headers().iter().find(|h| h.field.equiv("Host")).map(|h| h.value.as_str().to_string()).unwrap_or_default();
    let wants_captions = req.headers().iter().any(|h| h.field.equiv("getCaptionInfo.sec"));
    let mut headers = vec![
        header("Content-Type", item.mime().0),
        header("Accept-Ranges", "bytes"),
        header("transferMode.dlna.org", "Streaming"),
        header("contentFeatures.dlna.org", item.mime().1),
    ];
    // a Samsung renderer asks for the subtitles' URL (as dms answers it)
    if wants_captions {
        crate::debug!("{} asks for subtitles: {}", req.remote_addr().map(|a| a.to_string()).unwrap_or_default(), if item.subtitle_file() { "given" } else { "none" });
    }
    if wants_captions && item.subtitle_file() {
        let n = item_count(&req);
        headers.push(header("CaptionInfo.sec", &subtitle_url(&host, n)));
    }
    let (start, end, status) = match &range {
        Some(r) => match stream::parse_range(r, item.size) {
            Some((s, e)) => {
                headers.push(header("Content-Range", &format!("bytes {s}-{e}/{}", item.size)));
                (s, e, 206)
            }
            None => {
                let _ = req.respond(
                    Response::empty(416).with_header(header("Content-Range", &format!("bytes */{}", item.size))),
                );
                return;
            }
        },
        None => (0, item.size - 1, 200),
    };
    let length = end - start + 1;
    if *req.method() == Method::Head {
        let _ = req.respond(
            Response::new(status.into(), headers, io::empty(), Some(length as usize), None).with_chunked_threshold(usize::MAX),
        );
        return;
    }
    if start >= item.end_start() {
        // the end, transcoded once for all the reads of it
        match item.end_bytes(ffmpeg) {
            Ok(b) => {
                let from = (start - item.end_start()) as usize;
                let slice = b.get(from..from + length as usize).map(|s| s.to_vec()).unwrap_or_default();
                crate::info!("{remote} {} (the end, kept)", range.as_deref().unwrap_or("all"));
                let n = slice.len();
                let r = Response::new(status.into(), headers, io::Cursor::new(slice), Some(n), None)
                    .with_chunked_threshold(usize::MAX);
                let _ = req.respond(r);
            }
            Err(e) => {
                crate::error!("the end: {e}");
                let _ = req.respond(Response::empty(500));
            }
        }
        return;
    }
    let at = match item.matroska.as_ref().and_then(|m| m.layout()) {
        Some(l) => std::time::Duration::from_secs(l.cluster_at(start) * crate::mkv::CLUSTER_SECONDS),
        None => stream::time_at(item.rate, start),
    };
    crate::info!("{remote} {} from {:.1} s ({} bytes)", range.as_deref().unwrap_or("all"), at.as_secs_f64(), length);
    let reader = match item.open(ffmpeg, start, length) {
        Ok(r) => r,
        Err(e) => {
            crate::error!("starting ffmpeg: {e}");
            let _ = req.respond(Response::empty(500));
            return;
        }
    };
    let sent: Arc<Mutex<u64>> = Arc::default();
    // detailed log: what the renderer gets recorded (a fault on it is then
    // told from one in the stream)
    let record = item.record_file().and_then(|p| std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(&p).ok().map(|f| (p, f)));
    if let Some((p, _)) = &record {
        crate::debug!("{remote} recording what is sent in {}", p.display());
    }
    let reader = Counted { inner: reader, sent: sent.clone(), record: record.map(|(_, f)| (f, start)) };
    let began = Instant::now();
    // a length, not chunks: renderers seek by it
    let response = Response::new(status.into(), headers, reader.take(length), Some(length as usize), None)
        .with_chunked_threshold(usize::MAX);
    let result = req.respond(response);
    let n = *sent.lock().unwrap();
    crate::debug!(
        "{remote} served {:.1} s of video in {:.1} s{}",
        n as f64 * 8.0 / item.rate as f64,
        began.elapsed().as_secs_f64(),
        result.err().map(|e| format!(" ({e})")).unwrap_or_default()
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn networks() {
        assert!(super::in_net("192.168.1.13".parse().unwrap(), "192.168.1.0".parse().unwrap(), 24));
        assert!(!super::in_net("192.168.2.13".parse().unwrap(), "192.168.1.0".parse().unwrap(), 24));
        assert!(super::in_net("8.8.8.8".parse().unwrap(), "0.0.0.0".parse().unwrap(), 0));
        assert!(super::in_net("fd00::5".parse().unwrap(), "fc00::".parse().unwrap(), 7));
        assert!(!super::in_net("::1".parse().unwrap(), "0.0.0.0".parse().unwrap(), 0));
    }

    #[test]
    fn local_addresses() {
        for a in ["192.168.1.13", "10.1.2.3", "172.20.0.1", "100.64.0.9", "169.254.1.1", "127.0.0.1", "::1", "fe80::1", "fd00::5", "::ffff:192.168.1.5"] {
            assert!(super::local(a.parse().unwrap()), "{a}");
        }
        for a in ["8.8.8.8", "100.128.0.1", "2a00:1450::1", "::ffff:1.1.1.1"] {
            assert!(!super::local(a.parse().unwrap()), "{a}");
        }
    }
}
