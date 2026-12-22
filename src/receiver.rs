//! The YouTube cast receiver: a DIAL screen phones cast to, whose Lounge
//! commands play on a renderer through the stream server, and whose
//! renderer's state goes back to the phones.

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use std::collections::HashMap;

use anyhow::Context;
use serde_json::{json, Value};

use crate::cache;
use crate::dial::{self, Dial};
use crate::lounge::{self, Identity, Message, Session};
use crate::renderer::Renderer;
use crate::server::StreamServer;
use crate::stream::Item;
use crate::time::format_hms;
use crate::ytdlp;

/// The receiver's settings.
pub struct Options {
    pub name: String,
    /// The settings (see config).
    pub config: crate::config::Config,
    /// A video to play at the start, and from when (seconds).
    pub play: Option<(String, f64)>,
    /// state.json (see config::state_path).
    pub state: PathBuf,
}

/// The item of a video for the config: its streams (see ytdlp::choose) and
/// subtitles.
pub fn item_for(url: &str, c: &crate::config::Config) -> anyhow::Result<Item> {
    let info = ytdlp::info(url)?;
    // at most the quality chosen to download, even below the device's
    // (less to download): a smaller video is sent as it is
    let choice = ytdlp::choose(&info, c.source_height, &c.preferred_audio_languages, c.prefer_original_audio)?;
    let subtitle = crate::subtitles::pick(&choice.subtitles, &c.preferred_subtitle_languages, c.automatic_subtitles);
    crate::info!(
        "{}: video {} ({} {}p{}), audio {}{}, subtitles {}, {:.0} s",
        choice.title,
        choice.video.format_id,
        choice.video.vcodec,
        choice.video.height,
        choice.video.fps,
        choice.audio.as_ref().map(|a| a.format_id.as_str()).unwrap_or("in the video"),
        choice.extra_audio.iter().map(|a| format!(" + {} ({})", a.format_id, a.language)).collect::<String>(),
        subtitle.as_ref().map(|s| s.code.as_str()).unwrap_or("none"),
        choice.duration
    );
    let mut item = Item::new(choice, c.max_height);
    let hevc = c.video_codec == "hevc";
    let gpu = match c.video_encoder.as_str() {
        "" | "cpu" => None,
        id => match crate::gpu::find(&crate::tools::ffmpeg(&c.ffmpeg), id) {
            Some(card) => Some(card),
            None => {
                crate::info!("graphics card {id} doesn't convert (not found, or failing): the processor converts");
                None
            }
        },
    };
    item.set_codecs(crate::stream::Codecs {
        hevc,
        aac: c.audio_codec == "aac",
        gpu,
        max_rate: u64::from(c.max_rate_mbps) * 1_000_000,
        preset: c.encoder_preset.trim().to_string(),
        timestamp_scale: crate::tools::ffmpeg_has_option(&crate::tools::ffmpeg(&c.ffmpeg), "matroska", "timestamp_scale"),
    });
    crate::info!(
        "converted to {} ({}) and {}",
        if hevc { "HEVC" } else { "H.264" },
        item.codecs.gpu.as_ref().map(|g| g.name.as_str()).unwrap_or(if hevc { "libx265" } else { "libx264" }),
        if item.codecs.aac { "AAC" } else { "AC-3" }
    );
    if c.container == "matroska" {
        // the subtitles in it: per wanted language the best track
        let tracks: Vec<_> = c
            .preferred_subtitle_languages
            .iter()
            .filter_map(|l| crate::subtitles::pick(&item.choice.subtitles, std::slice::from_ref(l), c.automatic_subtitles))
            .collect();
        crate::info!("matroska with subtitles: {}", tracks.iter().map(|t| t.code.as_str()).collect::<Vec<_>>().join(", "));
        item.matroska = Some(Arc::new(crate::stream::Matroska::new(tracks)));
    }
    {
        let mut s = item.subtitles.lock().unwrap();
        s.burn = c.burn_in_subtitles;
        s.text_size = c.burn_in_text_size;
    }
    // in Matroska the subtitles are in the stream, not a file or burnt in
    item.set_subtitles(if item.matroska.is_some() { None } else { subtitle });
    Ok(item)
}

/// The URL of the subtitles of the server's item for the renderer reaching
/// it as in `stream_url`, when they go as a file.
pub fn caption_url(stream_url: &str, server: &StreamServer) -> Option<String> {
    let item = server.item()?;
    if !item.subtitle_file() {
        return None;
    }
    let host = stream_url.split("://").nth(1)?.split('/').next()?;
    Some(crate::server::subtitle_url(host, server.count()))
}

/// The name shown to cast to by default: the device's, "(Cast Relay)" after
/// it (the device itself may be there too, by its own name).
pub fn default_name(renderer: &str) -> String {
    match renderer.trim() {
        "" => "Cast Relay".to_string(),
        base => format!("{base} (Cast Relay)"),
    }
}

/// YouTube's player states, as the phones expect them.
mod status {
    pub const PLAYING: i32 = 1;
    pub const PAUSED: i32 = 2;
    pub const LOADING: i32 = 3;
    pub const STOPPED: i32 = 4;
}

/// What Cast Relay keeps across runs, so that phones stay paired (state.json
/// beside the config).
fn load_or_create_identity(agent: &ureq::Agent, path: &std::path::Path) -> anyhow::Result<(Identity, String)> {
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
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(
        path,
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
    /// The phone's queue: its video IDs and list.
    queue: Vec<String>,
    list_id: String,
    /// The phone's choice of subtitles (languageCode, vssId; None: off),
    /// when it made one: over the config's for the videos after.
    subtitle_choice: Option<Option<(String, String)>>,
    /// The renderer's volume as last told to the phones.
    volume: Option<(u32, bool)>,
    /// Whether to play YouTube's suggestion after the queue (the phone's
    /// setting), and the suggestion for the current video.
    autoplay: bool,
    up_next: Option<String>,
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

/// Whether a setPlaylist only tells the list (a phone connecting): its
/// eventType PLAYLIST_SET and no time.
fn is_list_only(event_details: &str, current_time: &str) -> bool {
    let event = serde_json::from_str::<Value>(event_details).ok();
    let kind = event.as_ref().and_then(|e| e.get("eventType")).and_then(Value::as_str).unwrap_or("");
    kind == "PLAYLIST_SET" && current_time.trim().is_empty()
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
            crate::error!("lounge: {e:#}");
        } else {
            crate::debug!("lounge: sent {names:?}");
        }
    }

    fn playing(&self) -> Option<Playing> {
        self.state.lock().unwrap().playing.clone()
    }

    fn handle(&self, m: Message) {
        match m.name.as_str() {
            "noop" | "c" | "S" => {}
            // what is asked for (through YouTube) and who connects: the log's
            "setPlaylist" | "updatePlaylist" | "play" | "pause" | "seekTo" | "stopVideo" | "next" | "previous" | "setVolume"
            | "setSubtitlesTrack" | "setAudioTrack" | "setAutoplayMode" | "remoteConnected" | "remoteDisconnected" => {
                let payload = if m.payload.is_null() { String::new() } else { m.payload.to_string() };
                if m.name == "setPlaylist" {
                    // what it asks for (its tracking tokens left out): a phone
                    // reconnecting sends one too
                    let f = |k: &str| m.field(k);
                    crate::info!(
                        "youtube: setPlaylist videoId={} currentIndex={} currentTime={} listId={} eventDetails={}",
                        f("videoId"),
                        f("currentIndex"),
                        f("currentTime"),
                        f("listId"),
                        f("eventDetails")
                    );
                    crate::debug!("youtube: setPlaylist {payload}");
                } else {
                    let short: String = payload.chars().take(200).collect();
                    crate::info!("youtube: {} {short}{}", m.name, if short.len() < payload.len() { "…" } else { "" })
                }
            }
            _ => crate::debug!("lounge: got {} {}", m.name, if m.payload.is_null() { String::new() } else { m.payload.to_string() }),
        }
        match m.name.as_str() {
            "loungeStatus" | "remoteConnected" => {
                let p = self.playing();
                self.send(vec![
                    ("onHasPreviousNextChanged", self.nav()),
                    ("nowPlaying", now_playing_fields(&p)),
                    ("onVolumeChanged", self.volume_fields()),
                    ("onAutoplayModeChanged", self.autoplay_fields()),
                ]);
            }
            "getNowPlaying" => self.send(vec![("nowPlaying", now_playing_fields(&self.playing()))]),
            "getVolume" => self.send(vec![("onVolumeChanged", self.volume_fields())]),
            "getSubtitlesTrack" => self.send(vec![("onSubtitlesTrackChanged", self.subtitle_fields())]),
            "setSubtitlesTrack" => self.set_subtitles(&m.field("languageCode"), &m.field("vssId")),
            "setPlaylist" => {
                let video_id = m.field("videoId");
                if video_id.is_empty() {
                    return;
                }
                self.set_queue(&m);
                // a phone (re)connecting, its cast menu opened say, sends its
                // own last list (eventType PLAYLIST_SET, no time): only the
                // queue, nothing played (it restarted a video gone on from,
                // or played here what was cast elsewhere); a video chosen
                // comes as VIDEO_SELECTED with a time
                if is_list_only(&m.field("eventDetails"), &m.field("currentTime")) {
                    self.send(vec![("nowPlaying", now_playing_fields(&self.playing())), ("onHasPreviousNextChanged", self.nav())]);
                    return;
                }
                let at: f64 = m.field("currentTime").parse().unwrap_or(0.0);
                let index = self.index_of(&video_id, &m.field("currentIndex"));
                self.play_or_stop(&video_id, index, at);
            }
            "updatePlaylist" => {
                self.set_queue(&m);
                let current = self.playing().map(|p| p.video_id);
                let queue = self.state.lock().unwrap().queue.clone();
                match current {
                    // the video playing was removed from the queue
                    Some(v) if !queue.is_empty() && !queue.contains(&v) => {
                        self.act(|r, a| r.stop(a));
                        self.finish();
                        self.send(vec![("nowPlaying", json!({}))]);
                    }
                    _ => {
                        if let Some(p) = self.state.lock().unwrap().playing.as_mut() {
                            p.index = queue.iter().position(|v| *v == p.video_id).map(|i| i.to_string()).unwrap_or_default();
                        }
                        self.send(vec![("nowPlaying", now_playing_fields(&self.playing())), ("onHasPreviousNextChanged", self.nav())]);
                        self.find_up_next(); // the queue may have grown past it
                    }
                }
            }
            "setAutoplayMode" => {
                let on = m.field("autoplayMode") == "ENABLED";
                self.state.lock().unwrap().autoplay = on;
                self.send(vec![("onAutoplayModeChanged", self.autoplay_fields())]);
                if on {
                    self.find_up_next();
                } else {
                    self.send(vec![("autoplayUpNext", json!({}))]);
                }
            }
            "next" => {
                self.skip(1);
            }
            "previous" => {
                self.skip(-1);
            }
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
                let volume: Option<u32> = m.field("volume").parse().ok();
                let muted = m.field("muted");
                // the device's volume left alone: the apps' kept as they set
                // it, so their slider stays where it was put
                if !self.opts.config.volume_control {
                    let mut state = self.state.lock().unwrap();
                    let (v, m) = state.volume.unwrap_or((100, false));
                    state.volume = Some((volume.map(|v| v.min(100)).unwrap_or(v), if muted.is_empty() { m } else { muted == "true" }));
                    drop(state);
                    self.send(vec![("onVolumeChanged", self.volume_fields())]);
                    return;
                }
                if let Some(v) = volume {
                    self.act(|r, a| r.set_volume(a, v.min(100)));
                }
                if !muted.is_empty() {
                    self.act(|r, a| r.set_mute(a, muted == "true"));
                }
                self.state.lock().unwrap().volume = None; // read it again
                self.send(vec![("onVolumeChanged", self.volume_fields())]);
            }
            _ => {}
        }
    }

    /// The renderer's volume, for the phones (full when it can't say).
    fn volume_fields(&self) -> Value {
        let known = self.state.lock().unwrap().volume;
        let asked = || if self.opts.config.volume_control { self.renderer.volume(&self.agent).ok() } else { None };
        let (v, m) = known.or_else(asked).unwrap_or((100, false));
        self.state.lock().unwrap().volume = Some((v, m));
        json!({"volume": v, "muted": m})
    }

    fn autoplay_fields(&self) -> Value {
        let on = self.state.lock().unwrap().autoplay;
        json!({"autoplayMode": if on { "ENABLED" } else { "DISABLED" }})
    }

    /// Asks YouTube what plays after the current video, when it is the
    /// last in the queue and autoplay is on, and tells the phones.
    fn find_up_next(&self) {
        let (video, list, last, on) = {
            let st = self.state.lock().unwrap();
            let Some(p) = st.playing.as_ref() else { return };
            let last = p.index.parse::<usize>().map(|i| i + 1 >= st.queue.len()).unwrap_or(true);
            (p.video_id.clone(), st.list_id.clone(), last, st.autoplay)
        };
        if !last || !on {
            self.state.lock().unwrap().up_next = None;
            return;
        }
        match crate::upnext::after(&video, &list) {
            Ok(next) => {
                crate::info!("autoplay after {video}: {}", next.as_deref().unwrap_or("none"));
                self.state.lock().unwrap().up_next = next.clone();
                let fields = next.map(|id| json!({"videoId": id})).unwrap_or(json!({}));
                self.send(vec![("autoplayUpNext", fields)]);
            }
            Err(e) => crate::error!("autoplay: {e:#}"),
        }
    }

    /// Plays YouTube's suggestion after the queue, adding it to the queue.
    fn play_up_next(&self) -> bool {
        let (id, index) = {
            let mut st = self.state.lock().unwrap();
            if !st.autoplay {
                return false;
            }
            let Some(id) = st.up_next.take() else { return false };
            st.queue.push(id.clone());
            (id, st.queue.len() - 1)
        };
        self.play_or_stop(&id, Some(index), 0.0);
        true
    }

    /// The subtitles shown, for the phones.
    fn subtitle_fields(&self) -> Value {
        let video = self.playing().map(|p| p.video_id).unwrap_or_default();
        let track = self.state.lock().unwrap().item.as_ref().and_then(|i| i.subtitles.lock().unwrap().track.clone());
        match track {
            Some(t) => json!({
                "videoId": video, "languageCode": t.code, "languageName": t.name,
                "vssId": format!("{}.{}", if t.auto { "a" } else { "" }, t.code),
            }),
            None => json!({"videoId": video}),
        }
    }

    /// Shows the subtitles a phone chose (none for an empty code): the
    /// renderer gets them from where it plays (a burn-in from there; a file
    /// with the video started again, as renderers read it at the start).
    fn set_subtitles(&self, code: &str, vss_id: &str) {
        let choice = (!code.is_empty()).then(|| (code.to_string(), vss_id.to_string()));
        let (item, position) = {
            let mut st = self.state.lock().unwrap();
            st.subtitle_choice = Some(choice.clone());
            (st.item.clone(), st.playing.as_ref().map(|p| p.position))
        };
        let Some(item) = item else { return };
        let track = choice.and_then(|(code, vss)| crate::subtitles::chosen(&item.choice.subtitles, &code, &vss));
        if item.subtitles.lock().unwrap().track == track {
            self.send(vec![("onSubtitlesTrackChanged", self.subtitle_fields())]);
            return;
        }
        crate::info!("subtitles: {}", track.as_ref().map(|t| t.code.as_str()).unwrap_or("off"));
        let burn = item.subtitles.lock().unwrap().burn;
        let was_file = item.subtitle_file();
        item.set_subtitles(track);
        let position = position.unwrap_or(0.0);
        if burn {
            // a new read from where it plays, with them burnt in
            self.act(|r, a| r.seek(a, Duration::from_secs_f64(position)));
        } else if was_file || item.subtitle_file() {
            // the renderer reads the subtitles' URL when a video starts
            self.restart_at(position);
        }
        self.send(vec![("onSubtitlesTrackChanged", self.subtitle_fields())]);
    }

    /// Starts the current item again on the renderer from `position`.
    fn restart_at(&self, position: f64) {
        let Some(item) = self.state.lock().unwrap().item.clone() else { return };
        self.server.set(item.clone());
        let Ok(stream_url) = self.server.url_for(self.renderer_ip) else { return };
        let caption = caption_url(&stream_url, &self.server);
        let (mime, features) = item.mime();
        let meta = crate::didl::video_item(
            &item.shown_title(),
            &stream_url,
            mime,
            features,
            Some(item.choice.duration),
            Some(item.size),
            caption.as_deref(),
        );
        {
            let mut st = self.state.lock().unwrap();
            if let Some(p) = st.playing.as_mut() {
                p.stream_url = stream_url.clone();
                p.started = false;
                p.seek_to = Some(position);
            }
        }
        self.act(|r, a| r.set_uri(a, &stream_url, &meta));
        self.act(|r, a| r.play(a));
    }

    /// Takes the phone's queue from a setPlaylist or updatePlaylist.
    fn set_queue(&self, m: &Message) {
        let ids: Vec<String> = m.field("videoIds").split(',').filter(|s| !s.is_empty()).map(String::from).collect();
        let mut st = self.state.lock().unwrap();
        if !ids.is_empty() {
            st.queue = ids;
        }
        st.list_id = m.field("listId");
    }

    /// The index of a video in the queue: the phone's currentIndex when it
    /// is that video, else where it is.
    fn index_of(&self, video_id: &str, current_index: &str) -> Option<usize> {
        let st = self.state.lock().unwrap();
        current_index
            .parse::<usize>()
            .ok()
            .filter(|&i| st.queue.get(i).map(String::as_str) == Some(video_id))
            .or_else(|| st.queue.iter().position(|v| v == video_id))
    }

    /// Whether there is a video before and after the current one.
    fn nav(&self) -> Value {
        let st = self.state.lock().unwrap();
        let i = st.playing.as_ref().and_then(|p| p.index.parse::<usize>().ok());
        json!({
            "hasPrevious": i.is_some_and(|i| i > 0),
            "hasNext": i.is_some_and(|i| i + 1 < st.queue.len()),
        })
    }

    /// Plays the video `delta` places from the current one in the queue.
    /// Returns whether there was one.
    fn skip(&self, delta: i64) -> bool {
        let (id, index) = {
            let st = self.state.lock().unwrap();
            let Some(i) = st.playing.as_ref().and_then(|p| p.index.parse::<i64>().ok()) else { return false };
            let j = i + delta;
            if j < 0 || j as usize >= st.queue.len() {
                return false;
            }
            (st.queue[j as usize].clone(), j as usize)
        };
        self.play_or_stop(&id, Some(index), 0.0);
        true
    }

    fn play_or_stop(&self, video_id: &str, index: Option<usize>, at: f64) {
        let list = self.state.lock().unwrap().list_id.clone();
        let index = index.map(|i| i.to_string()).unwrap_or_default();
        if let Err(e) = self.play(video_id, &list, &index, at) {
            crate::error!("playing {video_id}: {e:#}");
            self.set_status(status::STOPPED);
        }
        self.send(vec![("onHasPreviousNextChanged", self.nav())]);
    }

    fn act(&self, f: impl Fn(&Renderer, &ureq::Agent) -> anyhow::Result<()>) {
        if let Err(e) = f(&self.renderer, &self.agent) {
            crate::error!("device: {e:#}");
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
        let mut item = item_for(&url, &self.opts.config)?;
        let ffmpeg_path = self.opts.config.ffmpeg.clone();
        // the phone's choice of subtitles, when it made one
        if let Some(choice) = self.state.lock().unwrap().subtitle_choice.clone() {
            let track = choice.and_then(|(code, vss)| crate::subtitles::chosen(&item.choice.subtitles, &code, &vss));
            item.set_subtitles(track);
        }
        let duration = item.choice.duration;
        let title = item.shown_title();
        let size = item.size;
        let dir = cache::root().join(format!("{}-{video_id}", std::process::id()));
        item.prepare(&dir, &ffmpeg_path);
        self.server.set(item.clone());
        let stream_url = self.server.url_for(self.renderer_ip)?;
        {
            let mut st = self.state.lock().unwrap();
            st.dir = Some(dir);
            st.item = Some(item.clone());
            if let Some(p) = st.playing.as_mut() {
                p.duration = duration;
                p.stream_url = stream_url.clone();
            }
        }
        let caption = caption_url(&stream_url, &self.server);
        crate::info!("subtitles for the device: {}", caption.as_deref().unwrap_or("none"));
        let meta = crate::didl::video_item(&title, &stream_url, item.mime().0, item.mime().1, Some(duration), Some(size), caption.as_deref());
        self.renderer.set_uri(&self.agent, &stream_url, &meta).context("SetAVTransportURI")?;
        self.send(vec![("onSubtitlesTrackChanged", self.subtitle_fields())]);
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
            crate::info!("the device plays something else now");
            self.set_status(status::STOPPED);
            self.finish();
            return;
        }
        let mut seek = None;
        let mut ended = false;
        let mut find_next = false;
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
                        find_next = true;
                        // the streams on the disk once it plays, for quick seeks
                        if let (Some(item), Some(dir)) = (&st_item, &st_dir) {
                            item.download(dir);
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
            crate::info!("{} {} / {}", t.state, format_hms(Duration::from_secs_f64(now.position)), format_hms(Duration::from_secs_f64(now.duration)));
            let mut msgs = vec![("onStateChange", state_change_fields(&now))];
            if now.status != before.status {
                msgs.push(("nowPlaying", now_playing_fields(&Some(now.clone()))));
            }
            self.send(msgs);
        }
        if let Some(to) = seek {
            self.act(|r, a| r.seek(a, Duration::from_secs_f64(to)));
        }
        if find_next {
            self.find_up_next();
        }
        if ended {
            // at its end (not stopped on the renderer before it): the next
            // in the queue
            let at_end = before.duration > 0.0 && before.position >= before.duration - 10.0;
            if !(at_end && (self.skip(1) || self.play_up_next())) {
                self.finish();
                self.send(vec![("nowPlaying", json!({}))]);
            }
        }
        // the volume, changed on the renderer's remote control
        if self.opts.config.volume_control && before.status == status::PLAYING && (now.position as u64) % 5 == 0 {
            if let Ok(v) = self.renderer.volume(&self.agent) {
                let changed = self.state.lock().unwrap().volume.is_some_and(|old| old != v);
                self.state.lock().unwrap().volume = Some(v);
                if changed {
                    self.send(vec![("onVolumeChanged", json!({"volume": v.0, "muted": v.1}))]);
                }
            }
        }
    }
}

/// Runs the receiver for the renderer until the process ends.
/// yt-dlp kept up to date (YouTube changes): now, then daily.
fn keep_ytdlp_updated() {
    std::thread::spawn(|| loop {
        if let Err(e) = crate::tools::update_ytdlp() {
            crate::debug!("{e:#}");
        }
        std::thread::sleep(Duration::from_secs(24 * 3600));
    });
}

/// Receives casts for one device until the program ends.
pub fn run(renderer: Renderer, opts: Options) -> anyhow::Result<()> {
    keep_ytdlp_updated();
    cache::clean(&cache::root());
    let _running = start(renderer, opts)?;
    loop {
        thread::park();
    }
}

/// A receiver started: renamed while it runs.
pub struct Running {
    pub uuid: String,
    dial: Arc<Dial>,
    session: Arc<Mutex<Session>>,
    messages: Sender<Message>,
}

impl Running {
    pub fn name(&self) -> String {
        self.dial.name.lock().unwrap().clone()
    }

    /// Its name in the apps changed: the DIAL description's at once, the
    /// Lounge screen's by a new session.
    pub fn rename(&self, name: &str) {
        if self.name() == name {
            return;
        }
        crate::info!("{} is now {name}", self.name());
        *self.dial.name.lock().unwrap() = name.to_string();
        let mut s = self.session.lock().unwrap();
        s.name = name.to_string();
        match s.begin() {
            Ok(ms) => {
                for m in ms {
                    let _ = self.messages.send(m);
                }
            }
            Err(e) => crate::error!("lounge: {e:#}"),
        }
    }
}

/// Starts receiving casts for a device, in the background.
pub fn start(renderer: Renderer, opts: Options) -> anyhow::Result<Running> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(10)).build();
    let renderer_ip = renderer.ip().context("the renderer's address")?;
    let local = match dial::local_address(renderer_ip)? {
        IpAddr::V4(v4) => v4,
        IpAddr::V6(_) => anyhow::bail!("the renderer is reached over IPv6; only IPv4 is supported"),
    };
    let lounge_agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).build();
    let (identity, uuid) = load_or_create_identity(&lounge_agent, &opts.state)?;
    let (launch_tx, launch_rx): (Sender<String>, Receiver<String>) = mpsc::channel();
    let dial = Arc::new(Dial { uuid: uuid.clone(), name: Mutex::new(opts.name.clone()), launches: launch_tx });
    let server = StreamServer::start(opts.config.port, opts.config.ffmpeg.clone(), Some(dial.clone()))?;
    dial::serve_ssdp(local, server.port, uuid.clone())?;
    let mut session = Session::new(identity, &opts.name, "Cast Relay");
    let first = session.begin().context("starting the Lounge session")?;
    crate::info!("{} is on the network at http://{local}:{}/dial/device-desc.xml, for {renderer}", opts.name, server.port);
    let session = Arc::new(Mutex::new(session));
    let ctx = Arc::new(Ctx {
        renderer,
        agent,
        server,
        session: session.clone(),
        state: Mutex::new(State {
            playing: None,
            queue: Vec::new(),
            list_id: String::new(),
            volume: None,
            autoplay: true,
            up_next: None,
            subtitle_choice: None,
            item: None,
            dir: None,
        }),
        opts,
        renderer_ip,
    });

    // phones' pairing codes from DIAL launches
    let s = session.clone();
    thread::spawn(move || {
        for code in launch_rx {
            let r = s.lock().unwrap().register_pairing_code(&code);
            match r {
                Ok(()) => crate::info!("lounge: casting connects (pairing code registered)"),
                Err(e) => crate::error!("lounge: {e:#}"),
            }
        }
    });

    // the channel: messages to a queue, handled in order
    let (msg_tx, msg_rx) = mpsc::channel::<Message>();
    let messages = msg_tx.clone();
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
                    crate::error!("lounge: the channel: {e:#}");
                }
            }
            Err(e) => {
                crate::error!("lounge: {e:#}; a new session");
                thread::sleep(Duration::from_secs(2));
                let begun = s.lock().unwrap().begin();
                match begun {
                    Ok(ms) => {
                        for m in ms {
                            let _ = msg_tx.send(m);
                        }
                    }
                    Err(e) => {
                        crate::error!("lounge: {e:#}");
                        thread::sleep(Duration::from_secs(10));
                    }
                }
            }
        }
    });

    if let Some((video, at)) = ctx.opts.play.clone() {
        let id = ytdlp::video_id(&video);
        if let Err(e) = ctx.play(&id, "", "", at) {
            crate::error!("playing {video}: {e:#}");
        }
    }

    // the renderer's state
    let c = ctx.clone();
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(1));
        c.poll();
    });

    thread::spawn(move || {
        for m in msg_rx {
            ctx.handle(m);
        }
    });
    Ok(Running { uuid, dial, session, messages })
}

/// Wakes the device search (a new device announced, the YouTube app
/// looking for screens).
pub fn look_again() {
    let (wanted, wake) = look();
    *wanted.lock().unwrap() = true;
    wake.notify_all();
}

fn look() -> &'static (Mutex<bool>, std::sync::Condvar) {
    static LOOK: std::sync::OnceLock<(Mutex<bool>, std::sync::Condvar)> = std::sync::OnceLock::new();
    LOOK.get_or_init(Default::default)
}

/// Waits for `wait`, or less when the search is woken.
fn wait_to_look(wait: Duration) {
    let (wanted, wake) = look();
    let mut w = wanted.lock().unwrap();
    if !*w {
        w = wake.wait_timeout(w, wait).unwrap().0;
    }
    *w = false;
}

/// This computer's or phone's name (the Android app gives the phone's).
pub fn host_name() -> String {
    for k in ["CAST_RELAY_HOST_NAME", "COMPUTERNAME", "HOSTNAME"] {
        if let Ok(v) = std::env::var(k) {
            if !v.trim().is_empty() {
                return v.trim().to_string();
            }
        }
    }
    std::fs::read_to_string("/etc/hostname").ok().map(|h| h.trim().to_string()).filter(|h| !h.is_empty()).unwrap_or_else(|| "Cast Relay".into())
}

/// The name of a device's receiver: "<device> (Cast Relay)", with this
/// computer's name when another Cast Relay offers the device too.
pub fn name_for(device: &str, shared: bool, host: &str) -> String {
    match (device.trim(), shared) {
        ("", _) => "Cast Relay".into(),
        (d, false) => format!("{d} (Cast Relay)"),
        (d, true) => format!("{d} (Cast Relay, {host})"),
    }
}

/// The device a receiver's name is for (its name without " (Cast
/// Relay…)").
fn device_of(name: &str) -> Option<&str> {
    name.rfind(" (Cast Relay").map(|i| &name[..i])
}

/// Other Cast Relays' names on the network (DIAL screens made by Cast
/// Relay, not these).
fn other_cast_relays(agent: &ureq::Agent, ours: &[String]) -> Vec<String> {
    let Ok(locations) = crate::renderer::search_for(dial::SERVICE_TYPE, None, Duration::from_secs(2)) else { return Vec::new() };
    let tag = |xml: &str, t: &str| -> String {
        let open = format!("<{t}>");
        xml.split_once(&open).and_then(|(_, r)| r.split_once(&format!("</{t}>"))).map(|(v, _)| v.trim().to_string()).unwrap_or_default()
    };
    let mut names = Vec::new();
    for l in locations {
        let Ok(xml) = agent.get(&l).call().and_then(|r| Ok(r.into_string()?)) else { continue };
        let udn = tag(&xml, "UDN");
        if tag(&xml, "manufacturer") != "Cast Relay" || ours.iter().any(|u| udn.trim_start_matches("uuid:") == u) {
            continue;
        }
        names.push(quick_xml::escape::unescape(&tag(&xml, "friendlyName")).map(|n| n.into_owned()).unwrap_or_default());
    }
    names
}

/// A device's own state (its screen for YouTube, its DIAL id): beside the
/// settings, one file a device; the first device takes the state.json of
/// one-device versions (its pairing kept).
fn state_for(dir: &std::path::Path, udn: &str, first_choice: &str) -> PathBuf {
    let id: String = udn.trim_start_matches("uuid:").chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    let path = dir.join(format!("state-{id}.json"));
    let old = dir.join("state.json");
    let mine = first_choice.is_empty() || first_choice.eq_ignore_ascii_case(udn) || first_choice.trim_start_matches("uuid:").eq_ignore_ascii_case(udn.trim_start_matches("uuid:"));
    if !path.exists() && old.exists() && mine {
        let _ = std::fs::rename(&old, &path);
    }
    path
}

/// Whether the settings offer the device (devices: none set, all of them).
fn offered(config: &crate::config::Config, r: &Renderer) -> bool {
    match &config.devices {
        None => true,
        Some(list) => list.iter().any(|d| {
            let d = d.trim();
            d.eq_ignore_ascii_case(&r.udn) || d.eq_ignore_ascii_case(r.udn.trim_start_matches("uuid:")) || r.ip().is_some_and(|ip| ip.to_string() == d)
        }),
    }
}

/// Receives casts for every device offered (see offered), each its own
/// screen in the apps, as they come: looked for at once, when one
/// announces itself, when the YouTube app looks for screens, and every two
/// minutes. Named "<device> (Cast Relay)", with this computer's name while
/// another Cast Relay offers the same device (and some time after: no
/// back and forth over a short loss of the network).
pub fn run_all(config: crate::config::Config, state_dir: PathBuf) -> anyhow::Result<()> {
    keep_ytdlp_updated();
    cache::clean(&cache::root());
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(5)).build();
    let host = if config.label.trim().is_empty() { host_name() } else { config.label.trim().to_string() };
    let mut running: HashMap<String, (Running, String)> = HashMap::new();
    let mut shared_seen: HashMap<String, Instant> = HashMap::new();
    let mut port = config.port;
    let first_choice = config.device.clone();
    loop {
        match crate::renderer::search(None, Duration::from_secs(3)) {
            Ok(locations) => {
                for l in locations {
                    let Ok(r) = Renderer::fetch(&agent, &l) else { continue };
                    if running.contains_key(&r.udn) || !offered(&config, &r) {
                        continue;
                    }
                    let mut c = config.clone();
                    let device = r.friendly_name.clone();
                    let udn = r.udn.clone();
                    let mut started = None;
                    // a port of its own: the next free one
                    for p in port..port.saturating_add(50) {
                        c.port = p;
                        let opts = Options { name: name_for(&device, false, &host), config: c.clone(), play: None, state: state_for(&state_dir, &udn, &first_choice) };
                        match start(r.clone(), opts) {
                            Ok(run) => {
                                port = p + 1;
                                started = Some(run);
                                break;
                            }
                            Err(e) if format!("{e:#}").contains("ddress") => continue,
                            Err(e) => {
                                crate::error!("{device}: {e:#}");
                                break;
                            }
                        }
                    }
                    if let Some(run) = started {
                        running.insert(udn, (run, device));
                    }
                }
            }
            Err(e) => crate::error!("looking for devices: {e:#}"),
        }
        if running.is_empty() {
            crate::info!("no device found yet; looking again");
        }
        // other Cast Relays offering the same devices: both named apart
        let ours: Vec<String> = running.values().map(|(r, _)| r.uuid.clone()).collect();
        for other in other_cast_relays(&agent, &ours) {
            if let Some(d) = device_of(&other) {
                shared_seen.insert(d.to_string(), Instant::now());
            }
        }
        for (run, device) in running.values() {
            let shared = shared_seen.get(device).is_some_and(|t| t.elapsed() < Duration::from_secs(600));
            run.rename(&name_for(device, shared, &host));
        }
        wait_to_look(Duration::from_secs(if running.is_empty() { 30 } else { 120 }));
        // looked again at most every 15 s, however often woken
        thread::sleep(Duration::from_secs(15));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn list_only() {
        let set = r#"{"eventType":"PLAYLIST_SET","userAvatarUri":"x"}"#;
        assert!(super::is_list_only(set, ""));
        assert!(!super::is_list_only(set, "12.5"));
        assert!(!super::is_list_only(r#"{"videoId":"a","eventType":"VIDEO_SELECTED"}"#, "0"));
        assert!(!super::is_list_only("", ""));
    }

    use super::*;

    #[test]
    fn names_told_apart() {
        assert_eq!(name_for("[TV]Samsung LED55", false, "DESKTOP"), "[TV]Samsung LED55 (Cast Relay)");
        assert_eq!(name_for("[TV]Samsung LED55", true, "Pixel 8a"), "[TV]Samsung LED55 (Cast Relay, Pixel 8a)");
        assert_eq!(device_of("[TV]Samsung LED55 (Cast Relay, DESKTOP)"), Some("[TV]Samsung LED55"));
        assert_eq!(device_of("[TV]Samsung LED55 (Cast Relay)"), Some("[TV]Samsung LED55"));
        assert_eq!(device_of("Living room"), None);
    }

    #[test]
    fn names() {
        assert_eq!(default_name("[TV]Samsung LED55"), "[TV]Samsung LED55 (Cast Relay)");
        assert_eq!(default_name(" "), "Cast Relay");
    }
}
