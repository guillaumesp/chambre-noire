//! What the assistant may do. Set from the application or the command line, never by a
//! tool of the MCP server. Kept apart from the preferences of the interface.
use crate::params::{Preset, write_atomic};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Assistant {
    /// Without it the MCP server refuses everything, and reads nothing of the library.
    pub enabled: bool,
    /// Lets images leave this computer. False: settings and measures only.
    pub previews: bool,
    /// The only folder it may export to; `None`: no export.
    pub export_folder: Option<PathBuf>,
    /// Confidence, 0 to 1, below which a change waits for the user's answer.
    pub threshold: f32,
}

impl Default for Assistant {
    fn default() -> Self {
        Assistant { enabled: false, previews: false, export_folder: None, threshold: 0.5 }
    }
}

impl Assistant {
    fn file(config: &Path) -> PathBuf {
        config.join("assistant.json")
    }

    /// What the MCP server checks before anything else. An unreadable file allows nothing.
    pub fn is_enabled(config: &Path) -> bool {
        Self::load(config).is_ok_and(|a| a.enabled)
    }

    /// An unreadable file is an error, rather than permissions nobody chose.
    pub fn load(config: &Path) -> Result<Assistant> {
        read(&Self::file(config))
    }

    pub fn save(&self, config: &Path) -> Result<()> {
        write(&Self::file(config), self)
    }
}

/// Where else each backup of the catalogue goes. Out of the catalogue: it must be known when
/// the catalogue is lost.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Backups {
    pub second_folder: Option<PathBuf>,
}

impl Backups {
    fn file(config: &Path) -> PathBuf {
        config.join("backups.json")
    }

    pub fn load(config: &Path) -> Result<Backups> {
        read(&Self::file(config))
    }

    pub fn save(&self, config: &Path) -> Result<()> {
        write(&Self::file(config), self)
    }
}

fn read<T: Default + serde::de::DeserializeOwned>(p: &Path) -> Result<T> {
    match std::fs::read(p) {
        Ok(b) => serde_json::from_slice(&b).with_context(|| format!("{} illisible", p.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e).with_context(|| format!("lecture de {}", p.display())),
    }
}

fn write(p: &Path, v: &impl Serialize) -> Result<()> {
    std::fs::create_dir_all(p.parent().unwrap())?;
    write_atomic(p, |t| Ok(std::fs::write(t, serde_json::to_vec_pretty(v)?)?))
}

/// Folder of the preferences and presets that go with a catalogue: the usual one for the
/// catalogue of the user, `preferences` beside any other.
pub fn config_dir(catalog: &Path) -> PathBuf {
    let presets = Preset::dir();
    match presets.parent() {
        Some(p) if crate::catalog::default_dir().is_ok_and(|d| d == catalog) => p.to_owned(),
        _ => catalog.parent().unwrap_or(catalog).join("preferences"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The catalogue is moved, listed and replaced as a whole: nothing else lives in its folder.
    #[test]
    fn the_catalogue_and_the_preferences_never_share_a_folder() {
        let catalog = crate::catalog::default_dir().unwrap();
        let config = config_dir(&catalog);
        assert!(!config.starts_with(&catalog) && !catalog.starts_with(&config), "{catalog:?} {config:?}");
        assert_eq!(Some(config.as_path()), Preset::dir().parent());
        if cfg!(target_os = "macos") {
            assert!(config.ends_with("Library/Application Support/chambre-noire/preferences") && catalog.with_file_name("preferences") == config);
        }
    }
}
