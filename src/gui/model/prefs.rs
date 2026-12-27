//! Preferences and folders of the application.
use crate::core::{Id, Sort};
use crate::export::{Format, Options};
use crate::params::{Look, Preset, write_atomic};
use crate::renderer::Settings;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Puts every file of the application below one folder, e.g. for tests.
pub const DIR_VARIABLE: &str = "CHAMBRE_NOIRE_DIR";

#[derive(Clone, Debug, PartialEq)]
pub struct Dirs {
    pub catalog: PathBuf,
    pub config: PathBuf,
}

impl Dirs {
    /// Usual folders of the user.
    pub fn user() -> Result<Dirs> {
        let presets = Preset::dir();
        let config = presets.parent().context("dossier de préférences introuvable")?.to_owned();
        Ok(Dirs { catalog: crate::catalog::default_dir()?, config })
    }

    pub fn below(root: &Path) -> Dirs {
        Dirs { catalog: root.join("catalogue"), config: root.join("preferences") }
    }

    pub fn presets(&self) -> PathBuf {
        self.config.join("presets")
    }
}

/// Command that connects Claude Code to this MCP server, for the user to run. Written for
/// PowerShell and the usual shells of Linux.
pub fn connection(program: &Path, dirs: &Dirs) -> String {
    let quoted = |s: String| match cfg!(windows) {
        true => format!("'{}'", s.replace('\'', "''")),
        false => format!("'{}'", s.replace('\'', "'\\''")),
    };
    // The server looks for the library in the usual place, unless told otherwise.
    let elsewhere = crate::catalog::default_dir().is_ok_and(|d| d != dirs.catalog);
    let root = dirs.catalog.parent().filter(|_| elsewhere);
    let variable = root.map(|r| format!("-e {} ", quoted(format!("{DIR_VARIABLE}={}", r.display())))).unwrap_or_default();
    format!("claude mcp add --scope user chambre-noire {variable}-- {}", quoted(program.display().to_string()))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportMode {
    #[default]
    InPlace,
    Copy,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileFormat {
    #[default]
    Jpeg,
    Tiff16,
    Png16,
    Dng,
}

impl FileFormat {
    pub const ALL: [(FileFormat, &str); 4] =
        [(Self::Jpeg, "JPEG"), (Self::Tiff16, "TIFF 16 bits"), (Self::Png16, "PNG 16 bits"), (Self::Dng, "DNG modifiable")];
}

/// Last choices made in the export window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportPrefs {
    pub format: FileFormat,
    pub quality: u8,
    pub resize: bool,
    pub long_side: u32,
    pub suffix: String,
    pub dir: Option<PathBuf>,
    pub embed_original: bool,
}

impl Default for ExportPrefs {
    fn default() -> Self {
        ExportPrefs {
            format: FileFormat::Jpeg,
            quality: 92,
            resize: false,
            long_side: 2560,
            suffix: String::new(),
            dir: None,
            embed_original: false,
        }
    }
}

impl ExportPrefs {
    /// What is still wrong with these choices, in French.
    pub fn problem(&self) -> Option<&'static str> {
        if self.dir.as_ref().is_none_or(|d| d.as_os_str().is_empty()) {
            Some("Choisissez un dossier de destination.")
        } else if self.suffix.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
            Some("Le suffixe contient un caractère interdit dans un nom de fichier.")
        } else {
            None
        }
    }

    pub fn options(&self) -> Option<Options> {
        if self.problem().is_some() {
            return None;
        }
        Some(Options {
            format: match self.format {
                FileFormat::Jpeg => Format::Jpeg,
                FileFormat::Tiff16 => Format::Tiff16,
                FileFormat::Png16 => Format::Png16,
                FileFormat::Dng => Format::Dng,
            },
            quality: self.quality,
            long_side: (self.resize && self.format != FileFormat::Dng).then_some(self.long_side),
            dir: self.dir.clone()?,
            suffix: self.suffix.clone(),
            embed_original: self.embed_original,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Starting look of photos never edited.
    pub look: Look,
    pub renderer: Settings,
    pub import_mode: ImportMode,
    pub copy_to: Option<PathBuf>,
    pub skip_duplicates: bool,
    pub export: ExportPrefs,
    /// Size of the interface, on top of the scaling of the system.
    pub zoom: f32,
    pub show_presets: bool,
    /// Groups of collections whose contents show.
    pub open_groups: BTreeSet<Id>,
    /// Order of the photos in the library.
    pub sort: Sort,
    /// Width of the thumbnails of the library, in points.
    pub thumbnails: f32,
    /// Looks for a new version of the application at start.
    pub updates: bool,
    /// DNG files whose changes by other software were already settled, with a digest of those changes.
    pub settled: BTreeMap<String, String>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            look: Look::default(),
            renderer: Settings::default(),
            import_mode: ImportMode::default(),
            copy_to: None,
            skip_duplicates: true,
            export: ExportPrefs::default(),
            zoom: 1.0,
            show_presets: true,
            open_groups: BTreeSet::new(),
            sort: Sort::default(),
            thumbnails: 180.0,
            updates: true,
            settled: BTreeMap::new(),
        }
    }
}

impl Prefs {
    fn path(dir: &Path) -> PathBuf {
        dir.join("preferences.json")
    }

    /// Also returns a message for the user if the file could not be read.
    pub fn load(dir: &Path) -> (Prefs, Option<String>) {
        let read = || -> Result<Option<Prefs>> {
            match std::fs::read(Self::path(dir)) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                r => Ok(Some(serde_json::from_slice(&r?)?)),
            }
        };
        match read() {
            Ok(p) => (p.unwrap_or_default().checked(), None),
            Err(e) => (Prefs::default(), Some(format!("Préférences illisibles, valeurs par défaut utilisées : {e:#}"))),
        }
    }

    fn checked(mut self) -> Prefs {
        self.zoom = if self.zoom.is_finite() { self.zoom.clamp(0.7, 2.0) } else { 1.0 };
        self
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        write_atomic(&Self::path(dir), |t| Ok(std::fs::write(t, serde_json::to_vec_pretty(self)?)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_round_trip_and_survive_damage() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Prefs::load(dir.path()), (Prefs::default(), None));
        let p = Prefs { look: Look::Neutral, zoom: 1.2, copy_to: Some("/é".into()), ..Default::default() };
        p.save(dir.path()).unwrap();
        assert_eq!(Prefs::load(dir.path()), (p, None));
        std::fs::write(Prefs::path(dir.path()), b"{").unwrap();
        let (p, message) = Prefs::load(dir.path());
        assert_eq!(p, Prefs::default());
        assert!(message.unwrap().contains("illisibles"));
    }

    /// The programs of a Mac are inside an application whose name has a space.
    #[test]
    fn the_connection_command_quotes_paths() {
        let program = Path::new("/Applications/Chambre noire.app/Contents/MacOS/chambre-noire-mcp");
        let usual = Dirs::user().unwrap();
        assert_eq!(connection(program, &usual), format!("claude mcp add --scope user chambre-noire -- '{}'", program.display()));
        let other = connection(program, &Dirs::below(Path::new("/Mes photos")));
        assert!(other.contains("-e 'CHAMBRE_NOIRE_DIR=/Mes photos' -- '/Applications/"), "{other}");
    }

    #[test]
    fn export_needs_a_folder_and_a_valid_suffix() {
        let mut e = ExportPrefs::default();
        assert!(e.options().is_none());
        e.dir = Some("/out".into());
        assert_eq!(e.options().unwrap().long_side, None);
        e.resize = true;
        assert_eq!(e.options().unwrap().long_side, Some(2560));
        e.format = FileFormat::Dng;
        assert_eq!(e.options().unwrap().long_side, None);
        e.suffix = "a/b".into();
        assert!(e.options().is_none());
    }
}
