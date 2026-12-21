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
/// take it for a robot (it refused segments when castrelay fetched them at
/// full speed alongside the stream).
pub const READ_RATE: f64 = 3.0;
const TRIES: u32 = 5;

/// The folder streams are downloaded to: castrelay's in the temporary
/// folder.
pub fn root() -> PathBuf {
    std::env::temp_dir().join("castrelay")
}

/// Removes what earlier runs left in `root`.
pub fn clean(root: &Path) {
    let _ = fs::remove_dir_all(root);
}

/// A stream's local copy: its path once it is complete.
#[derive(Debug, Clone, Default)]
pub struct Local(Arc<Mutex<Option<PathBuf>>>);

impl Local {
    pub fn path(&self) -> Option<PathBuf> {
        self.0.lock().unwrap().clone()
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
                    eprintln!("downloading {} at {at}: {e:#}, again", s.format_id);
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

/// An HLS stream copied by ffmpeg into an MP4 file (indexed, so that
/// ffmpeg seeks in it).
fn download_hls(ffmpeg: &str, s: &Stream, path: &Path) -> anyhow::Result<()> {
    let part = path.with_extension("part.mp4");
    let mut args: Vec<String> = ["-nostdin", "-hide_banner", "-loglevel", "error", "-y"].iter().map(|a| a.to_string()).collect();
    if let Some(ua) = s.headers.get("User-Agent") {
        args.extend(["-user_agent".into(), ua.clone()]);
    }
    // at READ_RATE times its speed, after the first seconds at full speed
    args.extend(["-readrate".into(), READ_RATE.to_string(), "-readrate_initial_burst".into(), "10".into()]);
    args.extend(["-i".into(), s.url.clone(), "-map".into(), "0:v?".into(), "-map".into(), "0:a?".into(), "-c".into(), "copy".into(), "-f".into(), "mp4".into()]);
    args.push(part.to_string_lossy().into_owned());
    let status = std::process::Command::new(ffmpeg).args(&args).stdin(std::process::Stdio::null()).status()?;
    if !status.success() {
        anyhow::bail!("ffmpeg: {status}");
    }
    fs::rename(&part, path)?;
    Ok(())
}

/// Downloads `s` into `dir` in the background (HLS through ffmpeg); the
/// copy's path is set when it is complete.
pub fn start(s: &Stream, dir: &Path, ffmpeg: &str, local: &Local) {
    let l = local.clone();
    let s = s.clone();
    let ext = if s.is_hls() { "mp4" } else { "stream" };
    let path = dir.join(format!("{}.{ext}", sanitize(&s.format_id)));
    let dir = dir.to_path_buf();
    let ffmpeg = ffmpeg.to_string();
    thread::spawn(move || {
        let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).build();
        let begun = std::time::Instant::now();
        let r = fs::create_dir_all(&dir).map_err(anyhow::Error::from).and_then(|_| {
            if s.is_hls() {
                download_hls(&ffmpeg, &s, &path)
            } else {
                download(&agent, &s, &path)
            }
        });
        match r {
            Ok(()) => {
                let mb = fs::metadata(&path).map(|m| m.len() as f64 / 1e6).unwrap_or(0.0);
                eprintln!("downloaded {} ({mb:.0} MB in {:.0} s), seeks read it from the disk now", s.format_id, begun.elapsed().as_secs_f64());
                *l.0.lock().unwrap() = Some(path);
            }
            Err(e) => eprintln!("downloading {}: {e:#}; seeks keep reading from its server", s.format_id),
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
