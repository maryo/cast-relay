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
    /// 0 when not known.
    pub width: u32,
    pub fps: f64,
    /// Its bitrate, kbit/s (0 when not known).
    pub kbps: f64,
    /// yt-dlp's protocol: "https", "m3u8_native" (HLS), ...
    pub protocol: String,
    /// Whether it is the original audio track: YouTube adds automatically
    /// dubbed ones (format_note "... dubbed-auto", a lower
    /// language_preference) to many videos.
    pub original: bool,
    /// Its language ("en-US", "cs"; "" when not known).
    pub language: String,
}

impl Stream {
    /// Its quality as YouTube names it: the shorter side ("1080p" is
    /// 1920x1080 and a vertical 1080x1920 alike).
    pub fn short_side(&self) -> u32 {
        if self.width > 0 { self.width.min(self.height) } else { self.height }
    }

    pub fn is_hls(&self) -> bool {
        self.protocol.starts_with("m3u8")
    }
}

/// The streams chosen to play a video.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub title: String,
    pub duration: f64,
    pub video: Stream,
    /// None when the video stream has the audio as well.
    pub audio: Option<Stream>,
    /// Audio tracks in other languages, after the original (see choose).
    pub extra_audio: Vec<Stream>,
    /// The video's subtitle tracks.
    pub subtitles: Vec<crate::subtitles::Track>,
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
        width: n("width") as u32,
        fps: n("fps"),
        kbps: if n("tbr") > 0.0 { n("tbr") } else { n("vbr") + n("abr") },
        protocol: s("protocol"),
        language: s("language"),
        original: {
            let note = s("format_note").to_lowercase();
            f.get("language_preference").and_then(Value::as_i64).is_some_and(|p| p >= 10)
                || note.contains("original")
                || (!note.contains("dubbed") && f.get("language_preference").and_then(Value::as_i64).unwrap_or(0) >= 0)
        },
    })
}

fn has(codec: &str) -> bool {
    !codec.is_empty() && codec != "none"
}

/// Audio only: no video, and audio (HLS audio has its codec not given).
fn audio_only(s: &Stream) -> bool {
    !has(&s.vcodec) && s.acodec != "none" && (has(&s.acodec) || s.is_hls())
}

fn is_h264(codec: &str) -> bool {
    codec.starts_with("avc1") || codec.starts_with("avc3") || codec == "h264"
}

/// HLS first: without a JavaScript runtime yt-dlp gets YouTube's direct
/// stream URLs from a client whose URLs stop after about 20 MB (403),
/// while its HLS lists play to the end. Then plain HTTP(S), then the rest.
fn preference(protocol: &str) -> u8 {
    match protocol {
        p if p.starts_with("m3u8") => 2,
        "https" | "http" | "" => 1,
        _ => 0,
    }
}

/// The streams to play a video with, from yt-dlp's JSON of it: H.264 video
/// up to `max_height` and the best AAC audio; else the best video up to
/// `max_height` in another codec (transcoded anyway); else a stream with
/// both.
///
/// `languages` (ISO 639-1, "cs") add audio tracks in those languages after
/// the original one, when the video has them (YouTube's dubs) and the
/// original isn't in that language.
///
/// `prefer_original`: the original track first and the default one; else
/// the first track of `languages` the video has, the original after it.
pub fn choose(info: &Value, max_height: u32, languages: &[String], prefer_original: bool) -> anyhow::Result<Choice> {
    let formats = info.get("formats").and_then(Value::as_array).context("yt-dlp gave no formats")?;
    let mut video_only = Vec::new();
    let mut audio_only_ = Vec::new();
    let mut both = Vec::new();
    for f in formats {
        let Some(s) = stream(f) else { continue };
        let d = preference(&s.protocol);
        if audio_only(&s) {
            audio_only_.push((s, d));
            continue;
        }
        match (has(&s.vcodec), has(&s.acodec)) {
            (true, false) if s.short_side() <= max_height => video_only.push((s, d)),
            (true, true) if s.short_side() <= max_height => both.push((s, d)),
            _ => {}
        }
    }
    // the best of a kind: the preferred protocol first, then the key
    fn best<K: PartialOrd>(v: &[(Stream, u8)], ok: impl Fn(&Stream) -> bool, key: impl Fn(&Stream) -> K) -> Option<Stream> {
        v.iter()
            .filter(|(s, _)| ok(s))
            .max_by(|(a, da), (b, db)| (da, key(a)).partial_cmp(&(db, key(b))).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(s, _)| s.clone())
    }
    // the highest, H.264 first at a height (the cheapest to decode): above
    // the output height (scaled down, see stream) VP9 and AV1 have more
    // detail than YouTube's H.264, which has its lowest bitrates
    let quality = |s: &Stream| (s.short_side(), is_h264(&s.vcodec), s.fps as u32, s.kbps as u64);
    let video = best(&video_only, |_| true, quality);
    // AAC (HLS audio is AAC) first, a DRC (dynamic range compressed)
    // variant only when it is the only one; HLS's "high" over "low"
    // the original track first; then the bitrate, or for HLS (no bitrate
    // given) its format number (234 "high" over 233 "low")
    let akey = |s: &Stream| {
        let base: u32 = s.format_id.split('-').next().and_then(|b| b.parse().ok()).unwrap_or(0);
        (s.original, s.kbps as u64, base)
    };
    let aac = |s: &Stream| s.acodec.starts_with("mp4a") || s.is_hls();
    let audio = best(&audio_only_, |s| aac(s) && !s.format_id.contains("drc"), akey)
        .or_else(|| best(&audio_only_, |s| !s.format_id.contains("drc"), akey))
        .or_else(|| best(&audio_only_, |_| true, akey));
    let title = info.get("title").and_then(Value::as_str).unwrap_or("video").to_string();
    let duration = info.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
    let primary = |l: &str| l.split(['-', '_']).next().unwrap_or("").to_lowercase();
    let mut extra_audio: Vec<Stream> = Vec::new();
    if let Some(main) = &audio {
        for lang in languages {
            let lang = primary(lang);
            if lang.is_empty() || primary(&main.language) == lang || extra_audio.iter().any(|a| primary(&a.language) == lang) {
                continue;
            }
            let of = |s: &Stream| primary(&s.language) == lang;
            if let Some(a) = best(&audio_only_, |s| of(s) && aac(s) && !s.format_id.contains("drc"), akey)
                .or_else(|| best(&audio_only_, |s| of(s), akey))
            {
                extra_audio.push(a);
            }
        }
    }
    let (video, audio) = match (video, audio) {
        (Some(v), Some(a)) => (v, Some(a)),
        _ => match best(&both, |s| is_h264(&s.vcodec), quality).or_else(|| best(&both, |_| true, quality)) {
            Some(b) => (b, None),
            None => bail!("no stream up to {max_height}p to play"),
        },
    };
    if audio.is_none() {
        extra_audio.clear();
    }
    let mut audio = audio;
    if !prefer_original && !extra_audio.is_empty() {
        let first = extra_audio.remove(0);
        if let Some(orig) = audio.replace(first) {
            extra_audio.insert(0, orig);
        }
    }
    let subtitles = crate::subtitles::tracks(info);
    Ok(Choice { title, duration, video, audio, extra_audio, subtitles })
}

/// yt-dlp: next to this program, else from PATH.
pub fn program() -> PathBuf {
    crate::tools::ytdlp()
}

/// yt-dlp's JSON of the video at `url`; failing, yt-dlp updated (YouTube
/// changes, an old one stops working) and asked again.
pub fn info(url: &str) -> anyhow::Result<Value> {
    // in the Android app yt-dlp runs in the app (with its Python), asked
    // over HTTP on the device
    if let Ok(bridge) = std::env::var("CAST_RELAY_YTDLP_URL") {
        let enc: String = url
            .bytes()
            .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
            .collect();
        let resp = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .get(&format!("{bridge}/info?url={enc}"))
            .call();
        return match resp {
            Ok(r) => serde_json::from_reader(r.into_reader()).context("yt-dlp's JSON"),
            Err(ureq::Error::Status(_, r)) => bail!("yt-dlp: {}", r.into_string().unwrap_or_default().trim()),
            Err(e) => Err(e).context("asking the app's yt-dlp"),
        };
    }
    let ask = || -> anyhow::Result<Value> {
        let out = Command::new(program())
            .args(["-J", "--no-playlist", "--no-warnings", url])
            .output()
            .context("running yt-dlp")?;
        if !out.status.success() {
            bail!("yt-dlp: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        serde_json::from_slice(&out.stdout).context("yt-dlp's JSON")
    };
    match ask() {
        Ok(v) => Ok(v),
        Err(e) => match crate::tools::update_ytdlp() {
            Ok(true) => ask(),
            _ => Err(e),
        },
    }
}

/// The YouTube video ID of a URL (watch?v=, youtu.be/, shorts/), or the
/// string itself.
pub fn video_id(s: &str) -> String {
    for (k, end) in [("v=", '&'), ("youtu.be/", '?'), ("/shorts/", '?')] {
        if let Some(i) = s.find(k) {
            return s[i + k.len()..].split(end).next().unwrap_or("").to_string();
        }
    }
    s.to_string()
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
        let c = choose(&bbb(), 1080, &[], true).unwrap();
        assert_eq!(c.video.format_id, "312"); // HLS, not the direct 299
        assert!(c.video.vcodec.starts_with("avc1"));
        assert_eq!(c.video.height, 1080);
        assert_eq!(c.audio.unwrap().format_id, "234"); // HLS "high"
        assert_eq!(c.duration, 635.0);
    }

    #[test]
    fn higher_source_in_another_codec() {
        let c = choose(&bbb(), 1440, &[], true).unwrap();
        assert_eq!(c.video.height, 1440);
        assert_eq!(c.video.format_id, "623"); // VP9 HLS
    }

    #[test]
    fn original_audio_not_a_dub() {
        let info = serde_json::json!({"title": "t", "duration": 10.0, "formats": [
            {"format_id": "620", "vcodec": "vp09.00.50.08", "acodec": "none", "height": 1440, "protocol": "m3u8_native", "url": "v"},
            {"format_id": "234-9", "vcodec": "none", "acodec": null, "language": "ja", "format_note": "日本語 - dubbed-auto", "protocol": "m3u8_native", "url": "ja"},
            {"format_id": "233-17", "vcodec": "none", "acodec": null, "language": "en-US", "language_preference": 10, "format_note": "American English - original (original)", "protocol": "m3u8_native", "url": "en-low"},
            {"format_id": "234-17", "vcodec": "none", "acodec": null, "language": "en-US", "language_preference": 10, "format_note": "American English - original (original)", "protocol": "m3u8_native", "url": "en"},
        ]});
        let c = choose(&info, 1440, &[], true).unwrap();
        assert_eq!(c.audio.unwrap().format_id, "234-17");
    }

    #[test]
    fn lower_height() {
        let c = choose(&bbb(), 720, &[], true).unwrap();
        assert_eq!(c.video.height, 720);
        assert!(c.video.vcodec.starts_with("avc1"));
    }

    #[test]
    fn other_codec_when_no_h264() {
        let mut info = bbb();
        info["formats"].as_array_mut().unwrap().retain(|f| !f["vcodec"].as_str().unwrap_or("").starts_with("avc1"));
        let c = choose(&info, 1080, &[], true).unwrap();
        assert_eq!(c.video.height, 1080);
        assert!(!c.video.vcodec.starts_with("avc1"));
    }

    #[test]
    fn combined_stream_when_no_separate_ones() {
        let info = serde_json::json!({"title": "t", "duration": 10.0, "formats": [
            {"format_id": "hls-720", "vcodec": "avc1.4d401f", "acodec": "mp4a.40.2", "height": 720, "protocol": "m3u8_native", "url": "u1"},
            {"format_id": "http-1080", "vcodec": "avc1.640028", "acodec": "mp4a.40.2", "height": 1080, "protocol": "https", "url": "u2"},
        ]});
        let c = choose(&info, 1080, &[], true).unwrap();
        assert_eq!(c.video.format_id, "hls-720"); // HLS first, even lower
        assert!(c.audio.is_none());
    }

    #[test]
    fn ids_of_urls() {
        assert_eq!(video_id("https://www.youtube.com/watch?v=cUQvkUT5JJs&t=5"), "cUQvkUT5JJs");
        assert_eq!(video_id("https://youtu.be/cUQvkUT5JJs?si=x"), "cUQvkUT5JJs");
        assert_eq!(video_id("cUQvkUT5JJs"), "cUQvkUT5JJs");
    }

    #[test]
    fn video_ids() {
        assert_eq!(video_url("aqz-KE-bpKQ"), "https://www.youtube.com/watch?v=aqz-KE-bpKQ");
        assert_eq!(video_url("https://vimeo.com/1"), "https://vimeo.com/1");
    }
}
