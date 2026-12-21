//! The programs Cast Relay runs: ffmpeg (and yt-dlp, see ytdlp::program).
//! ffmpeg as set (config: ffmpeg): empty, the default, the one in FFmpeg
//! beside this program (downloaded there by the window), else the PATH's;
//! "ffmpeg" the PATH's alone; else the file given.
//! (Windows has no ffmpeg of its own; package managers put it on the
//! user's PATH, which a service doesn't see.)

use std::path::PathBuf;

const EXE: &str = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };

#[cfg_attr(not(windows), allow(dead_code))]
/// Where a downloaded ffmpeg goes: in FFmpeg beside this program (its
/// DLLs with it; the project's name as it writes it).
pub fn beside() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join("FFmpeg").join(EXE))
}

/// ffmpeg beside this program: in its folder, else put there by hand.
fn found_beside() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    [dir.join("FFmpeg").join(EXE), dir.join(EXE)].into_iter().find(|p| p.is_file())
}

/// The ffmpeg to run for the one set.
pub fn ffmpeg(set: &str) -> PathBuf {
    let set = set.trim();
    if set.is_empty() {
        if let Some(b) = found_beside() {
            return b;
        }
        return PathBuf::from("ffmpeg");
    }
    PathBuf::from(set)
}

/// BtbN's GPL build with shared libraries (linked from ffmpeg.org; all of
/// it, x264 too): the smallest download, 93 MB (the static one 206 MB).
#[cfg(windows)]
const FFMPEG_ZIP: &str = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl-shared.zip";

/// Downloads ffmpeg beside this program; `progress(done, total)` as it
/// goes (total 0 when not known).
#[cfg(windows)]
pub fn download_ffmpeg(progress: &dyn Fn(u64, u64)) -> anyhow::Result<PathBuf> {
    use anyhow::Context;
    use std::io::{Read, Write};
    let dest = beside().context("cannot find this program's folder")?;
    let agent = ureq::AgentBuilder::new().timeout_connect(std::time::Duration::from_secs(15)).build();
    let resp = agent.get(FFMPEG_ZIP).call().context("downloading ffmpeg")?;
    let total: u64 = resp.header("Content-Length").and_then(|l| l.parse().ok()).unwrap_or(0);
    let zip_path = std::env::temp_dir().join(format!("cast-relay-ffmpeg-{}.zip", std::process::id()));
    let mut file = std::fs::File::create(&zip_path).with_context(|| format!("cannot write {}", zip_path.display()))?;
    let mut body = resp.into_reader();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    loop {
        let n = body.read(&mut buf).context("downloading ffmpeg")?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        done += n as u64;
        progress(done, total);
    }
    drop(file);
    let result = (|| -> anyhow::Result<PathBuf> {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&zip_path)?).context("the download is no zip")?;
        // bin's ffmpeg.exe and its DLLs (not ffplay, ffprobe), into a
        // folder made beside, then put in place
        let names: Vec<String> = (0..zip.len())
            .filter_map(|i| zip.by_index(i).ok().map(|f| f.name().to_string()))
            .filter(|n| n.contains("/bin/") && (n.ends_with("/ffmpeg.exe") || n.ends_with(".dll")))
            .collect();
        if !names.iter().any(|n| n.ends_with("/ffmpeg.exe")) {
            anyhow::bail!("no ffmpeg.exe in the download");
        }
        let folder = dest.parent().context("no folder")?.to_path_buf();
        let part = folder.with_extension("part");
        let _ = std::fs::remove_dir_all(&part);
        std::fs::create_dir_all(&part).with_context(|| format!("cannot make {}", part.display()))?;
        for n in &names {
            let mut entry = zip.by_name(n)?;
            let file = part.join(n.rsplit('/').next().unwrap_or(n));
            let mut out = std::fs::File::create(&file).with_context(|| format!("cannot write {}", file.display()))?;
            std::io::copy(&mut entry, &mut out)?;
        }
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::rename(&part, &folder).with_context(|| format!("cannot make {}", folder.display()))?;
        Ok(dest.clone())
    })();
    let _ = std::fs::remove_file(&zip_path);
    result
}

#[cfg(test)]
mod tests {
    #[test]
    fn set_ones_kept() {
        assert_eq!(super::ffmpeg(r"D:\x\ffmpeg.exe"), std::path::PathBuf::from(r"D:\x\ffmpeg.exe"));
        // "ffmpeg": the PATH's alone
        assert_eq!(super::ffmpeg("ffmpeg"), std::path::PathBuf::from("ffmpeg"));
        // the default: beside this program when there, else the PATH's
        let d = super::ffmpeg("");
        assert!(d == std::path::PathBuf::from("ffmpeg") || d.is_file());
    }
}
