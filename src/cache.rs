//! Streams downloaded in the background while a video plays: once a stream
//! is on the disk, ffmpeg reads it from there, and a seek starts in a
//! fraction of a second instead of the seconds it takes to open the
//! stream on its server again (renderers make several requests a seek).

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::ytdlp::Stream;

/// The size of the ranges a stream is fetched in: servers (YouTube's) slow
/// down a single long request.
const CHUNK: u64 = 10 * 1024 * 1024;
/// How many times faster than it plays a stream is downloaded: gently, one
/// connection at a modest rate, as a player would, so that YouTube doesn't
/// take it for a robot (it refused segments when Cast Relay fetched them at
/// full speed alongside the stream).
pub const READ_RATE: f64 = 3.0;
const TRIES: u32 = 5;

/// The folder streams are downloaded to: Cast Relay's in the temporary
/// folder.
pub fn root() -> PathBuf {
    std::env::temp_dir().join("cast-relay")
}

/// Removes what earlier runs left in `root`: its folders not written to
/// for a day (another Cast Relay may be running and downloading).
pub fn clean(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else { return };
    for e in entries.flatten() {
        let old = e.metadata().and_then(|m| m.modified()).map(|t| t.elapsed().unwrap_or_default() > Duration::from_secs(86400));
        if old.unwrap_or(false) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

/// A stream's local copy: its file once it is complete, or an HLS
/// stream's segments as they download (see hls).
#[derive(Clone, Default)]
pub struct Local {
    file: Arc<Mutex<Option<PathBuf>>>,
    hls: Arc<Mutex<Option<Arc<crate::hls::SegmentCache>>>>,
}

impl Local {
    pub fn path(&self) -> Option<PathBuf> {
        self.file.lock().unwrap().clone()
    }

    pub fn hls(&self) -> Option<Arc<crate::hls::SegmentCache>> {
        self.hls.lock().unwrap().clone()
    }
}

impl std::fmt::Debug for Local {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Local({:?}, hls: {})", self.path(), self.hls().is_some())
    }
}

fn fetch_range(agent: &ureq::Agent, s: &Stream, from: u64, to: u64) -> anyhow::Result<(Vec<u8>, Option<u64>)> {
    let mut req = agent.get(&s.url).set("Range", &format!("bytes={from}-{to}"));
    for (k, v) in &s.headers {
        req = req.set(k, v);
    }
    let resp = req.call()?;
    // "bytes a-b/total"
    let total = resp.header("Content-Range").and_then(|r| r.rsplit('/').next()).and_then(|t| t.parse().ok());
    let mut buf = Vec::new();
    io::copy(&mut resp.into_reader(), &mut buf)?;
    Ok((buf, total))
}

fn download(agent: &ureq::Agent, s: &Stream, path: &Path) -> anyhow::Result<()> {
    let begun = std::time::Instant::now();
    // bytes a second at READ_RATE (none when the bitrate isn't known)
    let pace = (s.kbps > 0.0).then(|| s.kbps * 1000.0 / 8.0 * READ_RATE);
    let part = path.with_extension("part");
    let mut f = File::create(&part)?;
    let mut at = 0u64;
    let mut total: Option<u64> = None;
    loop {
        if total.is_some_and(|t| at >= t) {
            break;
        }
        let mut tries = 0;
        let (buf, t) = loop {
            match fetch_range(agent, s, at, at + CHUNK - 1) {
                Ok(r) => break r,
                Err(e) if tries < TRIES => {
                    tries += 1;
                    crate::info!("downloading {} at {at}: {e:#}, again", s.format_id);
                    thread::sleep(Duration::from_secs(tries as u64));
                }
                Err(e) => return Err(e),
            }
        };
        total = total.or(t);
        if buf.is_empty() {
            break;
        }
        f.write_all(&buf)?;
        at += buf.len() as u64;
        if let Some(p) = pace {
            let due = Duration::from_secs_f64(at as f64 / p);
            if let Some(wait) = due.checked_sub(begun.elapsed()) {
                thread::sleep(wait);
            }
        }
        if total.is_none() && (buf.len() as u64) < CHUNK {
            break; // a server not saying the total: a short range is the end
        }
    }
    f.sync_all()?;
    drop(f);
    fs::rename(&part, path)?;
    Ok(())
}

/// Prepares the local copy of `s` in `dir`: an HLS stream's segment cache
/// now (its segments are served through Cast Relay from the start, see
/// hls), downloading once activated.
pub fn prepare(s: &Stream, dir: &Path, local: &Local) {
    if !s.is_hls() {
        return;
    }
    let r = fs::create_dir_all(dir).map_err(anyhow::Error::from).and_then(|_| crate::hls::start(s, dir));
    match r {
        Ok(c) => *local.hls.lock().unwrap() = Some(c),
        Err(e) => crate::error!("{}: {e:#}; it plays from its server", s.format_id),
    }
}

/// Starts the background download of `s` into `dir`: an HLS stream's
/// prepared segment cache, another stream into a file whose path is set
/// when it is complete.
pub fn start(s: &Stream, dir: &Path, local: &Local) {
    if let Some(c) = local.hls() {
        c.activate();
        return;
    }
    if s.is_hls() {
        return; // its playlist couldn't be read: it plays from its server
    }
    let l = local.clone();
    let s = s.clone();
    let path = dir.join(format!("{}.stream", sanitize(&s.format_id)));
    let dir = dir.to_path_buf();
    thread::spawn(move || {
        if let Err(e) = fs::create_dir_all(&dir) {
            crate::error!("downloading {}: {e}", s.format_id);
            return;
        }
        let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).build();
        let begun = std::time::Instant::now();
        match download(&agent, &s, &path) {
            Ok(()) => {
                let mb = fs::metadata(&path).map(|m| m.len() as f64 / 1e6).unwrap_or(0.0);
                crate::info!("downloaded {} ({mb:.0} MB in {:.0} s), seeks read it from the disk now", s.format_id, begun.elapsed().as_secs_f64());
                *l.file.lock().unwrap() = Some(path);
            }
            Err(e) => crate::error!("downloading {}: {e:#}; seeks keep reading from its server", s.format_id),
        }
    });
}

fn sanitize(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(sanitize("140-drc"), "140-drc");
        assert_eq!(sanitize("hls/720:x"), "hls_720_x");
    }
}
