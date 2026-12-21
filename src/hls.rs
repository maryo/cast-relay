//! An HLS stream's segments downloaded in the background, gently, from
//! where it plays: ffmpeg is given the playlist with the segments already
//! on the disk as local files and the rest from the server, so that a seek
//! into what is downloaded is quick before the whole stream is.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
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
    let mut p = Playlist { header: Vec::new(), segments: Vec::new(), end: false };
    let mut tags = Vec::new();
    let mut duration = 0.0;
    let mut at = 0.0;
    for l in lines {
        if let Some(d) = l.strip_prefix("#EXTINF:") {
            duration = d.split(',').next().and_then(|d| d.trim().parse().ok()).unwrap_or(0.0);
            tags.push(l.to_string());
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

    /// The playlist with the segments `local` says are on the disk as
    /// their files.
    pub fn render(&self, local: impl Fn(usize) -> Option<PathBuf>) -> String {
        let mut o = String::from("#EXTM3U\n");
        for h in &self.header {
            o += h;
            o.push('\n');
        }
        for (i, s) in self.segments.iter().enumerate() {
            for t in &s.tags {
                o += t;
                o.push('\n');
            }
            match local(i) {
                // its name: the playlist is in the same folder
                Some(p) => o += &p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                None => o += &s.url,
            }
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
    dir: PathBuf,
    done: Vec<Mutex<bool>>,
    /// Where to download from next (where it plays).
    next: AtomicUsize,
    renders: AtomicU64,
}

impl SegmentCache {
    fn segment_path(&self, i: usize) -> PathBuf {
        self.dir.join(format!("{i:05}.ts"))
    }

    /// Downloads from the segment at `t` seconds next (a renderer plays
    /// there now).
    pub fn hint(&self, t: f64) {
        self.next.store(self.playlist.index_at(t), Ordering::Relaxed);
    }

    /// A playlist file for ffmpeg now: the downloaded segments local.
    pub fn playlist_file(&self) -> std::io::Result<PathBuf> {
        let n = self.renders.fetch_add(1, Ordering::Relaxed);
        let path = self.dir.join(format!("playlist-{n}.m3u8"));
        let text = self.playlist.render(|i| (*self.done[i].lock().unwrap()).then(|| self.segment_path(i)));
        fs::write(&path, text)?;
        Ok(path)
    }

    fn pick(&self) -> Option<usize> {
        let n = self.done.len();
        let from = self.next.load(Ordering::Relaxed).min(n.saturating_sub(1));
        (from..n).chain(0..from).find(|&i| !*self.done[i].lock().unwrap())
    }

    fn fetch(&self, agent: &ureq::Agent, s: &Stream, i: usize) -> anyhow::Result<()> {
        let mut req = agent.get(&self.playlist.segments[i].url);
        if let Some(ua) = s.headers.get("User-Agent") {
            req = req.set("User-Agent", ua);
        }
        let mut buf = Vec::new();
        req.call()?.into_reader().read_to_end(&mut buf)?;
        let path = self.segment_path(i);
        let part = path.with_extension("part");
        fs::write(&part, &buf)?;
        fs::rename(&part, &path)?;
        *self.done[i].lock().unwrap() = true;
        Ok(())
    }

    /// Downloads the segments, gently (READ_RATE after BURST seconds),
    /// from where it plays; gives up on a segment after a few tries.
    fn run(self: Arc<Self>, s: Stream) {
        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).build();
        let begun = Instant::now();
        let mut seconds = 0.0;
        let mut failures = 0;
        while let Some(i) = self.pick() {
            match self.fetch(&agent, &s, i) {
                Ok(()) => {
                    failures = 0;
                    seconds += self.playlist.segments[i].duration;
                    self.next.store(i + 1, Ordering::Relaxed);
                }
                Err(e) => {
                    failures += 1;
                    eprintln!("hls {}: segment {i}: {e:#}", s.format_id);
                    if failures >= 5 {
                        eprintln!("hls {}: giving up downloading; the rest plays from the server", s.format_id);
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
        eprintln!("hls {}: all {} segments downloaded in {:.0} s", s.format_id, self.done.len(), begun.elapsed().as_secs_f64());
    }
}

/// Fetches the playlist of `s` and starts downloading its segments into
/// `dir`.
pub fn start(s: &Stream, dir: &Path) -> anyhow::Result<Arc<SegmentCache>> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).build();
    let text = agent.get(&s.url).call().context("fetching the HLS playlist")?.into_string()?;
    let playlist = parse(&s.url, &text)?;
    let dir = dir.join(format!("hls-{}", s.format_id.replace(|c: char| !c.is_ascii_alphanumeric(), "_")));
    fs::create_dir_all(&dir)?;
    let n = playlist.segments.len();
    let cache = Arc::new(SegmentCache {
        playlist,
        dir,
        done: (0..n).map(|_| Mutex::new(false)).collect(),
        next: AtomicUsize::new(0),
        renders: AtomicU64::new(0),
    });
    let c = cache.clone();
    let s = s.clone();
    thread::spawn(move || c.run(s));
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
        let r = p.render(|i| (i == 1).then(|| PathBuf::from("/t/00001.ts")));
        assert!(r.starts_with("#EXTM3U\n#EXT-X-VERSION:3\n"));
        assert!(r.contains("#EXTINF:5.5,\n00001.ts\n"));
        assert!(r.contains("#EXTINF:4.0,\nhttps://h/seg/0\n"));
        assert!(r.ends_with("#EXT-X-ENDLIST\n"));
    }

    #[test]
    fn master_playlists_refused() {
        assert!(parse("https://h/m.m3u8", "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nv.m3u8\n").is_err());
    }
}
