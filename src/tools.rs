//! The programs Cast Relay runs: ffmpeg and yt-dlp, both beside this
//! program in folders of their own (FFmpeg, yt-dlp; downloaded there by the
//! window), else put beside it by hand, else on the PATH. (Windows has
//! neither; package managers put them on the user's PATH, which a service
//! doesn't see.)
//!
//! ffmpeg as set (config: ffmpeg): empty, the default, looked for so;
//! "ffmpeg" the PATH's alone; else the file given. yt-dlp updated (yt-dlp
//! -U) when the receiver starts, daily, and when it fails: YouTube changes,
//! an old one stops working. The service may write in the yt-dlp folder
//! alone (given at install).

use std::path::PathBuf;

const EXE: &str = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };

/// This program's folder.
fn home() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.to_path_buf())
}

/// Where a downloaded ffmpeg goes: in FFmpeg (its DLLs with it; the
/// project's name as it writes it).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn beside() -> Option<PathBuf> {
    Some(home()?.join("FFmpeg").join(EXE))
}

/// ffmpeg found beside this program: in FFmpeg, else put there by hand.
fn found_beside() -> Option<PathBuf> {
    let d = home()?;
    [d.join("FFmpeg").join(EXE), d.join(EXE)].into_iter().find(|p| p.is_file())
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

/// Downloads ffmpeg (see beside); `progress(done, total)` as it
/// goes (total 0 when not known).
#[cfg(windows)]
pub fn download_ffmpeg(progress: &dyn Fn(u64, u64)) -> anyhow::Result<PathBuf> {
    use anyhow::Context;
    use std::io::{Read, Write};
    let dest = beside().context("cannot find where ffmpeg goes")?;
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

const YTDLP: &str = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };

/// yt-dlp's folder beside this program (the service may write in it).
pub fn ytdlp_folder() -> Option<PathBuf> {
    Some(home()?.join("yt-dlp"))
}

/// Where yt-dlp goes when downloaded.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn ytdlp_home() -> Option<PathBuf> {
    Some(ytdlp_folder()?.join(YTDLP))
}

/// The yt-dlp to run.
pub fn ytdlp() -> PathBuf {
    let found = home().and_then(|d| [d.join("yt-dlp").join(YTDLP), d.join(YTDLP)].into_iter().find(|p| p.is_file()));
    found.unwrap_or_else(|| PathBuf::from(YTDLP))
}

/// Updates yt-dlp (its own -U, when it may write where it is); whether it
/// changed.
pub fn update_ytdlp() -> anyhow::Result<bool> {
    // the Android app's yt-dlp is the app's to update
    if std::env::var_os("CAST_RELAY_YTDLP_URL").is_some() {
        return Ok(false);
    }
    use anyhow::Context;
    let program = ytdlp();
    let mut cmd = std::process::Command::new(&program);
    cmd.arg("-U");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().context("running yt-dlp -U")?;
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        anyhow::bail!("yt-dlp -U: {}", text.trim());
    }
    let updated = text.contains("Updated yt-dlp to");
    if updated {
        crate::info!("yt-dlp: {}", text.lines().find(|l| l.contains("Updated yt-dlp to")).unwrap_or("updated").trim());
    } else {
        crate::debug!("yt-dlp: {}", text.lines().last().unwrap_or("").trim());
    }
    Ok(updated)
}

/// yt-dlp's Windows build (its own release), 18 MB.
#[cfg(windows)]
const YTDLP_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";

/// Downloads yt-dlp (see ytdlp_home); `progress(done, total)`.
#[cfg(windows)]
pub fn download_ytdlp(progress: &dyn Fn(u64, u64)) -> anyhow::Result<PathBuf> {
    use anyhow::Context;
    use std::io::{Read, Write};
    let dest = ytdlp_home().context("cannot find where yt-dlp goes")?;
    if let Some(d) = dest.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("cannot create {}", d.display()))?;
    }
    let agent = ureq::AgentBuilder::new().timeout_connect(std::time::Duration::from_secs(15)).build();
    let resp = agent.get(YTDLP_URL).call().context("downloading yt-dlp")?;
    let total: u64 = resp.header("Content-Length").and_then(|l| l.parse().ok()).unwrap_or(0);
    let tmp = dest.with_extension("exe.part");
    let mut file = std::fs::File::create(&tmp).with_context(|| format!("cannot write {}", tmp.display()))?;
    let mut body = resp.into_reader();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    loop {
        let n = body.read(&mut buf).context("downloading yt-dlp")?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        done += n as u64;
        progress(done, total);
    }
    drop(file);
    std::fs::rename(&tmp, &dest).with_context(|| format!("cannot write {}", dest.display()))?;
    Ok(dest)
}

/// Whether this ffmpeg's muxer takes the option (once per ffmpeg, muxer and
/// option): newer ones have options older ones refuse.
pub fn ffmpeg_has_option(ffmpeg: &std::path::Path, muxer: &str, option: &str) -> bool {
    // the Android app's FFmpeg runs inside it: asked through it
    if let Ok(bridge) = std::env::var("CAST_RELAY_FFMPEG_URL") {
        let args = serde_json::to_string(&["-hide_banner", "-h", &format!("muxer={muxer}")]).unwrap_or_default();
        let text = ureq::post(&format!("{bridge}/output")).send_string(&args).ok().and_then(|r| r.into_string().ok()).unwrap_or_default();
        return text.contains(&format!("-{option} "));
    }
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static KNOWN: OnceLock<Mutex<HashMap<(PathBuf, String, String), bool>>> = OnceLock::new();
    let key = (ffmpeg.to_path_buf(), muxer.to_string(), option.to_string());
    if let Some(has) = KNOWN.get_or_init(Default::default).lock().unwrap().get(&key) {
        return *has;
    }
    let mut cmd = std::process::Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-h", &format!("muxer={muxer}")]).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let has = cmd.output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(&format!("-{option} ")));
    KNOWN.get_or_init(Default::default).lock().unwrap().insert(key, has);
    has
}

/// ffmpeg run for its output (stdout; its errors to ours): as a program, or
/// in the Android app (CAST_RELAY_FFMPEG_URL), where FFmpeg runs inside the
/// app, as only there it reaches the phone's encoders (MediaCodec needs
/// Java). Stopped when dropped.
pub struct FfmpegRun {
    child: Option<std::process::Child>,
    out: Box<dyn std::io::Read + Send>,
}

impl FfmpegRun {
    pub fn spawn(ffmpeg: &str, args: &[String]) -> std::io::Result<FfmpegRun> {
        if let Ok(bridge) = std::env::var("CAST_RELAY_FFMPEG_URL") {
            let body = serde_json::to_string(args).unwrap_or_default();
            let resp = ureq::AgentBuilder::new()
                .timeout_connect(std::time::Duration::from_secs(5))
                .build()
                .post(&format!("{bridge}/run"))
                .send_string(&body)
                .map_err(std::io::Error::other)?;
            return Ok(FfmpegRun { child: None, out: Box::new(resp.into_reader()) });
        }
        use std::process::{Command, Stdio};
        let mut cmd = Command::new(ffmpeg_for(ffmpeg));
        cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn()?;
        let out = child.stdout.take().expect("piped");
        Ok(FfmpegRun { child: Some(child), out: Box::new(out) })
    }
}

/// The ffmpeg for config's value (see ffmpeg).
fn ffmpeg_for(set: &str) -> PathBuf {
    ffmpeg(set)
}

impl std::io::Read for FfmpegRun {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.out.read(b)
    }
}

impl Drop for FfmpegRun {
    fn drop(&mut self) {
        if let Some(c) = self.child.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
