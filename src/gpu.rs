//! Graphics cards that convert the picture (see config: video_encoder):
//! NVIDIA's (NVENC; listed by ffmpeg, picked by number), AMD's (AMF) and
//! Intel's (Quick Sync, from its documentation: untried), these two picked
//! by their DirectX adapter; H.264 and HEVC on each. A card is offered when
//! a moment of a test picture converts on it.
//!
//! Measured on a Full HD film (see stream::video_codec_args): NVIDIA's
//! as good as the processor's at less rate, 2.5 (H.264) and 7 (HEVC) times
//! as fast. AMD's (a Radeon in a Ryzen) keeps the limit, which Matroska's
//! slots need, only with -enforce_hrd (without, its H.264's worst 2 s were
//! 9.3 Mbit/s of 5): then H.264 4.2 of 5, SSIM 0.9941, 6.8 times as fast as
//! real time; HEVC 2.45 of 3, 0.9935, 13 times.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Vendor {
    Nvidia,
    Amd,
    Intel,
    /// A phone's own encoder (Android's MediaCodec).
    Phone,
}

/// A graphics card that converts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub vendor: Vendor,
    /// Its name as the system has it ("NVIDIA GeForce RTX 3060 Ti").
    pub name: String,
    /// What config's video_encoder keeps: the name, " (2)" after it for a
    /// second card of the same name.
    pub id: String,
    /// NVIDIA's number (ffmpeg's -gpu), else the DirectX adapter's.
    pub index: u32,
}

impl Card {
    /// ffmpeg's arguments before its inputs: the device on the card (AMD's
    /// and Intel's from its DirectX adapter).
    pub fn device_args(&self) -> Vec<String> {
        let d3d = format!("d3d11va=dx:{}", self.index);
        match self.vendor {
            Vendor::Nvidia | Vendor::Phone => Vec::new(),
            Vendor::Amd => vec!["-init_hw_device".into(), d3d, "-init_hw_device".into(), "amf=gpu@dx".into()],
            Vendor::Intel => vec!["-init_hw_device".into(), d3d, "-init_hw_device".into(), "qsv=gpu@dx".into()],
        }
    }

    /// The encoder and its settings, at most `rate` bit/s; the key frames
    /// forced (forced IDR frames: they are taken so), no B-frames (no
    /// frames waited for ahead).
    pub fn codec_args(&self, hevc: bool, rate: u64) -> Vec<String> {
        let codec = if hevc { "hevc" } else { "h264" };
        let mut a: Vec<String> = match self.vendor {
            Vendor::Nvidia => vec![
                "-c:v".into(),
                format!("{codec}_nvenc"),
                "-gpu".into(),
                self.index.to_string(),
                "-preset".into(),
                "p5".into(),
                "-tune".into(),
                "ll".into(),
                "-rc".into(),
                "vbr".into(),
                "-cq".into(),
                if hevc { "25" } else { "21" }.into(),
                "-b:v".into(),
                "0".into(),
                "-forced-idr".into(),
                "1".into(),
            ],
            // its peak mode, the limit enforced (else overshot): the rate
            // aimed at two thirds of it
            Vendor::Amd => vec![
                "-c:v".into(),
                format!("{codec}_amf"),
                "-usage".into(),
                "lowlatency_high_quality".into(),
                "-rc".into(),
                "vbr_peak".into(),
                "-b:v".into(),
                (rate * 2 / 3).to_string(),
                "-enforce_hrd".into(),
                "1".into(),
                "-forced_idr".into(),
                "1".into(),
            ],
            // the rate aimed at two thirds of the limit, as AMD's
            Vendor::Phone => vec![
                "-c:v".into(),
                format!("{codec}_mediacodec"),
                // through Java: FFmpeg runs inside the app (tools::FfmpegRun)
                "-bitrate_mode".into(),
                "vbr".into(),
                "-b:v".into(),
                (rate * 2 / 3).to_string(),
            ],
            Vendor::Intel => vec![
                "-c:v".into(),
                format!("{codec}_qsv"),
                "-preset".into(),
                "medium".into(),
                "-global_quality".into(),
                "22".into(),
                "-look_ahead".into(),
                "0".into(),
                "-forced_idr".into(),
                "1".into(),
            ],
        };
        a.extend(["-bf".into(), "0".into()]);
        a
    }
}

/// The cards that convert with this ffmpeg (once per ffmpeg).
pub fn cards(ffmpeg: &Path) -> Vec<Card> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static FOUND: OnceLock<Mutex<HashMap<PathBuf, Vec<Card>>>> = OnceLock::new();
    if let Some(found) = FOUND.get_or_init(Default::default).lock().unwrap().get(ffmpeg) {
        return found.clone();
    }
    let mut cards = Vec::new();
    for (index, name) in nvidia(ffmpeg) {
        cards.push(Card { vendor: Vendor::Nvidia, name, id: String::new(), index });
    }
    for (vendor, index, name) in adapters() {
        cards.push(Card { vendor, name, id: String::new(), index });
    }
    if cfg!(target_os = "android") {
        cards.push(Card { vendor: Vendor::Phone, name: "MediaCodec".into(), id: String::new(), index: 0 });
    }
    cards.retain(|c| works(ffmpeg, c));
    // ids: the name, a number after a second of the same
    let mut seen: HashMap<String, u32> = HashMap::new();
    for c in &mut cards {
        let n = seen.entry(c.name.clone()).or_insert(0);
        *n += 1;
        c.id = if *n == 1 { c.name.clone() } else { format!("{} ({n})", c.name) };
    }
    FOUND.get_or_init(Default::default).lock().unwrap().insert(ffmpeg.to_path_buf(), cards.clone());
    cards
}

/// The card config's video_encoder names ("gpu", as first written: the
/// first NVIDIA one).
pub fn find(ffmpeg: &Path, id: &str) -> Option<Card> {
    let cards = cards(ffmpeg);
    if id == "gpu" {
        return cards.into_iter().find(|c| c.vendor == Vendor::Nvidia);
    }
    cards.into_iter().find(|c| c.id == id)
}

/// A moment of a test picture converted on the card (HEVC; Intel's H.264).
fn works(ffmpeg: &Path, card: &Card) -> bool {
    let hevc = card.vendor != Vendor::Intel;
    // in the Android app FFmpeg runs inside it (see tools::FfmpegRun)
    if let Ok(bridge) = std::env::var("CAST_RELAY_FFMPEG_URL") {
        let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error"].map(String::from).to_vec();
        args.extend(card.device_args());
        args.extend(["-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30", "-t", "0.5"].map(String::from));
        args.extend(card.codec_args(hevc, 4_000_000));
        args.extend(["-pix_fmt", "yuv420p", "-f", "null", "-"].map(String::from));
        let resp = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .post(&format!("{bridge}/check"))
            .send_string(&serde_json::to_string(&args).unwrap_or_default());
        return resp.ok().and_then(|r| r.into_string().ok()).is_some_and(|t| t.trim() == "ok");
    }
    let mut cmd = std::process::Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error"])
        .args(card.device_args())
        .args(["-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30", "-t", "0.5"])
        .args(card.codec_args(hevc, 4_000_000))
        .args(["-pix_fmt", "yuv420p", "-f", "null", "-"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    hide(&mut cmd);
    // a driver that hangs: the card left out after 10 s
    let Ok(mut child) = cmd.spawn() else { return false };
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if start.elapsed() < std::time::Duration::from_secs(10) => std::thread::sleep(std::time::Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// NVIDIA's cards as ffmpeg numbers them ("[ GPU #0 - < NVIDIA GeForce
/// RTX 3060 Ti > has Compute SM 8.6 ]").
fn nvidia(ffmpeg: &Path) -> Vec<(u32, String)> {
    let mut cmd = std::process::Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-f", "lavfi", "-i", "nullsrc=s=256x256", "-t", "0.1", "-c:v", "h264_nvenc", "-gpu", "list", "-f", "null", "-"])
        .stdin(std::process::Stdio::null());
    hide(&mut cmd);
    // (its listing ends at once; a hanging one is left as no card)
    let Ok(child) = cmd.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).spawn() else { return Vec::new() };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(std::time::Duration::from_secs(10)) {
        Ok(Ok(out)) => parse_nvidia(&String::from_utf8_lossy(&out.stderr)),
        _ => Vec::new(),
    }
}

fn parse_nvidia(text: &str) -> Vec<(u32, String)> {
    text.lines()
        .filter_map(|l| {
            let n = l.split("GPU #").nth(1)?;
            let index = n.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
            let name = n.split('<').nth(1)?.split('>').next()?.trim().to_string();
            Some((index, name))
        })
        .collect()
}

fn hide(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// AMD's and Intel's DirectX adapters, by their numbers.
#[cfg(windows)]
fn adapters() -> Vec<(Vendor, u32, String)> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
    let mut found = Vec::new();
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { return found };
    for i in 0.. {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(i) }) else { break };
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else { continue };
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        let vendor = match desc.VendorId {
            0x1002 => Vendor::Amd,
            0x8086 => Vendor::Intel,
            _ => continue,
        };
        let len = desc.Description.iter().position(|c| *c == 0).unwrap_or(desc.Description.len());
        found.push((vendor, i, String::from_utf16_lossy(&desc.Description[..len]).trim().to_string()));
    }
    found
}

#[cfg(not(windows))]
fn adapters() -> Vec<(Vendor, u32, String)> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_list() {
        let text = "[h264_nvenc @ 0000027449866bc0] [ GPU #0 - < NVIDIA GeForce RTX 3060 Ti > has Compute SM 8.6 ]\n[h264_nvenc @ 01] [ GPU #1 - < NVIDIA GeForce GTX 1080 > has Compute SM 6.1 ]\nother";
        assert_eq!(parse_nvidia(text), vec![(0, "NVIDIA GeForce RTX 3060 Ti".to_string()), (1, "NVIDIA GeForce GTX 1080".to_string())]);
    }

    #[test]
    fn amd() {
        let amd = Card { vendor: Vendor::Amd, name: "AMD Radeon(TM) Graphics".into(), id: String::new(), index: 1 };
        assert!(amd.codec_args(false, 5_000_000).join(" ").contains("-enforce_hrd 1"));
        assert_eq!(amd.device_args().join(" "), "-init_hw_device d3d11va=dx:1 -init_hw_device amf=gpu@dx");
        assert!(amd.codec_args(true, 3_000_000).join(" ").contains("-c:v hevc_amf -usage lowlatency_high_quality -rc vbr_peak -b:v 2000000"));
    }
}
