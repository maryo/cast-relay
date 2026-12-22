//! Serving a video to a renderer as MPEG-TS at a constant rate, so that a
//! byte offset is a time: renderers that seek in a stream by bytes (as
//! Samsung TVs do in one without an index) get the time they look for.
//! As dms serves its transcodes for such renderers (byteseek.go).

use std::io::{self, Read};

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::cache::Local;
use crate::ytdlp::{Choice, Stream};

pub const TS_PACKET: u64 = 188;

/// The DLNA profile and flags of the stream: H.264 and AC3 in MPEG-TS,
/// byte ranges, transcoded; streaming, background, connection stall, v1.5.
pub const CONTENT_FEATURES: &str =
    "DLNA.ORG_PN=AVC_TS_MP_HD_AC3_ISO;DLNA.ORG_OP=01;DLNA.ORG_CI=1;DLNA.ORG_FLAGS=01700000000000000000000000000000";
pub const MIME: &str = "video/mpeg";

/// The constant rate of a stream, bit/s: the video capped at the source's
/// bitrate times 3.5 (x264 at CRF 18 takes more than YouTube's encodes),
/// which gets three quarters; within 6 and 40 Mbit/s.
pub fn mux_rate(source_kbps: f64) -> u64 {
    let mbps = source_kbps * 3.5 * 4.0 / 3.0 / 1000.0;
    (mbps.clamp(6.0, 40.0) * 1e6) as u64
}

/// The rate of a Matroska stream, bit/s: less room than MPEG-TS's
/// (twice the source, not 3.5 times), as its slots are padded with Voids
/// and a renderer fills its buffer sooner with less padding; within 4 and
/// 40 Mbit/s. The video gets half of it (see ffmpeg_args), so that a
/// cluster's peaks fit its slot.
pub fn matroska_rate(source_kbps: f64) -> u64 {
    let mbps = source_kbps * 2.0 * 4.0 / 3.0 / 1000.0;
    (mbps.clamp(4.0, 40.0) * 1e6) as u64
}

/// The picture's size on a device of the height (a 16:9 screen, 1080:
/// 1920x1080): the source's fitted in it, its aspect kept, never enlarged;
/// even sides (H.264 4:2:0). A source of no known width is taken as 16:9.
pub fn fit(src_w: u32, src_h: u32, height: u32) -> (u32, u32) {
    let (box_w, box_h) = (f64::from(height) * 16.0 / 9.0, f64::from(height));
    let src_h = src_h.max(2);
    let src_w = if src_w > 0 { src_w } else { (f64::from(src_h) * 16.0 / 9.0).round() as u32 };
    let f = (box_w / f64::from(src_w)).min(box_h / f64::from(src_h)).min(1.0);
    let even = |x: f64| ((x / 2.0).round() as u32 * 2).max(2);
    if f >= 1.0 { (src_w, src_h) } else { (even(f64::from(src_w) * f), even(f64::from(src_h) * f)) }
}

/// The share of the source's pixels the picture keeps (its rate's).
fn pixel_share(c: &Choice, height: u32) -> f64 {
    let (w, h) = fit(c.video.width, c.video.height, height);
    let src_w = if c.video.width > 0 { c.video.width } else { w };
    (f64::from(w) * f64::from(h) / (f64::from(src_w) * f64::from(c.video.height.max(2)))).min(1.0)
}

/// The size of a stream: whole packets of the rate times the duration.
pub fn size(rate: u64, duration: f64) -> u64 {
    let n = (duration * rate as f64 / 8.0) as u64;
    n / TS_PACKET * TS_PACKET
}

/// The time at a byte offset of a stream at the rate.
pub fn time_at(rate: u64, offset: u64) -> Duration {
    Duration::from_secs_f64(offset as f64 * 8.0 / rate as f64)
}

/// "bytes=a-b" (b optional) for a stream of the size: the first and the
/// last byte.
pub fn parse_range(h: &str, size: u64) -> Option<(u64, u64)> {
    let spec = h.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let start: u64 = a.trim().parse().ok()?;
    if start >= size {
        return None;
    }
    let b = b.trim();
    let end = if b.is_empty() { size - 1 } else { b.parse::<u64>().ok()?.min(size - 1) };
    (end >= start).then_some((start, end))
}

/// A video served: what to play and at which rate.
#[derive(Debug, Clone)]
pub struct Item {
    pub choice: Choice,
    /// The height of the stream: a higher source is scaled down.
    pub height: u32,
    pub rate: u64,
    pub size: u64,
    /// The streams' local copies, once downloaded (see cache).
    pub local_video: Local,
    pub local_audio: Local,
    /// The extra audio tracks' local copies.
    pub local_extra: Vec<Local>,
    /// The stream's end, transcoded once (see end_bytes).
    end: Arc<Mutex<Option<Arc<Vec<u8>>>>>,
    /// The subtitles shown, and how (see Subtitles).
    pub subtitles: Arc<Mutex<Subtitles>>,
    /// Where its files go (see prepare).
    dir: Arc<Mutex<Option<std::path::PathBuf>>>,
    /// Served as Matroska with its subtitles in it (see mkv); else MPEG-TS.
    pub matroska: Option<Arc<Matroska>>,
    /// How it is converted.
    pub codecs: Codecs,
}

/// How a stream is converted: its codecs, the encoder, the rate at most.
#[derive(Debug, Clone, PartialEq)]
pub struct Codecs {
    /// HEVC, else H.264.
    pub hevc: bool,
    /// AAC, else AC-3.
    pub aac: bool,
    /// The graphics card converting (see gpu), else the processor
    /// (libx264, libx265).
    pub gpu: Option<crate::gpu::Card>,
    /// The stream's rate at most, bit/s; 0: no limit.
    pub max_rate: u64,
    /// The processor's encoder's preset; empty: the default.
    pub preset: String,
    /// FFmpeg's Matroska takes -timestamp_scale (newer ones do).
    pub timestamp_scale: bool,
}

impl Default for Codecs {
    fn default() -> Self {
        Codecs { hevc: false, aac: false, gpu: None, max_rate: 0, preset: String::new(), timestamp_scale: true }
    }
}

/// The share of H.264's rate a codec takes for the same picture: HEVC
/// about 0.6 (its encoders make half the bits at equal quality, with
/// room for its peaks).
fn codec_share(c: &Codecs) -> f64 {
    if c.hevc { 0.6 } else { 1.0 }
}

/// A Matroska item: the subtitle tracks in it, their files, its layout.
#[derive(Debug, Default)]
pub struct Matroska {
    pub tracks: Vec<crate::subtitles::Track>,
    files: Mutex<Vec<std::path::PathBuf>>,
    layout: Mutex<Option<crate::mkv::Layout>>,
}

impl Matroska {
    pub fn new(tracks: Vec<crate::subtitles::Track>) -> Matroska {
        Matroska { tracks, ..Default::default() }
    }

    pub fn layout(&self) -> Option<crate::mkv::Layout> {
        self.layout.lock().unwrap().clone()
    }
}

/// The subtitles of an item: the track shown (none: no subtitles), its
/// cues once fetched, and whether they are burnt into the picture (else
/// given to the renderer as a SubRip file).
#[derive(Debug, Default)]
pub struct Subtitles {
    pub track: Option<crate::subtitles::Track>,
    cues: Option<Arc<Vec<crate::subtitles::Cue>>>,
    pub burn: bool,
    /// The height of burnt in letters, in percent of the picture's.
    pub text_size: f64,
}

/// libass's letters by default (22 of a picture 288 high), as dms.
pub const DEFAULT_TEXT_SIZE: f64 = 22.0 / 288.0 * 100.0;

impl Item {
    /// Prepares the streams' local copies in `dir` (see cache): before the
    /// renderer reads the stream.
    ///
    /// A Matroska item gets its subtitles' files and its layout (from
    /// ffmpeg's header), and its size.
    pub fn prepare(&mut self, dir: &std::path::Path, ffmpeg: &str) {
        *self.dir.lock().unwrap() = Some(dir.to_path_buf());
        if let Some(m) = self.matroska.clone() {
            let _ = std::fs::create_dir_all(dir);
            let mut files = Vec::new();
            for (n, t) in m.tracks.iter().enumerate() {
                match crate::subtitles::fetch(t) {
                    Ok(cues) => {
                        let p = dir.join(format!("sub-{n}.srt"));
                        if std::fs::write(&p, crate::subtitles::srt(&cues, Duration::ZERO)).is_ok() {
                            files.push(p);
                        }
                    }
                    Err(e) => crate::error!("subtitles {}: {e:#}", t.code),
                }
            }
            *m.files.lock().unwrap() = files;
            self.rate = self.rate_for(true);
            match crate::mkv::probe(ffmpeg, &ffmpeg_args(self, Duration::ZERO)) {
                Ok((ebml, tracks)) => {
                    let layout = crate::mkv::Layout::new(&ebml, &tracks, self.choice.duration, self.rate / 8);
                    self.size = layout.size;
                    *m.layout.lock().unwrap() = Some(layout);
                }
                Err(e) => {
                    crate::error!("matroska: {e}; MPEG-TS instead");
                    self.matroska = None;
                }
            }
        }
        crate::cache::prepare(&self.choice.video, dir, &self.local_video);
        if let Some(a) = &self.choice.audio {
            crate::cache::prepare(a, dir, &self.local_audio);
        }
        for (a, l) in self.choice.extra_audio.iter().zip(&self.local_extra) {
            crate::cache::prepare(a, dir, l);
        }
    }

    /// Downloads the streams into `dir` in the background (see cache):
    /// once the renderer plays.
    pub fn download(&self, dir: &std::path::Path) {
        crate::cache::start(&self.choice.video, dir, &self.local_video);
        if let Some(a) = &self.choice.audio {
            crate::cache::start(a, dir, &self.local_audio);
        }
        for (a, l) in self.choice.extra_audio.iter().zip(&self.local_extra) {
            crate::cache::start(a, dir, l);
        }
    }

    /// Shows `track` (none: no subtitles).
    pub fn set_subtitles(&self, track: Option<crate::subtitles::Track>) {
        let mut s = self.subtitles.lock().unwrap();
        if s.track != track {
            s.track = track;
            s.cues = None;
        }
    }

    /// The cues of the subtitles shown, fetched once.
    pub fn subtitle_cues(&self) -> Option<Arc<Vec<crate::subtitles::Cue>>> {
        let track = {
            let s = self.subtitles.lock().unwrap();
            if let Some(c) = &s.cues {
                return Some(c.clone());
            }
            s.track.clone()?
        };
        match crate::subtitles::fetch(&track) {
            Ok(cues) => {
                let cues = Arc::new(cues);
                let mut s = self.subtitles.lock().unwrap();
                if s.track.as_ref() == Some(&track) {
                    s.cues = Some(cues.clone());
                }
                Some(cues)
            }
            Err(e) => {
                crate::error!("subtitles {}: {e:#}", track.code);
                None
            }
        }
    }

    /// Whether the subtitles shown go to the renderer as a file.
    pub fn subtitle_file(&self) -> bool {
        let s = self.subtitles.lock().unwrap();
        s.track.is_some() && !s.burn
    }

    /// The subtitles shown as a file to burn in from `start` (their times
    /// from it), when they are burnt in.
    fn burn_file(&self, start: Duration) -> Option<(std::path::PathBuf, f64)> {
        let (burn, size) = {
            let s = self.subtitles.lock().unwrap();
            (s.burn && s.track.is_some(), s.text_size)
        };
        if !burn {
            return None;
        }
        let cues = self.subtitle_cues()?;
        let dir = self.dir.lock().unwrap().clone()?;
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("burn-{}.srt", start.as_millis()));
        std::fs::write(&path, crate::subtitles::srt(&cues, start)).ok()?;
        Some((path, if size > 0.0 { size } else { DEFAULT_TEXT_SIZE }))
    }

    /// Where the stream's end starts: its last two seconds.
    pub fn end_start(&self) -> u64 {
        if let Some(l) = self.matroska.as_ref().and_then(|m| m.layout()) {
            return l.base + (l.clusters - 1) * l.slot; // its last cluster
        }
        let len = (self.rate * 2 / 8) / TS_PACKET * TS_PACKET;
        self.size.saturating_sub(len)
    }

    /// The stream's end, from end_start: transcoded once and kept, since
    /// renderers read it several times when they start a video (to find
    /// its duration), and each read would open the source again.
    pub fn end_bytes(&self, ffmpeg: &str) -> io::Result<Arc<Vec<u8>>> {
        let mut end = self.end.lock().unwrap(); // others wait for the first
        if let Some(b) = end.as_ref() {
            return Ok(b.clone());
        }
        let from = self.end_start();
        let mut r = self.open(ffmpeg, from, self.size - from)?;
        let mut v = Vec::with_capacity((self.size - from) as usize);
        r.read_to_end(&mut v)?;
        let b = Arc::new(v);
        *end = Some(b.clone());
        Ok(b)
    }

    pub fn new(choice: Choice, height: u32) -> Item {
        // the rate for the stream's height: a source scaled down takes
        // fewer bits
        let rate = mux_rate(choice.kbps() * pixel_share(&choice, height));
        let size = size(rate, choice.duration);
        // (set_codecs sets them again)
        let local_extra = choice.extra_audio.iter().map(|_| Local::default()).collect();
        Item {
            choice,
            height,
            rate,
            size,
            local_video: Local::default(),
            local_audio: Local::default(),
            local_extra,
            end: Arc::default(),
            subtitles: Arc::default(),
            dir: Arc::default(),
            matroska: None,
            codecs: Codecs::default(),
        }
    }

    /// The title the renderer shows: the quality sent first ("[720p] "; the
    /// source fitted to the device, never enlarged), as a TV cuts a long
    /// title short at its end.
    pub fn shown_title(&self) -> String {
        let (w, h) = fit(self.choice.video.width, self.choice.video.height, self.height);
        format!("[{}p] {}", w.min(h), self.choice.title)
    }

    /// Where what is sent to the renderer is recorded (sent.mkv or sent.ts
    /// in its folder, each byte where it is in the stream), when the log is
    /// detailed.
    pub fn record_file(&self) -> Option<std::path::PathBuf> {
        if !crate::log::debugging() {
            return None;
        }
        let ext = if self.matroska.is_some() { "mkv" } else { "ts" };
        self.dir.lock().unwrap().as_ref().map(|d| d.join(format!("sent.{ext}")))
    }

    /// Converted so: the rate (and the MPEG-TS size) for the codec, under
    /// the limit (6 Mbit/s at least, 4 in Matroska, as without one).
    pub fn set_codecs(&mut self, codecs: Codecs) {
        self.codecs = codecs;
        self.rate = self.rate_for(false);
        self.size = size(self.rate, self.choice.duration);
    }

    /// The stream's rate: MPEG-TS's or Matroska's for the source, the share
    /// of the codec, at most the limit.
    fn rate_for(&self, matroska: bool) -> u64 {
        let kbps = self.choice.kbps() * pixel_share(&self.choice, self.height) * codec_share(&self.codecs);
        let rate = if matroska { matroska_rate(kbps) } else { mux_rate(kbps) };
        let floor = if matroska { 4_000_000 } else { 6_000_000 };
        match self.codecs.max_rate {
            0 => rate,
            max => rate.min(max.max(floor)),
        }
    }

    /// The MIME type and DLNA features of the stream: MPEG-TS of H.264
    /// and AC-3 or AAC with their DLNA profile (some TVs want one), other
    /// codecs without (DLNA has none for HEVC).
    pub fn mime(&self) -> (&'static str, &'static str) {
        const PLAIN: &str = "DLNA.ORG_OP=01;DLNA.ORG_CI=1;DLNA.ORG_FLAGS=01700000000000000000000000000000";
        if self.matroska.is_some() {
            ("video/x-matroska", PLAIN)
        } else if self.codecs.hevc {
            (MIME, PLAIN)
        } else if self.codecs.aac {
            (MIME, "DLNA.ORG_PN=AVC_TS_MP_HD_AAC_MULT5_ISO;DLNA.ORG_OP=01;DLNA.ORG_CI=1;DLNA.ORG_FLAGS=01700000000000000000000000000000")
        } else {
            (MIME, CONTENT_FEATURES)
        }
    }

    /// The stream's bytes from `from`, `length` of them.
    pub fn open(&self, ffmpeg: &str, from: u64, length: u64) -> io::Result<Box<dyn Read + Send>> {
        if let Some(layout) = self.matroska.as_ref().and_then(|m| m.layout()) {
            let k = layout.cluster_at(from);
            let start = Duration::from_secs(k * crate::mkv::CLUSTER_SECONDS);
            let clusters = crate::mkv::ClusterStream::start(ffmpeg, &ffmpeg_args(self, start), layout.clone(), k)?;
            let r: Box<dyn Read + Send> = if from < layout.base {
                Box::new(io::Cursor::new(layout.head[from as usize..].to_vec()).chain(clusters))
            } else {
                let skip = from - (layout.base + k * layout.slot);
                let mut c = clusters;
                io::copy(&mut (&mut c).take(skip), &mut io::sink())?;
                Box::new(c)
            };
            return Ok(Box::new(r.take(length)));
        }
        Ok(Box::new(RangeReader::start(ffmpeg, self, from, length)?))
    }
}

fn input_args(args: &mut Vec<String>, s: &Stream, local: &Local, kind: &str, start: Duration) {
    let seek = |args: &mut Vec<String>| {
        if !start.is_zero() {
            args.extend(["-ss".into(), format!("{:.3}", start.as_secs_f64())]);
        }
    };
    if let Some(p) = local.path() {
        seek(args);
        args.extend(["-i".into(), p.to_string_lossy().into_owned()]);
        return;
    }
    if let Some(c) = local.hls() {
        c.hint(start.as_secs_f64());
        if let Ok(p) = c.playlist_file(&crate::server::hls_base(kind)) {
            // the segments through Cast Relay's server (see hls)
            // (a segment's content needn't match its name's .ts: YouTube's
            // audio is plain AAC for some clients, which FFmpeg 7.1 refuses)
            for a in ["-protocol_whitelist", "file,http,tcp", "-http_persistent", "0", "-extension_picky", "0"] {
                args.push(a.into());
            }
            seek(args);
            args.extend(["-i".into(), p.to_string_lossy().into_owned()]);
            return;
        }
    }
    if s.is_hls() {
        // a new connection a segment: one kept open while paused is closed
        // by the server, and reading on from it stalled the video
        args.extend(["-http_persistent".into(), "0".into()]);
    }
    // as yt-dlp fetches it
    if let Some(ua) = s.headers.get("User-Agent") {
        args.extend(["-user_agent".into(), ua.clone()]);
    }
    let other: String = s
        .headers
        .iter()
        .filter(|(k, _)| k.as_str() != "User-Agent")
        .map(|(k, v)| format!("{k}: {v}\r\n"))
        .collect();
    if !other.is_empty() {
        args.extend(["-headers".into(), other]);
    }
    if s.url.starts_with("http") {
        for a in ["-reconnect", "1", "-reconnect_streamed", "1", "-reconnect_delay_max", "5"] {
            args.push(a.into());
        }
    }
    if !start.is_zero() {
        args.extend(["-ss".into(), format!("{:.3}", start.as_secs_f64())]);
    }
    args.extend(["-i".into(), s.url.clone()]);
}

/// ffmpeg's arguments for the item from `start`: everything transcoded (a
/// copied stream would start at a keyframe before the time asked, and the
/// bytes would be off the times), at the item's constant rate.
pub fn ffmpeg_args(item: &Item, start: Duration) -> Vec<String> {
    let c = &item.choice;
    let mut args: Vec<String> = ["-nostdin", "-hide_banner", "-loglevel", "error"].iter().map(|s| s.to_string()).collect();
    if let Some(card) = &item.codecs.gpu {
        args.extend(card.device_args());
    }
    // a phone's own decoder too (a VP9 1440p60 source took 5 of its cores)
    let phone = item.codecs.gpu.as_ref().is_some_and(|g| g.vendor == crate::gpu::Vendor::Phone);
    if phone {
        let v = c.video.vcodec.as_str();
        let decoder = match () {
            _ if v.starts_with("avc") || v == "h264" => Some("h264_mediacodec"),
            _ if v.starts_with("vp09") || v == "vp9" => Some("vp9_mediacodec"),
            _ if v.starts_with("av01") => Some("av1_mediacodec"),
            _ if v.starts_with("hev") || v.starts_with("hvc") => Some("hevc_mediacodec"),
            _ => None,
        };
        if let Some(d) = decoder {
            args.extend(["-c:v".into(), d.into()]);
        }
    }
    input_args(&mut args, &c.video, &item.local_video, "v", start);
    if let Some(a) = &c.audio {
        input_args(&mut args, a, &item.local_audio, "a", start);
    }
    for (i, (a, l)) in c.extra_audio.iter().zip(&item.local_extra).enumerate() {
        input_args(&mut args, a, l, &format!("a{}", i + 1), start);
    }
    let audio_map = if c.audio.is_some() { "1:a:0" } else { "0:a:0?" };
    // the level for the picture: H.264 1080p 4.1 (more than 30 frames a
    // second 4.2), 1440p 5.0 (5.1), 4K 5.1 (5.2); HEVC 1080p 4.1 (60 frames
    // too), 1440p 5.0 (5.1), 4K 5.1
    let (out_w, out_h) = fit(c.video.width, c.video.height, item.height);
    let fast = c.video.fps > 30.0;
    let pixels = u64::from(out_w) * u64::from(out_h);
    let level = match (item.codecs.hevc, pixels) {
        (false, p) if p <= 1920 * 1088 => if fast { "4.2" } else { "4.1" },
        (false, p) if p <= 2560 * 1600 => if fast { "5.1" } else { "5.0" },
        (false, _) => if fast { "5.2" } else { "5.1" },
        (true, p) if p <= 1920 * 1088 => "4.1",
        (true, p) if p <= 2560 * 1600 => if fast { "5.1" } else { "5.0" },
        (true, _) => "5.1",
    };
    // the video under the rate, with room for audio and the container; in
    // Matroska with room for a cluster's peaks in its slot
    let video_rate = if item.matroska.is_some() { item.rate / 2 } else { item.rate * 3 / 4 }.to_string();
    let subtitle_files = item.matroska.as_ref().map(|m| m.files.lock().unwrap().clone()).unwrap_or_default();
    let first_sub_input = 1 + c.audio.iter().count() + c.extra_audio.len();
    for f in &subtitle_files {
        if !start.is_zero() {
            args.extend(["-ss".into(), format!("{:.3}", start.as_secs_f64())]);
        }
        args.extend(["-i".into(), f.to_string_lossy().into_owned()]);
    }
    let mut filters = Vec::new();
    if (out_w, out_h) != (c.video.width, c.video.height) && (out_h < c.video.height) {
        // a phone: bicubic, quicker (lanczos's sharper edges unseen on a TV)
        let how = if phone { "bicubic" } else { "lanczos" };
        filters.push(format!("scale={out_w}:{out_h}:flags={how}"));
    }
    if let Some((file, size)) = item.burn_file(start) {
        filters.push(subtitles_filter(&file, size));
    }
    if !filters.is_empty() {
        args.extend(["-vf".into(), filters.join(",")]);
    }
    args.extend(["-map".into(), "0:v:0".into(), "-map".into(), audio_map.into()]);
    args.extend(video_codec_args(&item.codecs, level, &video_rate));
    // at 48 kHz: YouTube's is 44.1, which AC3 allows, but TVs' decoders
    // are made for 48 (DVD, Blu-ray, broadcast)
    let audio: &[&str] = if item.codecs.aac { &["-c:a", "aac", "-b:a", "192k"] } else { &["-c:a", "ac3", "-b:a", "256k"] };
    args.extend(audio.iter().map(|s| s.to_string()));
    args.extend(["-ar".into(), "48000".into()]);
    // the extra audio tracks after the original, each with its language
    // for the renderer's choice of audio
    for i in 0..c.extra_audio.len() {
        args.extend(["-map".into(), format!("{}:a:0", i + 2)]);
    }
    // the original first and the default one; the others to switch to
    if !c.extra_audio.is_empty() {
        args.extend(["-disposition:a:0".into(), "default".into()]);
        for i in 1..=c.extra_audio.len() {
            args.extend([format!("-disposition:a:{i}"), "0".into()]);
        }
    }
    let tracks = c.audio.iter().chain(&c.extra_audio);
    for (i, a) in tracks.enumerate() {
        if let Some(l) = iso639_2(&a.language) {
            args.extend([format!("-metadata:s:a:{i}"), format!("language={l}")]);
        }
    }
    if !start.is_zero() {
        // the stream's times, not from 0 at each seek
        args.extend(["-output_ts_offset".into(), format!("{:.3}", start.as_secs_f64())]);
    }
    if let Some(m) = &item.matroska {
        // the subtitles, the first the default one (the renderer shows it,
        // its remote switches them)
        for (i, (f, t)) in subtitle_files.iter().zip(&m.tracks).enumerate() {
            let _ = f;
            args.extend(["-map".into(), format!("{}:s:0", first_sub_input + i)]);
            if let Some(l) = iso639_2(&t.code) {
                args.extend([format!("-metadata:s:s:{i}"), format!("language={l}")]);
            }
            args.extend([format!("-disposition:s:{i}"), if i == 0 { "default".into() } else { "0".into() }]);
        }
        // key frames on the clusters' times (from the start, which is one);
        // a time scale of 1 ms (TVs read subtitle times only so: an option
        // of newer FFmpegs, 7.1's default); live Matroska, re-clustered
        // (see mkv)
        if item.codecs.timestamp_scale {
            args.extend(["-timestamp_scale".into(), "1000000".into()]);
        }
        for a in ["-c:s", "srt", "-force_key_frames", "expr:gte(t,n_forced*2)", "-f", "matroska", "pipe:"] {
            args.push(a.to_string());
        }
        return args;
    }
    // no mux delay: the time at byte b is exactly b / rate
    for a in ["-f", "mpegts", "-muxrate", &item.rate.to_string(), "-muxdelay", "0", "-muxpreload", "0", "pipe:"] {
        args.push(a.to_string());
    }
    args
}

/// The picture's encoder and its settings: 8-bit 4:2:0 (what TVs play),
/// the level, at most `rate` bit/s; no frames waited for ahead, so that the
/// stream starts soon; the key frames the caller forces taken (NVIDIA's:
/// forced-idr). Measured on a Full HD film against x264 CRF 18 (5.9
/// Mbit/s, SSIM 0.9945): NVIDIA's H.264 at CQ 21 4.5 Mbit/s, 0.9949, 2.5
/// times as fast; x265 CRF 20 2.6 Mbit/s, 0.9934; NVIDIA's HEVC at CQ 25
/// 2.4 Mbit/s, 0.9932, 7 times as fast as x265. (AMD's: see gpu.)
fn video_codec_args(c: &Codecs, level: &str, rate: &str) -> Vec<String> {
    let profile = if c.hevc { "main" } else { "high" };
    let mut a: Vec<String> = match &c.gpu {
        Some(card) => card.codec_args(c.hevc, rate.parse().unwrap_or(0)),
        None if c.hevc => {
            let preset = if c.preset.is_empty() { "fast" } else { c.preset.as_str() };
            ["-c:v", "libx265", "-preset", preset, "-tune", "zerolatency", "-crf", "20", "-x265-params", "log-level=error"]
                .map(String::from)
                .to_vec()
        }
        None => {
            let preset = if c.preset.is_empty() { "medium" } else { c.preset.as_str() };
            ["-c:v", "libx264", "-preset", preset, "-tune", "zerolatency", "-crf", "18"].map(String::from).to_vec()
        }
    };
    // a phone's encoder takes NV12, as its decoder gives (nothing converted)
    let pix = if c.gpu.as_ref().is_some_and(|g| g.vendor == crate::gpu::Vendor::Phone) { "nv12" } else { "yuv420p" };
    a.extend(["-pix_fmt", pix, "-profile:v", profile, "-level:v", level, "-maxrate", rate, "-bufsize", rate].map(String::from));
    a
}

/// The subtitles filter burning `file` in, letters `size` percent of the
/// picture's height: its name escaped for the filter's options ("\\", ":")
/// and quoted for the filter graph, as dms.
fn subtitles_filter(file: &std::path::Path, size: f64) -> String {
    let name = file.to_string_lossy().replace('\\', "/");
    let name = name.replace('\\', "\\\\").replace(':', "\\:").replace('\'', "");
    // libass's sizes are of a picture 288 high
    format!("subtitles='filename={name}:force_style=FontSize={:.1}'", size * 288.0 / 100.0)
}

/// ISO 639-2 (which MPEG-TS gives) for an ISO 639-1 language ("en-US":
/// "eng").
pub fn iso639_2(lang: &str) -> Option<&'static str> {
    let l = lang.split(['-', '_']).next()?.to_lowercase();
    Some(match l.as_str() {
        "en" => "eng", "cs" => "ces", "sk" => "slk", "de" => "deu", "fr" => "fra", "es" => "spa",
        "it" => "ita", "pt" => "por", "ru" => "rus", "uk" => "ukr", "pl" => "pol", "nl" => "nld",
        "ja" => "jpn", "ko" => "kor", "zh" => "zho", "ar" => "ara", "hi" => "hin", "id" => "ind",
        "he" | "iw" => "heb", "bn" => "ben", "ml" => "mal", "tr" => "tur", "sv" => "swe", "hu" => "hun",
        "da" => "dan", "fi" => "fin", "no" | "nb" => "nor", "el" => "ell", "ro" => "ron", "vi" => "vie",
        "th" => "tha", _ => return None,
    })
}

/// The bytes of a range: ffmpeg's output, padded with null packets when it
/// ends short (MPEG-TS null packets, PID 0x1FFF). ffmpeg is killed when it
/// is dropped (the renderer went away or seeked).
pub struct RangeReader {
    out: crate::tools::FfmpegRun,
    left: u64,
    ended: bool,
    padded: u64,
    pub sent: Arc<Mutex<u64>>,
}

impl RangeReader {
    pub fn start(ffmpeg: &str, item: &Item, from: u64, length: u64) -> io::Result<RangeReader> {
        let out = crate::tools::FfmpegRun::spawn(ffmpeg, &ffmpeg_args(item, time_at(item.rate, from)))?;
        Ok(RangeReader { out, left: length, ended: false, padded: 0, sent: Arc::default() })
    }
}

const NULL_PACKET: [u8; 4] = [0x47, 0x1F, 0xFF, 0x10];

impl Read for RangeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 || buf.is_empty() {
            return Ok(0);
        }
        let want = buf.len().min(self.left as usize);
        let n = if !self.ended {
            let n = self.out.read(&mut buf[..want])?;
            if n == 0 {
                self.ended = true;
            }
            n
        } else {
            0
        };
        let n = if n > 0 {
            n
        } else {
            // the output ended short: null packets for the rest
            for (i, b) in buf[..want].iter_mut().enumerate() {
                let at = ((self.padded + i as u64) % TS_PACKET) as usize;
                *b = if at < 4 { NULL_PACKET[at] } else { 0xFF };
            }
            self.padded += want as u64;
            want
        };
        self.left -= n as u64;
        *self.sent.lock().unwrap() += n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn pictures_fit_the_device() {
        // 16:9 down to it; wide films by their width, vertical by their height
        assert_eq!(fit(2560, 1440, 1080), (1920, 1080));
        assert_eq!(fit(3840, 1608, 1080), (1920, 804));
        assert_eq!(fit(1080, 1920, 1080), (608, 1080));
        // never enlarged; no width known: 16:9
        assert_eq!(fit(1280, 720, 1080), (1280, 720));
        assert_eq!(fit(0, 1440, 1080), (1920, 1080));
    }

    use super::*;

    #[test]
    fn rates() {
        assert_eq!(mux_rate(3687.0), 17_206_000);
        assert_eq!(mux_rate(500.0), 6_000_000); // the minimum
        assert_eq!(mux_rate(20_000.0), 40_000_000); // the maximum
    }

    #[test]
    fn sizes_and_times() {
        let rate = 8_000_000; // a megabyte a second
        assert_eq!(size(rate, 10.0), 10_000_000 / 188 * 188);
        assert_eq!(time_at(rate, 5_000_000), Duration::from_secs(5));
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-", 1000), Some((0, 999)));
        assert_eq!(parse_range("bytes=100-199", 1000), Some((100, 199)));
        assert_eq!(parse_range("bytes=900-5000", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=1000-", 1000), None);
        assert_eq!(parse_range("bytes=5-1", 1000), None);
        assert_eq!(parse_range("bytes=0-1,5-6", 1000), None);
    }

    #[test]
    fn encoders() {
        let cpu = video_codec_args(&Codecs::default(), "4.1", "8000000").join(" ");
        assert!(cpu.starts_with("-c:v libx264 ") && cpu.contains("-profile:v high -level:v 4.1 -maxrate 8000000"));
        let hevc = Codecs { hevc: true, ..Codecs::default() };
        assert!(video_codec_args(&hevc, "4.1", "1").join(" ").starts_with("-c:v libx265 "));
        let card = crate::gpu::Card { vendor: crate::gpu::Vendor::Nvidia, name: "n".into(), id: "n".into(), index: 0 };
        let nv = Codecs { hevc: true, gpu: Some(card), ..Codecs::default() };
        let a = video_codec_args(&nv, "4.1", "1").join(" ");
        assert!(a.starts_with("-c:v hevc_nvenc ") && a.contains("-cq 25") && a.contains("-forced-idr 1") && a.contains("-profile:v main"));
    }

    #[test]
    fn padding_is_null_packets() {
        // a "ffmpeg" with no output: all padding
        let item = Item {
            choice: Choice {
                title: "t".into(),
                duration: 1.0,
                video: Stream {
                    format_id: "v".into(), url: "x".into(), headers: Default::default(),
                    vcodec: "avc1".into(), acodec: "none".into(), height: 1080, width: 0, fps: 25.0, kbps: 1000.0, protocol: "https".into(), original: true, language: String::new(),
                },
                audio: None,
                extra_audio: Vec::new(),
                subtitles: Vec::new(),
            },
            height: 1080,
            rate: 6_000_000,
            size: 0,
            local_video: Local::default(),
            local_audio: Local::default(),
            local_extra: Vec::new(),
            end: Arc::default(),
            subtitles: Arc::default(),
            dir: Arc::default(),
            matroska: None,
            codecs: Codecs::default(),
        };
        let shell = if cfg!(windows) { "cmd" } else { "true" };
        let mut r = RangeReader::start(shell, &item, 0, 2 * TS_PACKET).unwrap();
        let mut v = Vec::new();
        r.read_to_end(&mut v).unwrap();
        assert_eq!(v.len(), 2 * TS_PACKET as usize);
        assert_eq!(&v[..4], &NULL_PACKET);
        assert_eq!(&v[188..192], &NULL_PACKET);
        assert!(v[4..188].iter().all(|&b| b == 0xFF));
    }

    #[test]
    fn subtitle_filter_escaped() {
        let f = subtitles_filter(std::path::Path::new(r"C:\t\burn-0.srt"), DEFAULT_TEXT_SIZE);
        assert_eq!(f, r"subtitles='filename=C\:/t/burn-0.srt:force_style=FontSize=22.0'");
    }

    #[test]
    fn args_seek_both_inputs() {
        let s = |id: &str| Stream {
            format_id: id.into(), url: format!("https://h/{id}"), headers: Default::default(),
            vcodec: if id == "v" { "avc1".into() } else { "none".into() },
            acodec: if id == "a" { "mp4a".into() } else { "none".into() },
            height: 1080,
            width: 0, fps: 60.0, kbps: 1000.0, protocol: "https".into(), original: true, language: String::new(),
        };
        let item = Item::new(Choice { title: "t".into(), duration: 60.0, video: s("v"), audio: Some(s("a")), extra_audio: Vec::new(), subtitles: Vec::new() }, 1080);
        let a = ffmpeg_args(&item, Duration::from_secs(30)).join(" ");
        assert!(a.contains("-ss 30.000 -i https://h/v"));
        assert!(a.contains("-ss 30.000 -i https://h/a"));
        assert!(a.contains("-map 0:v:0 -map 1:a:0"));
        assert!(a.contains("-level:v 4.2"));
        assert!(a.contains("-output_ts_offset 30.000"));
        assert!(a.contains(&format!("-muxrate {}", item.rate)));
    }
}
