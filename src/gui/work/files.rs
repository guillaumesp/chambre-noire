//! File dialogs of the system, which block their thread.
use super::{Event, Out};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum Purpose {
    ImportPhotos,
    ImportFolder,
    CopyFolder,
    ExportFolder,
    /// Where backups are also copied.
    BackupFolder,
    /// The only one Claude may export to.
    AssistantFolder,
    ImportPresets,
    /// New place of a missing photo.
    Locate(crate::core::Id),
    LocateFolder,
}

/// Replaces the dialogs in tests.
pub type Picker = Box<dyn Fn(&Purpose) -> Vec<PathBuf> + Send + Sync>;

#[derive(Default)]
pub struct Files {
    pub picker: Option<Picker>,
}

impl Files {
    pub fn pick(&self, purpose: Purpose, start: Option<PathBuf>, parent: Option<&eframe::Frame>, out: &Out) {
        if let Some(p) = &self.picker {
            let paths = p(&purpose);
            return out.send(Event::Picked { purpose, paths });
        }
        let mut d = rfd::FileDialog::new();
        if let Some(p) = parent {
            d = d.set_parent(p);
        }
        if let Some(s) = start.filter(|s| s.is_dir()) {
            d = d.set_directory(s);
        }
        let raw: Vec<String> = crate::raw::EXTENSIONS.iter().flat_map(|e| [e.to_string(), e.to_uppercase()]).collect();
        d = match &purpose {
            Purpose::ImportPhotos => d.set_title("Photos à importer").add_filter("Photos RAW et DNG", &raw),
            Purpose::ImportFolder => d.set_title("Dossier de photos à importer"),
            Purpose::CopyFolder => d.set_title("Dossier où copier les photos"),
            Purpose::ExportFolder => d.set_title("Dossier d’export"),
            Purpose::BackupFolder => d.set_title("Second dossier de sauvegarde"),
            Purpose::AssistantFolder => d.set_title("Dossier où Claude peut exporter"),
            Purpose::ImportPresets => d.set_title("Importer des presets Lightroom").add_filter("Presets Lightroom", &["xmp", "XMP"]),
            Purpose::Locate(_) => d.set_title("Retrouver la photo").add_filter("Photos RAW et DNG", &raw),
            Purpose::LocateFolder => d.set_title("Dossier où chercher les photos manquantes"),
        };
        let out = out.clone();
        let _ = std::thread::Builder::new().name("dialogue".into()).spawn(move || {
            let paths = match purpose {
                Purpose::ImportPhotos | Purpose::ImportPresets => d.pick_files().unwrap_or_default(),
                Purpose::Locate(_) => d.pick_file().into_iter().collect(),
                _ => d.pick_folder().into_iter().collect(),
            };
            out.send(Event::Picked { purpose, paths });
        });
    }
}

/// Shows a file in the file manager of the system.
pub fn reveal(path: PathBuf, out: &Out) {
    let out = out.clone();
    let _ = std::thread::Builder::new().name("dossier".into()).spawn(move || {
        if let Err(e) = show(&path) {
            out.send(Event::Notice(format!("Impossible d’ouvrir le dossier : {e}")));
        }
    });
}

#[cfg(windows)]
fn show(path: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    // Without the file, Explorer would show an unrelated folder. Its exit code means nothing.
    path.metadata()?;
    std::process::Command::new("explorer.exe").raw_arg(select(path)).spawn().map(drop)
}

/// Explorer has its own way to read its command line: only the path goes between quotes.
#[cfg(windows)]
fn select(path: &Path) -> std::ffi::OsString {
    let mut a = std::ffi::OsString::from("/select,\"");
    a.push(plain(path));
    a.push("\"");
    a
}

/// Finder shows the folder with the file selected. A path from [`plain`] is absolute, and
/// cannot be taken for an option.
#[cfg(target_os = "macos")]
fn show(path: &Path) -> std::io::Result<()> {
    path.metadata()?;
    run(std::process::Command::new("/usr/bin/open").arg("-R").arg(plain(path)))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn show(path: &Path) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(path);
    dir.metadata()?;
    run(std::process::Command::new("xdg-open").arg(dir))
}

#[cfg(not(windows))]
fn run(c: &mut std::process::Command) -> std::io::Result<()> {
    let s = c.status()?;
    if s.success() { Ok(()) } else { Err(std::io::Error::other(s.to_string())) }
}

/// Absolute path, as the user knows it: without the `\\?\` prefix Windows may add.
pub fn plain(path: &Path) -> PathBuf {
    let p = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(s) if !s.starts_with("UNC\\") => s.into(),
        _ => p,
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn explorer_gets_the_path_between_quotes() {
        let a = r#"/select,"C:\Mes photos, été\catalogue.db""#;
        for p in [r"C:\Mes photos, été\catalogue.db", r"\\?\C:\Mes photos, été\catalogue.db"] {
            assert_eq!(select(Path::new(p)), a);
        }
        assert_eq!(plain(Path::new(r"\\?\UNC\nas\photos")), Path::new(r"\\?\UNC\nas\photos"));
        assert!(plain(Path::new("data")).is_absolute());
    }
}
