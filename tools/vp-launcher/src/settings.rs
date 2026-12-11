//! Persistent launcher settings (JSON under %APPDATA%\VpLauncher).
//!
//! NOTE: `install_root` is the root of the *Larp package* (the folder holding
//! `series-s.cmd`, `bin\`, `options.ini`, ...) — NOT the `game_dir` that
//! `options.ini` / `game-dir.txt` point at.

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Update channel. `nightly` tracks GitHub *pre-releases* (the AMD/test and
/// experimental drops); `stable` tracks the release marked "Latest".
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stable,
    Nightly,
}

impl Default for Channel {
    fn default() -> Self {
        Self::Stable
    }
}

/// UI language.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Tr,
    En,
}

impl Default for Lang {
    fn default() -> Self {
        Self::Tr
    }
}

fn default_repo() -> String {
    "gamingwithhomie/larp".to_string()
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Settings {
    /// Root of the Larp package (install kökü).
    #[serde(default)]
    pub install_root: String,
    /// GitHub repository as `owner/repo`.
    #[serde(default = "default_repo")]
    pub repo: String,
    #[serde(default)]
    pub channel: Channel,
    #[serde(default)]
    pub lang: Lang,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            install_root: String::new(),
            repo: default_repo(),
            channel: Channel::default(),
            lang: Lang::default(),
        }
    }
}

impl Settings {
    /// `%APPDATA%\VpLauncher\settings.json`, falling back to a file next to
    /// the executable when APPDATA is unavailable.
    pub fn config_path() -> PathBuf {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("VpLauncher").join("settings.json");
        }
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        exe_dir.join("vp-launcher.settings.json")
    }

    /// Load settings; missing/corrupt files fall back to defaults.
    pub fn load() -> Self {
        let path = Self::config_path();
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).context("could not create settings dir")?;
        }
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(&path, json).with_context(|| format!("could not write {}", path.display()))?;
        Ok(())
    }

    /// True when `repo` looks like `owner/repo`.
    pub fn repo_valid(&self) -> bool {
        let r = self.repo.trim();
        let parts: Vec<&str> = r.split('/').collect();
        parts.len() == 2
            && !parts[0].is_empty()
            && !parts[1].is_empty()
            && !r.contains(char::is_whitespace)
    }
}
