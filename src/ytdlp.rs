//! Finding a video's streams with yt-dlp, and choosing the ones to play.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{bail, Context};
use serde_json::Value;

/// A stream of a video.
#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    pub format_id: String,
    pub url: String,
    /// The HTTP headers yt-dlp says to fetch it with.
    pub headers: BTreeMap<String, String>,
    pub vcodec: String,
    pub acodec: String,
    pub height: u32,
    pub fps: f64,
    /// Its bitrate, kbit/s (0 when not known).
    pub kbps: f64,
}

/// The streams chosen to play a video.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub title: String,
    pub duration: f64,
    pub video: Stream,
    /// None when the video stream has the audio as well.
    pub audio: Option<Stream>,
}

impl Choice {
    /// The bitrate of the source, kbit/s.
    pub fn kbps(&self) -> f64 {
        self.video.kbps + self.audio.as_ref().map(|a| a.kbps).unwrap_or(0.0)
    }
}

fn stream(f: &Value) -> Option<Stream> {
    let s = |k: &str| f.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let n = |k: &str| f.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let url = s("url");
    if url.is_empty() {
        return None;
    }
    let headers = f
        .get("http_headers")
        .and_then(Value::as_object)
        .map(|h| h.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect())
        .unwrap_or_default();
    Some(Stream {
        format_id: s("format_id"),
        url,
        headers,
        vcodec: s("vcodec"),
        acodec: s("acodec"),
        height: n("height") as u32,
        fps: n("fps"),
        kbps: if n("tbr") > 0.0 { n("tbr") } else { n("vbr") + n("abr") },
    })
}

fn has(codec: &str) -> bool {
    !codec.is_empty() && codec != "none"
}

fn is_h264(codec: &str) -> bool {
    codec.starts_with("avc1") || codec.starts_with("avc3") || codec == "h264"
}

/// Plain HTTP(S) first: ffmpeg seeks in it by ranges; HLS and DASH lists
/// only when there is nothing else.
fn direct(protocol: &str) -> bool {
    matches!(protocol, "https" | "http" | "")
}

/// The streams to play a video with, from yt-dlp's JSON of it: H.264 video
/// up to `max_height` and the best AAC audio; else the best video up to
/// `max_height` in another codec (transcoded anyway); else a stream with
/// both.
pub fn choose(info: &Value, max_height: u32) -> anyhow::Result<Choice> {
    let formats = info.get("formats").and_then(Value::as_array).context("yt-dlp gave no formats")?;
    let protocol = |f: &Value| f.get("protocol").and_then(Value::as_str).unwrap_or("").to_string();
    let mut video_only = Vec::new();
    let mut audio_only = Vec::new();
    let mut both = Vec::new();
    for f in formats {
        let Some(s) = stream(f) else { continue };
        let d = direct(&protocol(f));
        match (has(&s.vcodec), has(&s.acodec)) {
            (true, false) if s.height <= max_height => video_only.push((s, d)),
            (false, true) => audio_only.push((s, d)),
            (true, true) if s.height <= max_height => both.push((s, d)),
            _ => {}
        }
    }
    // the best of a kind: direct first, then the key
    fn best<K: PartialOrd>(v: &[(Stream, bool)], ok: impl Fn(&Stream) -> bool, key: impl Fn(&Stream) -> K) -> Option<Stream> {
        v.iter()
            .filter(|(s, _)| ok(s))
            .max_by(|(a, da), (b, db)| (da, key(a)).partial_cmp(&(db, key(b))).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(s, _)| s.clone())
    }
    let quality = |s: &Stream| (s.height, s.fps as u32, s.kbps as u64);
    let video = best(&video_only, |s| is_h264(&s.vcodec), quality).or_else(|| best(&video_only, |_| true, quality));
    // AAC first, a DRC (dynamic range compressed) variant only when it is
    // the only one
    let audio = best(&audio_only, |s| s.acodec.starts_with("mp4a") && !s.format_id.contains("drc"), |s| s.kbps as u64)
        .or_else(|| best(&audio_only, |s| !s.format_id.contains("drc"), |s| s.kbps as u64))
        .or_else(|| best(&audio_only, |_| true, |s| s.kbps as u64));
    let title = info.get("title").and_then(Value::as_str).unwrap_or("video").to_string();
    let duration = info.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
    let (video, audio) = match (video, audio) {
        (Some(v), Some(a)) => (v, Some(a)),
        _ => match best(&both, |s| is_h264(&s.vcodec), quality).or_else(|| best(&both, |_| true, quality)) {
            Some(b) => (b, None),
            None => bail!("no stream up to {max_height}p to play"),
        },
    };
    Ok(Choice { title, duration, video, audio })
}

/// yt-dlp: next to this program, else from PATH.
pub fn program() -> PathBuf {
    let name = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join(name)))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from(name))
}

/// yt-dlp's JSON of the video at `url`.
pub fn info(url: &str) -> anyhow::Result<Value> {
    let out = Command::new(program())
        .args(["-J", "--no-playlist", "--no-warnings", url])
        .output()
        .context("running yt-dlp")?;
    if !out.status.success() {
        bail!("yt-dlp: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    serde_json::from_slice(&out.stdout).context("yt-dlp's JSON")
}

/// A URL for a video given as a URL or a YouTube video ID.
pub fn video_url(s: &str) -> String {
    if !s.contains("://") && s.len() == 11 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return format!("https://www.youtube.com/watch?v={s}");
    }
    s.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bbb() -> Value {
        serde_json::from_str(&std::fs::read_to_string("tests/data/youtube-bbb.json").unwrap()).unwrap()
    }

    #[test]
    fn h264_1080p_and_aac() {
        let c = choose(&bbb(), 1080).unwrap();
        assert_eq!(c.video.format_id, "299"); // direct HTTPS, not the HLS 312
        assert!(c.video.vcodec.starts_with("avc1"));
        assert_eq!(c.video.height, 1080);
        assert_eq!(c.audio.unwrap().format_id, "140"); // not 140-drc
        assert_eq!(c.duration, 635.0);
    }

    #[test]
    fn lower_height() {
        let c = choose(&bbb(), 720).unwrap();
        assert_eq!(c.video.height, 720);
        assert!(c.video.vcodec.starts_with("avc1"));
    }

    #[test]
    fn other_codec_when_no_h264() {
        let mut info = bbb();
        info["formats"].as_array_mut().unwrap().retain(|f| !f["vcodec"].as_str().unwrap_or("").starts_with("avc1"));
        let c = choose(&info, 1080).unwrap();
        assert_eq!(c.video.height, 1080);
        assert!(!c.video.vcodec.starts_with("avc1"));
    }

    #[test]
    fn combined_stream_when_no_separate_ones() {
        let info = serde_json::json!({"title": "t", "duration": 10.0, "formats": [
            {"format_id": "hls-720", "vcodec": "avc1.4d401f", "acodec": "mp4a.40.2", "height": 720, "protocol": "m3u8_native", "url": "u1"},
            {"format_id": "http-1080", "vcodec": "avc1.640028", "acodec": "mp4a.40.2", "height": 1080, "protocol": "https", "url": "u2"},
        ]});
        let c = choose(&info, 1080).unwrap();
        assert_eq!(c.video.format_id, "http-1080");
        assert!(c.audio.is_none());
    }

    #[test]
    fn video_ids() {
        assert_eq!(video_url("aqz-KE-bpKQ"), "https://www.youtube.com/watch?v=aqz-KE-bpKQ");
        assert_eq!(video_url("https://vimeo.com/1"), "https://vimeo.com/1");
    }
}
