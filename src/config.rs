//! config.json – the settings.
//!
//! Windows: %APPDATA%\cast-relay\config.json, Linux: ~/.config/cast-relay/config.json
//! (as Episodist keeps its). Options on the command line override them.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The device (TV) to play on: its IP address, UDN, a part of its name,
    /// or its description's URL. (A DLNA renderer.)
    #[serde(alias = "renderer")]
    pub device: String,
    /// The device's resolution, by its height (a 16:9 screen: 1080 is
    /// 1920x1080): the video is fitted in it, its aspect kept, never
    /// enlarged.
    pub max_height: u32,
    /// The highest quality to download, as YouTube names it (its shorter
    /// side), even below max_height (less to download: sent as it is).
    /// Above max_height YouTube's VP9 and AV1, scaled down, have more
    /// detail than its H.264.
    pub source_height: u32,
    /// The original audio track first and the default one (YouTube adds
    /// automatic dubs to many videos); else the first of
    /// preferred_audio_languages the video has.
    pub prefer_original_audio: bool,
    /// Audio tracks to add in these languages, when the video has them
    /// ("cs", "en"; ISO 639-1 or 639-2): the renderer can switch to them.
    #[serde(alias = "audio_languages")]
    pub preferred_audio_languages: Vec<String>,
    /// Subtitle languages wanted, in order ("cs", "en"): the first the
    /// video has is shown (its own subtitles, else YouTube's automatic
    /// ones, else their translation); none when empty. The phone's choice
    /// overrides it.
    pub preferred_subtitle_languages: Vec<String>,
    /// YouTube's automatic subtitles (recognized speech) when no wanted
    /// language has the video's own: often wrong, with sound notes
    /// ("[music]"). A phone can still choose them.
    pub automatic_subtitles: bool,
    /// The devices casts are received for, each its own screen in the
    /// apps: their UDNs (or addresses); not given: every device found.
    pub devices: Option<Vec<String>>,
    /// This Cast Relay's label, after "Cast Relay" in a device's name while
    /// another Cast Relay offers the same device; empty: this computer's
    /// (or phone's) name.
    pub label: String,
    /// The stream's container: "mpegts", or "matroska" with all the wanted
    /// subtitles in it, chosen and switched off on the TV's remote
    /// (Samsung TVs show no subtitle files of what is cast to them).
    pub container: String,
    /// The picture's codec: "h264" (any device), or "hevc" (H.265: about
    /// half the bits for the same picture; newer devices, 4K ones).
    pub video_codec: String,
    /// The sound's codec: "ac3" (Dolby Digital: any TV, passed on to an
    /// amplifier as it is), or "aac" (devices without AC-3).
    pub audio_codec: String,
    /// What converts the picture: "cpu", or a graphics card by its name
    /// (see gpu: NVIDIA's, AMD's, Intel's untried); the processor
    /// when it doesn't convert.
    pub video_encoder: String,
    /// The stream's rate at most, Mbit/s (a weak Wi-Fi); 0: as the video
    /// needs (see stream::rate).
    pub max_rate_mbps: u32,
    /// The processor's encoder's speed (x264's and x265's preset): empty,
    /// the default (medium for H.264, fast for HEVC); faster ones (fast,
    /// veryfast, superfast…) for a slow processor, a phone's say, at a
    /// slightly worse picture for the same data.
    pub encoder_preset: String,
    /// Subtitles burnt into the picture; else given to the renderer as a
    /// file (Samsung TVs show one, switched on and off on their remote).
    pub burn_in_subtitles: bool,
    /// The apps' volume sets the device's (and the device's is shown in
    /// them); off, the default: the device's volume left alone (one kept
    /// fixed, an amplifier turned instead), the apps' slider moving nothing.
    pub volume_control: bool,
    /// The height of burnt in letters, in percent of the picture's; 0: the
    /// default (7.6).
    pub burn_in_text_size: f64,
    /// The HTTP port (DIAL and the streams).
    pub port: u16,
    /// ffmpeg to run: empty (the default), the one in FFmpeg beside Cast
    /// Relay, else the PATH's; "ffmpeg" the PATH's; else the file given.
    pub ffmpeg: String,
    /// What the log has: "error", "info" (what happens) or "debug" (what
    /// goes on all the time too).
    pub log_level: String,
    /// The clients allowed: IP addresses and CIDR ranges ("192.168.1.0/24";
    /// all: "0.0.0.0/0", "::/0"). Empty: those of local networks (private,
    /// shared and link-local addresses, this computer), not the internet's.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub allowed_ips: Vec<String>,
    /// Serve only on these networks (a laptop at home, not in a café), told
    /// by their routers (the default gateway's MAC address): on others Cast
    /// Relay doesn't announce itself nor answer. Networks without a router
    /// (VPNs, virtual ones) are served still. Not given: all networks;
    /// empty: none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_networks: Option<Vec<AllowedNetwork>>,
    /// The window's language: "cs", "en"; empty (the default): as Windows
    /// is set.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub language: String,
}

/// A network allowed: its router's MAC address, and a name to show (a
/// plain string: the router alone).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "NetworkForm")]
pub struct AllowedNetwork {
    pub router: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub name: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum NetworkForm {
    Router(String),
    Full {
        router: String,
        #[serde(default)]
        name: String,
    },
}

impl From<NetworkForm> for AllowedNetwork {
    fn from(f: NetworkForm) -> Self {
        let (router, name) = match f {
            NetworkForm::Router(r) => (r, String::new()),
            NetworkForm::Full { router, name } => (router, name),
        };
        AllowedNetwork { router: crate::netid::normal_mac(&router).unwrap_or(router), name }
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            device: String::new(),
            max_height: 1080,
            source_height: 1440,
            prefer_original_audio: true,
            preferred_audio_languages: Vec::new(),
            preferred_subtitle_languages: Vec::new(),
            automatic_subtitles: false,
            devices: None,
            label: String::new(),
            container: "mpegts".into(),
            video_codec: "h264".into(),
            audio_codec: "ac3".into(),
            video_encoder: "cpu".into(),
            max_rate_mbps: 0,
            encoder_preset: String::new(),
            burn_in_subtitles: false,
            volume_control: false,
            burn_in_text_size: 0.0,
            port: 18100,
            ffmpeg: String::new(),
            log_level: "info".into(),
            allowed_ips: Vec::new(),
            allowed_networks: None,
            language: String::new(),
        }
    }
}

/// Cast Relay's folder of settings: %APPDATA%\cast-relay (~/.config/cast-relay);
/// the folder of its old name, castrelay, is moved there (phones stay paired).
pub fn dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    };
    let base = base.unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("cast-relay");
    let old = base.join("castrelay");
    if !dir.exists() && old.is_dir() {
        let _ = std::fs::rename(&old, &dir);
    }
    dir
}

/// state.json (what a receiver keeps across runs) beside the config.
pub fn state_path(config: &Path) -> PathBuf {
    config.parent().map(|d| d.join("state.json")).unwrap_or_else(|| dir().join("state.json"))
}

impl Config {
    pub fn default_path() -> PathBuf {
        dir().join("config.json")
    }

    /// Loads the config; a missing file is written with the defaults, to
    /// be edited.
    pub fn load(path: &Path) -> Result<Config> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).with_context(|| format!("invalid {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let c = Config::default();
                if let Err(e) = c.save(path) {
                    crate::error!("{e:#}");
                }
                Ok(c)
            }
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?).with_context(|| format!("cannot write {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("cannot write {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_written_with_defaults() {
        let dir = std::env::temp_dir().join(format!("cast-relay-test-{}", std::process::id()));
        let path = dir.join("config.json");
        let c = Config::load(&path).unwrap();
        assert_eq!(c, Config::default());
        assert!(path.exists());
        std::fs::write(&path, r#"{"renderer": "192.168.1.13", "audio_languages": ["cs", "en"]}"#).unwrap();
        let c = Config::load(&path).unwrap();
        assert_eq!(c.device, "192.168.1.13"); // the old name taken
        assert_eq!(c.preferred_audio_languages, ["cs", "en"]); // the old name taken
        assert!(c.prefer_original_audio);
        assert_eq!(c.max_height, 1080); // the rest default
        std::fs::remove_dir_all(dir).unwrap();
    }
}
