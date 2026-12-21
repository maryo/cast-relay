//! The YouTube cast receiver: a DIAL screen phones cast to, whose Lounge
//! commands play on a renderer through the stream server, and whose
//! renderer's state goes back to the phones.

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Context;
use serde_json::{json, Value};

use crate::cache;
use crate::dial::{self, Dial};
use crate::lounge::{self, Identity, Message, Session};
use crate::renderer::Renderer;
use crate::server::StreamServer;
use crate::stream::{self, Item};
use crate::time::format_hms;
use crate::ytdlp;

/// The receiver's settings.
pub struct Options {
    pub name: String,
    pub port: u16,
    pub ffmpeg: String,
    pub max_height: u32,
    /// A video to play at the start, and from when (seconds).
    pub play: Option<(String, f64)>,
}

/// The name phones show by default: the renderer's, with the highest
/// quality played after it.
pub fn default_name(renderer: &str, max_height: u32) -> String {
    let quality = match max_height {
        h if h >= 2160 => "4K".to_string(),
        h if h >= 1440 => "QHD".to_string(),
        h if h >= 1080 => "Full HD".to_string(),
        h if h >= 720 => "HD".to_string(),
        h => format!("{h}p"),
    };
    let base = if renderer.trim().is_empty() { "castrelay" } else { renderer.trim() };
    format!("{base} ({quality})")
}

/// YouTube's player states, as the phones expect them.
mod status {
    pub const IDLE: i32 = -1;
    pub const PLAYING: i32 = 1;
    pub const PAUSED: i32 = 2;
    pub const LOADING: i32 = 3;
    pub const STOPPED: i32 = 4;
}

/// What castrelay keeps across runs (so that phones stay paired):
/// %APPDATA%\castrelay\state.json (~/.config/castrelay on Linux).
fn state_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("castrelay").join("state.json")
}

fn load_or_create_identity(agent: &ureq::Agent) -> anyhow::Result<(Identity, String)> {
    let path = state_path();
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            if !s("screenId").is_empty() && !s("screenIdSecret").is_empty() && !s("deviceId").is_empty() && !s("dialUuid").is_empty() {
                let id = Identity { screen_id: s("screenId"), screen_secret: s("screenIdSecret"), device_id: s("deviceId") };
                return Ok((id, s("dialUuid")));
            }
        }
    }
    let (screen_id, screen_secret) = lounge::generate_screen_id(agent)?;
    let identity = Identity { screen_id, screen_secret, device_id: lounge::random_uuid() };
    let uuid = lounge::random_uuid();
    std::fs::create_dir_all(path.parent().unwrap())?;
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&json!({
            "screenId": identity.screen_id, "screenIdSecret": identity.screen_secret,
            "deviceId": identity.device_id, "dialUuid": uuid
        }))?,
    )?;
    Ok((identity, uuid))
}

/// What plays, as the phones see it.
#[derive(Debug, Clone)]
struct Playing {
    video_id: String,
    list_id: String,
    index: String,
    status: i32,
    position: f64,
    duration: f64,
    cpn: String,
    /// Where to seek once the renderer plays (the phone's currentTime).
    seek_to: Option<f64>,
    /// Whether the renderer has played it (STOPPED before is loading).
    started: bool,
    stream_url: String,
}

struct State {
    playing: Option<Playing>,
    /// The current video's item, to download once it plays.
    item: Option<Item>,
    /// The folder of the current video's downloads.
    dir: Option<PathBuf>,
}

struct Ctx {
    renderer: Renderer,
    agent: ureq::Agent,
    server: StreamServer,
    session: Arc<Mutex<Session>>,
    state: Mutex<State>,
    opts: Options,
    renderer_ip: IpAddr,
}

fn now_playing_fields(p: &Option<Playing>) -> Value {
    match p {
        Some(p) => json!({
            "videoId": p.video_id, "currentTime": p.position, "duration": p.duration, "cpn": p.cpn,
            "loadedTime": if p.status == status::PLAYING || p.status == status::PAUSED { p.duration } else { 0.0 },
            "state": p.status, "seekableStartTime": 0, "seekableEndTime": p.duration,
            "listId": p.list_id, "currentIndex": p.index,
        }),
        None => json!({}),
    }
}

fn state_change_fields(p: &Playing) -> Value {
    json!({
        "state": p.status, "currentTime": p.position, "duration": p.duration, "cpn": p.cpn,
        "loadedTime": if p.status == status::PLAYING || p.status == status::PAUSED { p.duration } else { 0.0 },
        "seekableStartTime": 0, "seekableEndTime": p.duration,
    })
}

impl Ctx {
    fn send(&self, messages: Vec<(&str, Value)>) {
        let m: Vec<(&str, Vec<(String, String)>)> = messages.iter().map(|(n, v)| (*n, lounge::fields(v))).collect();
        let names: Vec<&str> = messages.iter().map(|m| m.0).collect();
        if let Err(e) = self.session.lock().unwrap().send(&m) {
            eprintln!("lounge: {e:#}");
        } else {
            eprintln!("lounge: sent {names:?}");
        }
    }

    fn playing(&self) -> Option<Playing> {
        self.state.lock().unwrap().playing.clone()
    }

    fn handle(&self, m: Message) {
        match m.name.as_str() {
            "noop" | "c" | "S" => {}
            _ => eprintln!("lounge: got {} {}", m.name, if m.payload.is_null() { String::new() } else { m.payload.to_string() }),
        }
        match m.name.as_str() {
            "loungeStatus" | "remoteConnected" => {
                let p = self.playing();
                self.send(vec![
                    ("onHasPreviousNextChanged", json!({"hasPrevious": false, "hasNext": false})),
                    ("nowPlaying", now_playing_fields(&p)),
                    ("onVolumeChanged", json!({"volume": 100, "muted": false})),
                ]);
            }
            "getNowPlaying" => self.send(vec![("nowPlaying", now_playing_fields(&self.playing()))]),
            "getVolume" => self.send(vec![("onVolumeChanged", json!({"volume": 100, "muted": false}))]),
            "setPlaylist" => {
                let video_id = m.field("videoId");
                if video_id.is_empty() {
                    return;
                }
                let at: f64 = m.field("currentTime").parse().unwrap_or(0.0);
                if let Err(e) = self.play(&video_id, &m.field("listId"), &m.field("currentIndex"), at) {
                    eprintln!("playing {video_id}: {e:#}");
                    self.set_status(status::STOPPED);
                }
            }
            "updatePlaylist" => self.send(vec![("nowPlaying", now_playing_fields(&self.playing()))]),
            "pause" => self.act(|r, a| r.pause(a)),
            "play" => self.act(|r, a| r.play(a)),
            "seekTo" => {
                let to: f64 = m.field("newTime").parse().unwrap_or(0.0);
                self.act(|r, a| r.seek(a, Duration::from_secs_f64(to.max(0.0))));
            }
            "stopVideo" => {
                self.act(|r, a| r.stop(a));
                self.finish();
            }
            "setVolume" => {
                // the TV's volume stays the TV's; tell the phone it is full
                self.send(vec![("onVolumeChanged", json!({"volume": 100, "muted": false}))]);
            }
            _ => {}
        }
    }

    fn act(&self, f: impl Fn(&Renderer, &ureq::Agent) -> anyhow::Result<()>) {
        if let Err(e) = f(&self.renderer, &self.agent) {
            eprintln!("renderer: {e:#}");
        }
    }

    fn set_status(&self, s: i32) {
        let p = {
            let mut st = self.state.lock().unwrap();
            let Some(p) = st.playing.as_mut() else { return };
            p.status = s;
            p.clone()
        };
        self.send(vec![("onStateChange", state_change_fields(&p))]);
    }

    /// Plays a video on the renderer from `at` seconds.
    fn play(&self, video_id: &str, list_id: &str, index: &str, at: f64) -> anyhow::Result<()> {
        self.finish();
        let playing = Playing {
            video_id: video_id.to_string(),
            list_id: list_id.to_string(),
            index: index.to_string(),
            status: status::LOADING,
            position: at,
            duration: 0.0,
            cpn: lounge::random_hex(16),
            seek_to: (at > 1.0).then_some(at),
            started: false,
            stream_url: String::new(),
        };
        self.state.lock().unwrap().playing = Some(playing.clone());
        self.send(vec![("nowPlaying", now_playing_fields(&Some(playing))), ("onStateChange", json!({"state": status::LOADING}))]);
        let url = ytdlp::video_url(video_id);
        let choice = ytdlp::choose(&ytdlp::info(&url)?, self.opts.max_height)?;
        eprintln!(
            "{}: video {} ({} {}p{}), {:.0} s",
            choice.title, choice.video.format_id, choice.video.vcodec, choice.video.height, choice.video.fps, choice.duration
        );
        let duration = choice.duration;
        let title = choice.title.clone();
        let item = Item::new(choice);
        let size = item.size;
        let dir = cache::root().join(format!("{}-{video_id}", std::process::id()));
        self.server.set(item.clone());
        let stream_url = self.server.url_for(self.renderer_ip)?;
        {
            let mut st = self.state.lock().unwrap();
            st.dir = Some(dir);
            st.item = Some(item);
            if let Some(p) = st.playing.as_mut() {
                p.duration = duration;
                p.stream_url = stream_url.clone();
            }
        }
        let meta = crate::didl::video_item(&title, &stream_url, stream::MIME, stream::CONTENT_FEATURES, Some(duration), Some(size));
        self.renderer.set_uri(&self.agent, &stream_url, &meta).context("SetAVTransportURI")?;
        // a renderer still leaving the last video refuses Play for a moment
        // (UPnP 701, transition not available)
        let mut tries = 0;
        while let Err(e) = self.renderer.play(&self.agent) {
            tries += 1;
            if tries >= 5 {
                return Err(e.context("Play"));
            }
            thread::sleep(Duration::from_millis(500));
        }
        Ok(())
    }

    /// Forgets the current video and removes its downloads.
    fn finish(&self) {
        let dir = {
            let mut st = self.state.lock().unwrap();
            st.playing = None;
            st.item = None;
            st.dir.take()
        };
        self.server.clear();
        if let Some(d) = dir {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    /// Reads the renderer's state and tells the phones of changes.
    fn poll(&self) {
        let Some(before) = self.playing() else { return };
        if before.stream_url.is_empty() {
            return; // not on the renderer yet
        }
        let (Ok(t), Ok(pos)) = (self.renderer.transport_info(&self.agent), self.renderer.position_info(&self.agent)) else {
            return;
        };
        if !pos.uri.is_empty() && pos.uri != before.stream_url {
            eprintln!("the renderer plays something else now");
            self.set_status(status::STOPPED);
            self.finish();
            return;
        }
        let mut seek = None;
        let mut ended = false;
        let now = {
            let mut st = self.state.lock().unwrap();
            let st_item = st.item.clone();
            let st_dir = st.dir.clone();
            let Some(p) = st.playing.as_mut() else { return };
            match t.state.as_str() {
                "PLAYING" => {
                    p.status = status::PLAYING;
                    if !p.started {
                        p.started = true;
                        seek = p.seek_to.take();
                        // the streams on the disk once it plays, for quick seeks
                        if let (Some(item), Some(dir)) = (&st_item, &st_dir) {
                            item.download(dir, &self.opts.ffmpeg);
                        }
                    }
                }
                "PAUSED_PLAYBACK" => p.status = status::PAUSED,
                "TRANSITIONING" => p.status = status::LOADING,
                "STOPPED" | "NO_MEDIA_PRESENT" if p.started => {
                    p.status = status::STOPPED;
                    ended = true;
                }
                _ => {}
            }
            if p.status == status::PLAYING || p.status == status::PAUSED {
                if let Some(x) = pos.position {
                    p.position = x.as_secs_f64();
                }
                if let Some(d) = pos.duration.filter(|d| !d.is_zero()) {
                    p.duration = d.as_secs_f64();
                }
            }
            p.clone()
        };
        if now.status != before.status || (now.position - before.position).abs() >= 4.5 || ended {
            eprintln!("{} {} / {}", t.state, format_hms(Duration::from_secs_f64(now.position)), format_hms(Duration::from_secs_f64(now.duration)));
            let mut msgs = vec![("onStateChange", state_change_fields(&now))];
            if now.status != before.status {
                msgs.push(("nowPlaying", now_playing_fields(&Some(now.clone()))));
            }
            self.send(msgs);
        }
        if let Some(to) = seek {
            self.act(|r, a| r.seek(a, Duration::from_secs_f64(to)));
        }
        if ended {
            self.finish();
            self.send(vec![("nowPlaying", json!({}))]);
        }
    }
}

/// Runs the receiver for the renderer until the process ends.
pub fn run(renderer: Renderer, opts: Options) -> anyhow::Result<()> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(10)).build();
    let renderer_ip = renderer.ip().context("the renderer's address")?;
    let local = match dial::local_address(renderer_ip)? {
        IpAddr::V4(v4) => v4,
        IpAddr::V6(_) => anyhow::bail!("the renderer is reached over IPv6; only IPv4 is supported"),
    };
    let lounge_agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).build();
    let (identity, uuid) = load_or_create_identity(&lounge_agent)?;
    let (launch_tx, launch_rx): (Sender<String>, Receiver<String>) = mpsc::channel();
    let dial = Arc::new(Dial { uuid: uuid.clone(), name: opts.name.clone(), launches: launch_tx });
    cache::clean(&cache::root());
    let server = StreamServer::start(opts.port, opts.ffmpeg.clone(), Some(dial))?;
    dial::serve_ssdp(local, server.port, uuid)?;
    let mut session = Session::new(identity, &opts.name, "castrelay");
    let first = session.begin().context("starting the Lounge session")?;
    eprintln!("{} is on the network at http://{local}:{}/dial/device-desc.xml, for {renderer}", opts.name, server.port);
    let session = Arc::new(Mutex::new(session));
    let ctx = Arc::new(Ctx {
        renderer,
        agent,
        server,
        session: session.clone(),
        state: Mutex::new(State { playing: None, item: None, dir: None }),
        opts,
        renderer_ip,
    });

    // phones' pairing codes from DIAL launches
    let s = session.clone();
    thread::spawn(move || {
        for code in launch_rx {
            let r = s.lock().unwrap().register_pairing_code(&code);
            match r {
                Ok(()) => eprintln!("lounge: a phone connects (pairing code registered)"),
                Err(e) => eprintln!("lounge: {e:#}"),
            }
        }
    });

    // the channel: messages to a queue, handled in order
    let (msg_tx, msg_rx) = mpsc::channel::<Message>();
    for m in first {
        let _ = msg_tx.send(m);
    }
    let s = session.clone();
    thread::spawn(move || loop {
        let reader = s.lock().unwrap().channel();
        match reader {
            Ok(r) => {
                let tx = msg_tx.clone();
                let s2 = s.clone();
                if let Err(e) = lounge::read_channel(r, |m| {
                    s2.lock().unwrap().note(std::slice::from_ref(&m));
                    let _ = tx.send(m);
                }) {
                    eprintln!("lounge: the channel: {e:#}");
                }
            }
            Err(e) => {
                eprintln!("lounge: {e:#}; a new session");
                thread::sleep(Duration::from_secs(2));
                let begun = s.lock().unwrap().begin();
                match begun {
                    Ok(ms) => {
                        for m in ms {
                            let _ = msg_tx.send(m);
                        }
                    }
                    Err(e) => {
                        eprintln!("lounge: {e:#}");
                        thread::sleep(Duration::from_secs(10));
                    }
                }
            }
        }
    });

    if let Some((video, at)) = ctx.opts.play.clone() {
        let id = ytdlp::video_id(&video);
        if let Err(e) = ctx.play(&id, "", "", at) {
            eprintln!("playing {video}: {e:#}");
        }
    }

    // the renderer's state
    let c = ctx.clone();
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(1));
        c.poll();
    });

    let mut last = Instant::now();
    for m in msg_rx {
        ctx.handle(m);
        last = Instant::now();
    }
    let _ = last;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(default_name("[TV]Samsung LED55", 1080), "[TV]Samsung LED55 (Full HD)");
        assert_eq!(default_name("Living room", 720), "Living room (HD)");
        assert_eq!(default_name("", 480), "castrelay (480p)");
    }
}
