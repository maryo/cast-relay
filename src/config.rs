//! config.json – the settings.
//!
//! Windows: %APPDATA%\castrelay\config.json, Linux: ~/.config/castrelay/config.json
//! (as Episodist keeps its). Options on the command line override them.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The renderer (TV) to play on: its IP address, UDN, a part of its
    /// name, or its description's URL.
    pub renderer: String,
    /// The name phones show; when not given (or empty): the renderer's with
    /// the quality after it ("[TV]Samsung LED55 (Full HD)").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The height of the video on the renderer: a higher source is scaled
    /// down to it.
    pub max_height: u32,
    /// The highest source to take: above max_height YouTube's VP9 and AV1,
    /// scaled down, have more detail than its H.264.
    pub source_height: u32,
    /// Audio tracks to add in these languages after the original one, when
    /// the video has them ("cs", "en").
    pub audio_languages: Vec<String>,
    /// The HTTP port (DIAL and the streams).
    pub port: u16,
    /// ffmpeg to run.
    pub ffmpeg: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            renderer: String::new(),
            name: None,
            max_height: 1080,
            source_height: 1440,
            audio_languages: Vec::new(),
            port: 18100,
            ffmpeg: "ffmpeg".into(),
        }
    }
}

/// castrelay's folder of settings: %APPDATA%\castrelay (~/.config/castrelay).
pub fn dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    };
    base.unwrap_or_else(|| PathBuf::from(".")).join("castrelay")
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
                    eprintln!("{e:#}");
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
        let dir = std::env::temp_dir().join(format!("castrelay-test-{}", std::process::id()));
        let path = dir.join("config.json");
        let c = Config::load(&path).unwrap();
        assert_eq!(c, Config::default());
        assert!(path.exists());
        std::fs::write(&path, r#"{"renderer": "192.168.1.13", "audio_languages": ["cs", "en"]}"#).unwrap();
        let c = Config::load(&path).unwrap();
        assert_eq!(c.renderer, "192.168.1.13");
        assert_eq!(c.audio_languages, ["cs", "en"]);
        assert_eq!(c.max_height, 1080); // the rest default
        std::fs::remove_dir_all(dir).unwrap();
    }
}
