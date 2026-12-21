//! An HLS stream's segments downloaded in the background, gently, from
//! where it plays. ffmpeg is given a playlist whose segments are served by
//! Cast Relay (/hls/...): from the disk when downloaded, else fetched whole
//! from the server first. A seek into what is downloaded is quick before
//! the whole stream is, and ffmpeg never reads YouTube slowly: a connection
//! it left open while the renderer paused was closed by YouTube, and the
//! video stalled when it read on.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Context;

use crate::cache::READ_RATE;
use crate::ytdlp::Stream;

/// Seconds downloaded at full speed before READ_RATE applies.
const BURST: f64 = 30.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub duration: f64,
    /// Its absolute URL.
    pub url: String,
    /// The tags before its URI (#EXTINF and the like).
    pub tags: Vec<String>,
}

/// A media playlist: its header tags and its segments.
#[derive(Debug, Clone, PartialEq)]
pub struct Playlist {
    pub header: Vec<String>,
    /// The URL of the init segment (#EXT-X-MAP, fragmented MP4 streams such
    /// as YouTube's VP9).
    pub map: Option<String>,
    pub segments: Vec<Segment>,
    pub end: bool,
}

fn resolve(base: &str, uri: &str) -> String {
    if uri.contains("://") {
        return uri.to_string();
    }
    let scheme_end = base.find("://").map(|i| i + 3).unwrap_or(0);
    let path_start = base[scheme_end..].find('/').map(|i| scheme_end + i).unwrap_or(base.len());
    if let Some(u) = uri.strip_prefix('/') {
        return format!("{}/{u}", &base[..path_start]);
    }
    let base = base.split('?').next().unwrap_or(base);
    let dir = &base[..base.rfind('/').map(|i| i + 1).unwrap_or(base.len())];
    format!("{dir}{uri}")
}

/// Reads a media playlist fetched from `url`.
pub fn parse(url: &str, text: &str) -> anyhow::Result<Playlist> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    if lines.next() != Some("#EXTM3U") {
        anyhow::bail!("not an HLS playlist");
    }
    let mut p = Playlist { header: Vec::new(), map: None, segments: Vec::new(), end: false };
    let mut tags = Vec::new();
    let mut duration = 0.0;
    let mut at = 0.0;
    for l in lines {
        if let Some(d) = l.strip_prefix("#EXTINF:") {
            duration = d.split(',').next().and_then(|d| d.trim().parse().ok()).unwrap_or(0.0);
            tags.push(l.to_string());
        } else if let Some(attrs) = l.strip_prefix("#EXT-X-MAP:") {
            if p.map.is_some() || attrs.contains("BYTERANGE") {
                anyhow::bail!("an HLS playlist with several init segments or byte ranges");
            }
            let uri = attrs.split("URI=\"").nth(1).and_then(|u| u.split('"').next()).context("an EXT-X-MAP without a URI")?;
            p.map = Some(resolve(url, uri));
        } else if l.starts_with("#EXT-X-BYTERANGE") {
            anyhow::bail!("an HLS playlist with byte ranges");
        } else if l == "#EXT-X-ENDLIST" {
            p.end = true;
        } else if l.starts_with("#EXT-X-STREAM-INF") {
            anyhow::bail!("a master playlist, not a media one");
        } else if l.starts_with('#') {
            if p.segments.is_empty() && tags.is_empty() {
                p.header.push(l.to_string());
            } else {
                tags.push(l.to_string());
            }
        } else {
            p.segments.push(Segment { start: at, duration, url: resolve(url, l), tags: std::mem::take(&mut tags) });
            at += duration;
            duration = 0.0;
        }
    }
    if p.segments.is_empty() {
        anyhow::bail!("an HLS playlist without segments");
    }
    Ok(p)
}

impl Playlist {
    /// The segment at `t` seconds.
    pub fn index_at(&self, t: f64) -> usize {
        self.segments.iter().rposition(|s| s.start <= t).unwrap_or(0)
    }

    /// The playlist with each segment's URI as `uri` gives it, and the init
    /// segment's as `map`.
    pub fn render(&self, uri: impl Fn(usize) -> String, map: &str) -> String {
        let mut o = String::from("#EXTM3U\n");
        for h in &self.header {
            o += h;
            o.push('\n');
        }
        if self.map.is_some() {
            o += &format!("#EXT-X-MAP:URI=\"{map}\"\n");
        }
        for (i, s) in self.segments.iter().enumerate() {
            for t in &s.tags {
                o += t;
                o.push('\n');
            }
            o += &uri(i);
            o.push('\n');
        }
        if self.end {
            o += "#EXT-X-ENDLIST\n";
        }
        o
    }
}

/// The segments of a stream, downloading.
pub struct SegmentCache {
    pub playlist: Playlist,
    stream: Stream,
    dir: PathBuf,
    done: Vec<Mutex<bool>>,
    /// Where to download from next (where it plays).
    next: AtomicUsize,
    renders: AtomicU64,
    /// Whether the background download runs (once the video plays).
    active: AtomicBool,
    init_lock: Mutex<()>,
}

impl SegmentCache {
    fn segment_path(&self, i: usize) -> PathBuf {
        self.dir.join(format!("{i:05}.ts"))
    }

    /// Starts the background download.
    pub fn activate(&self) {
        self.active.store(true, Ordering::Relaxed);
    }

    /// Downloads from the segment at `t` seconds next (a renderer plays
    /// there now).
    pub fn hint(&self, t: f64) {
        self.next.store(self.playlist.index_at(t), Ordering::Relaxed);
    }

    /// A playlist file for ffmpeg, its segments at `base`/<n>.ts (Cast Relay's
    /// server, see segment).
    pub fn playlist_file(&self, base: &str) -> std::io::Result<PathBuf> {
        let n = self.renders.fetch_add(1, Ordering::Relaxed);
        let path = self.dir.join(format!("playlist-{n}.m3u8"));
        fs::write(&path, self.playlist.render(|i| format!("{base}/{i}.ts"), &format!("{base}/init.mp4")))?;
        Ok(path)
    }

    /// The file of the init segment, downloaded once.
    pub fn init(&self) -> anyhow::Result<PathBuf> {
        let url = self.playlist.map.as_deref().context("no init segment")?;
        let _guard = self.init_lock.lock().unwrap();
        let path = self.dir.join("init.mp4");
        if !path.exists() {
            self.fetch_url(url, &path)?;
        }
        Ok(path)
    }

    /// The file of segment `i`: downloaded now when it isn't yet (others
    /// wanting it wait). `playing`: ffmpeg wants it, so the background
    /// download goes on after it.
    pub fn segment(&self, i: usize, playing: bool) -> anyhow::Result<PathBuf> {
        let done = self.done.get(i).context("no such segment")?;
        if playing {
            self.next.store(i + 1, Ordering::Relaxed);
        }
        let mut d = done.lock().unwrap();
        if !*d {
            self.fetch(i)?;
            *d = true;
        }
        Ok(self.segment_path(i))
    }

    fn pick(&self) -> Option<usize> {
        let n = self.done.len();
        let from = self.next.load(Ordering::Relaxed).min(n.saturating_sub(1));
        (from..n).chain(0..from).find(|&i| !*self.done[i].lock().unwrap())
    }

    fn fetch(&self, i: usize) -> anyhow::Result<()> {
        let url = self.playlist.segments[i].url.clone();
        self.fetch_url(&url, &self.segment_path(i))
    }

    fn fetch_url(&self, url: &str, path: &Path) -> anyhow::Result<()> {
        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).build();
        let mut req = agent.get(url);
        if let Some(ua) = self.stream.headers.get("User-Agent") {
            req = req.set("User-Agent", ua);
        }
        let mut buf = Vec::new();
        req.call()?.into_reader().read_to_end(&mut buf)?;
        let part = path.with_extension("part");
        fs::write(&part, &buf)?;
        fs::rename(&part, path)?;
        Ok(())
    }

    /// Downloads the segments, gently (READ_RATE after BURST seconds),
    /// from where it plays; gives up on a segment after a few tries.
    fn run(self: Arc<Self>) {
        while !self.active.load(Ordering::Relaxed) {
            if Arc::strong_count(&self) == 1 {
                return; // the video is gone
            }
            thread::sleep(Duration::from_millis(500));
        }
        let s = self.stream.clone();
        let begun = Instant::now();
        let mut seconds = 0.0;
        let mut failures = 0;
        while let Some(i) = self.pick() {
            if Arc::strong_count(&self) == 1 {
                return; // the video is gone
            }
            match self.segment(i, false) {
                Ok(_) => {
                    failures = 0;
                    seconds += self.playlist.segments[i].duration;
                    // on after it, unless playing moved elsewhere meanwhile
                    let _ = self.next.compare_exchange(i, i + 1, Ordering::Relaxed, Ordering::Relaxed);
                }
                Err(e) => {
                    failures += 1;
                    crate::error!("hls {}: segment {i}: {e:#}", s.format_id);
                    if failures >= 5 {
                        crate::info!("hls {}: giving up downloading in the background; segments are fetched as they play", s.format_id);
                        return;
                    }
                    thread::sleep(Duration::from_secs(2 * failures));
                    continue;
                }
            }
            let due = Duration::from_secs_f64((seconds - BURST).max(0.0) / READ_RATE);
            if let Some(wait) = due.checked_sub(begun.elapsed()) {
                thread::sleep(wait);
            }
        }
        crate::info!("hls {}: all {} segments downloaded in {:.0} s", s.format_id, self.done.len(), begun.elapsed().as_secs_f64());
    }
}

/// Fetches the playlist of `s`; its segments download into `dir` once the
/// cache is activated.
pub fn start(s: &Stream, dir: &Path) -> anyhow::Result<Arc<SegmentCache>> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).build();
    let text = agent.get(&s.url).call().context("fetching the HLS playlist")?.into_string()?;
    let playlist = parse(&s.url, &text)?;
    let dir = dir.join(format!("hls-{}", s.format_id.replace(|c: char| !c.is_ascii_alphanumeric(), "_")));
    fs::create_dir_all(&dir)?;
    let n = playlist.segments.len();
    let cache = Arc::new(SegmentCache {
        playlist,
        stream: s.clone(),
        dir,
        done: (0..n).map(|_| Mutex::new(false)).collect(),
        next: AtomicUsize::new(0),
        renders: AtomicU64::new(0),
        active: AtomicBool::new(false),
        init_lock: Mutex::new(()),
    });
    let c = cache.clone();
    thread::spawn(move || c.run());
    Ok(cache)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PL: &str = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-TARGETDURATION:7\n#EXTINF:4.0,\nhttps://h/seg/0\n#EXTINF:5.5,\n/seg/1\n#EXTINF:6.9,\nseg2.ts\n#EXT-X-ENDLIST\n";

    #[test]
    fn parses() {
        let p = parse("https://h/pl/list.m3u8?x=1", PL).unwrap();
        assert_eq!(p.header.len(), 3);
        assert!(p.end);
        assert_eq!(p.segments.len(), 3);
        assert_eq!(p.segments[1].url, "https://h/seg/1");
        assert_eq!(p.segments[2].url, "https://h/pl/seg2.ts");
        assert_eq!(p.segments[2].start, 9.5);
        assert_eq!(p.index_at(0.0), 0);
        assert_eq!(p.index_at(9.4), 1);
        assert_eq!(p.index_at(100.0), 2);
    }

    #[test]
    fn renders_local_segments() {
        let p = parse("https://h/list.m3u8", PL).unwrap();
        let r = p.render(|i| format!("http://127.0.0.1:1/hls/v/{i}.ts"), "init");
        assert!(r.starts_with("#EXTM3U\n#EXT-X-VERSION:3\n"));
        assert!(r.contains("#EXTINF:5.5,\nhttp://127.0.0.1:1/hls/v/1.ts\n"));
        assert!(r.contains("#EXTINF:4.0,\nhttp://127.0.0.1:1/hls/v/0.ts\n"));
        assert!(r.ends_with("#EXT-X-ENDLIST\n"));
    }

    #[test]
    fn init_segments() {
        let pl = "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-MAP:URI=\"https://h/init?x=1\"\n#EXTINF:5.88,\nhttps://h/s0\n#EXT-X-ENDLIST\n";
        let p = parse("https://h/list.m3u8", pl).unwrap();
        assert_eq!(p.map.as_deref(), Some("https://h/init?x=1"));
        assert_eq!(p.header, ["#EXT-X-VERSION:6"]);
        let r = p.render(|i| format!("http://l/hls/v/{i}.ts"), "http://l/hls/v/init.mp4");
        assert!(r.contains("#EXT-X-MAP:URI=\"http://l/hls/v/init.mp4\"\n#EXTINF:5.88,\nhttp://l/hls/v/0.ts\n"));
    }

    #[test]
    fn master_playlists_refused() {
        assert!(parse("https://h/m.m3u8", "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nv.m3u8\n").is_err());
    }
}
