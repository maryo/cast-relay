//! Subtitles: YouTube's tracks of a video, the one to show, and its text
//! as SubRip (for renderers taking subtitle files, and to burn in).

use std::time::Duration;

use anyhow::Context;
use serde_json::Value;

/// A subtitle track of a video.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    /// YouTube's code: "en", "cs", "en-orig" (the original speech
    /// recognized), "en-US".
    pub code: String,
    /// Automatic: recognized speech, or a machine translation of it.
    pub auto: bool,
    pub url: String,
    /// "srt" or "vtt".
    pub ext: String,
    pub name: String,
}

impl Track {
    /// Its language (ISO 639-1).
    pub fn language(&self) -> String {
        primary(&self.code)
    }

    /// Whether it is a machine translation (an automatic track other than
    /// the original speech).
    pub fn translated(&self) -> bool {
        self.auto && !self.code.ends_with("-orig")
    }
}

/// The primary language of a code ("en-US": "en"), as ISO 639-1 also for
/// ISO 639-2 codes ("cze", "ces": "cs").
pub fn primary(code: &str) -> String {
    let p = code.split(['-', '_']).next().unwrap_or("").to_lowercase();
    let two = match p.as_str() {
        "cze" | "ces" => "cs", "slo" | "slk" => "sk", "eng" => "en", "ger" | "deu" => "de",
        "fre" | "fra" => "fr", "spa" => "es", "ita" => "it", "por" => "pt", "rus" => "ru",
        "ukr" => "uk", "pol" => "pl", "dut" | "nld" => "nl", "jpn" => "ja", "kor" => "ko",
        "chi" | "zho" => "zh", "ara" => "ar", "hin" => "hi", "ind" => "id", "heb" => "he",
        "hun" => "hu", "swe" => "sv", "fin" => "fi", "dan" => "da", "nor" => "no", "tur" => "tr",
        "gre" | "ell" => "el", "rum" | "ron" => "ro", "vie" => "vi", "tha" => "th",
        _ => p.as_str(),
    };
    if two == "iw" { "he".into() } else { two.to_string() }
}

/// The tracks in yt-dlp's JSON of a video: its own ones, then YouTube's
/// automatic ones; per language SubRip when offered, else WebVTT.
pub fn tracks(info: &Value) -> Vec<Track> {
    let mut out = Vec::new();
    for (key, auto) in [("subtitles", false), ("automatic_captions", true)] {
        let Some(map) = info.get(key).and_then(Value::as_object) else { continue };
        for (code, formats) in map {
            if code == "live_chat" {
                continue;
            }
            let Some(formats) = formats.as_array() else { continue };
            let pick = |ext: &str| formats.iter().find(|f| f.get("ext").and_then(Value::as_str) == Some(ext));
            let Some(f) = pick("srt").or_else(|| pick("vtt")) else { continue };
            let s = |k: &str| f.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            out.push(Track { code: code.clone(), auto, url: s("url"), ext: s("ext"), name: s("name") });
        }
    }
    out
}

/// The track to show for the wanted languages, in their order: the video's
/// own subtitles, else YouTube's recognized speech in the language. Not its
/// machine translations: YouTube refuses them without a JavaScript runtime
/// (429 Too Many Requests, always, while the rest come).
///
/// `automatic`: the recognized speech too, when no wanted language has the
/// video's own subtitles (they are those first, in any wanted language).
pub fn pick(tracks: &[Track], languages: &[String], automatic: bool) -> Option<Track> {
    let find = |auto: bool| {
        languages.iter().find_map(|lang| {
            let lang = primary(lang);
            tracks.iter().find(|t| t.language() == lang && t.auto == auto && !t.translated()).cloned()
        })
    };
    find(false).or_else(|| automatic.then(|| find(true)).flatten())
}

/// The track a phone chose (its languageCode, and vssId: "a.en" automatic,
/// ".en" the video's own). A machine translation, which YouTube refuses
/// (see pick), is the original instead: the video's own subtitles, else
/// its recognized speech.
pub fn chosen(tracks: &[Track], code: &str, vss_id: &str) -> Option<Track> {
    if code.is_empty() {
        return None;
    }
    let auto = vss_id.starts_with("a.");
    let found = tracks
        .iter()
        .find(|t| t.code == code && t.auto == auto)
        .or_else(|| tracks.iter().find(|t| t.code == code))
        .cloned()
        .or_else(|| pick(tracks, &[code.to_string()], true));
    match found {
        // YouTube's "en" of an English video is a "translation" too: its
        // recognized speech is "en-orig"
        Some(t) if t.translated() => tracks
            .iter()
            .find(|o| o.auto && o.code.ends_with("-orig") && o.language() == t.language())
            .cloned()
            .or_else(|| original(tracks))
            .or(Some(t)),
        other => other,
    }
}

/// The video's subtitles in its own language: its own ones, else the
/// recognized speech ("-orig").
fn original(tracks: &[Track]) -> Option<Track> {
    let speech = tracks.iter().find(|t| t.auto && t.code.ends_with("-orig"));
    let lang = speech.map(|t| t.language());
    tracks
        .iter()
        .find(|t| !t.auto && Some(t.language()) == lang)
        .or_else(|| tracks.iter().find(|t| !t.auto))
        .or(speech)
        .cloned()
}

/// A cue of SubRip.
#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    pub start: Duration,
    pub end: Duration,
    pub text: String,
}

fn parse_time(s: &str) -> Option<Duration> {
    // 00:01:02,345 or 00:01:02.345 or 01:02.345
    let s = s.trim().replace(',', ".");
    let (hms, frac) = s.split_once('.').unwrap_or((&s, "0"));
    let mut secs = 0u64;
    for p in hms.split(':') {
        secs = secs * 60 + p.trim().parse::<u64>().ok()?;
    }
    let ms: u64 = format!("{:0<3}", &frac[..frac.len().min(3)]).parse().ok()?;
    Some(Duration::from_millis(secs * 1000 + ms))
}

/// The cues of SubRip or WebVTT text.
pub fn parse(text: &str) -> Vec<Cue> {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut cues = Vec::new();
    for block in text.split("\n\n") {
        let mut lines = block.lines().skip_while(|l| !l.contains("-->"));
        let Some(timing) = lines.next() else { continue };
        let (a, b) = timing.split_once("-->").unwrap_or(("", ""));
        // WebVTT puts settings after the end time
        let b = b.split_whitespace().next().unwrap_or("");
        let (Some(start), Some(end)) = (parse_time(a), parse_time(b)) else { continue };
        let text = lines.collect::<Vec<_>>().join("\n");
        // without tags, and zero-width characters (some channels pad lines
        // with them; old TVs show them as boxes)
        let text: String = strip_tags(&text).chars().filter(|c| !matches!(c, '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}')).collect();
        let text = text.lines().map(str::trim).collect::<Vec<_>>().join("\n");
        if !text.trim().is_empty() {
            cues.push(Cue { start, end, text });
        }
    }
    cues
}

/// Text without <...> tags (WebVTT's <c>, timestamps).
fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for c in s.chars() {
        match c {
            '<' => tag = true,
            '>' if tag => tag = false,
            c if !tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn fmt(d: Duration) -> String {
    let ms = d.as_millis();
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// SubRip of the cues, their times less `offset` (the ones over before it
/// left out): a burn-in from a seek starts its pictures at 0.
pub fn srt(cues: &[Cue], offset: Duration) -> String {
    let mut out = String::new();
    let mut n = 0;
    for c in cues.iter().filter(|c| c.end > offset) {
        n += 1;
        out += &format!(
            "{n}\n{} --> {}\n{}\n\n",
            fmt(c.start.saturating_sub(offset)),
            fmt(c.end.saturating_sub(offset)),
            c.text
        );
    }
    out
}

/// The track's cues, fetched.
pub fn fetch(track: &Track) -> anyhow::Result<Vec<Cue>> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).build();
    let text = agent.get(&track.url).call().context("fetching subtitles")?.into_string()?;
    Ok(parse(&text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(code: &str, auto: bool) -> Track {
        Track { code: code.into(), auto, url: String::new(), ext: "srt".into(), name: String::new() }
    }

    #[test]
    fn picking() {
        let all = [t("en", false), t("en-orig", true), t("en", true), t("cs", true)];
        let langs = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Czech only as a translation, which YouTube refuses: English
        assert_eq!(pick(&all, &langs(&["cze", "en"]), true), Some(t("en", false)));
        assert_eq!(pick(&all, &langs(&["en"]), false), Some(t("en", false))); // the video's own
        let asr = [t("en-orig", true), t("en", true)];
        assert_eq!(pick(&asr, &langs(&["en"]), true), Some(t("en-orig", true)));
        assert_eq!(pick(&asr, &langs(&["en"]), false), None); // no automatic ones by default
        // the video's own in a later language before automatic ones in an earlier one
        assert_eq!(pick(&[t("cs-orig", true), t("en", false)], &langs(&["cs", "en"]), true), Some(t("en", false)));
        assert_eq!(pick(&all, &langs(&["de"]), true), None);
        assert_eq!(chosen(&all, "en", "a.en"), Some(t("en-orig", true)));
        assert_eq!(chosen(&all, "en", ".en"), Some(t("en", false)));
        assert_eq!(chosen(&all, "", ""), None);
        // a translation chosen: the original instead
        assert_eq!(chosen(&all, "cs", "a.cs"), Some(t("en", false)));
        assert_eq!(chosen(&[t("en-orig", true), t("cs", true)], "cs", "a.cs"), Some(t("en-orig", true)));
    }

    #[test]
    fn languages() {
        assert_eq!(primary("cze"), "cs");
        assert_eq!(primary("en-US"), "en");
        assert_eq!(primary("iw"), "he");
    }

    #[test]
    fn parses_and_shifts() {
        let srt_text = "1\r\n00:00:01,000 --> 00:00:02,500\r\nHello\r\n\r\n2\r\n00:01:00,000 --> 00:01:03,000\r\nWorld\r\nagain\r\n";
        let cues = parse(srt_text);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[1].text, "World\nagain");
        let shifted = srt(&cues, Duration::from_secs(30));
        assert_eq!(shifted, "1\n00:00:30,000 --> 00:00:33,000\nWorld\nagain\n\n");
        let vtt = "WEBVTT\n\n00:00:01.000 --> 00:00:02.000 align:start\n<c>Hi</c><00:00:01.500><c> there</c>\n";
        assert_eq!(parse(vtt)[0].text, "Hi there");
        let padded = "1\n00:00:01,000 --> 00:00:02,000\n\u{200B}\u{200B} Hello \u{200B}\n";
        assert_eq!(parse(padded)[0].text, "Hello");
    }
}
