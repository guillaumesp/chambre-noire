//! Content of an archive: the three programs and a few texts, nothing else.
use super::Failure;
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::Path;
use zip::{CompressionMethod, ZipArchive};

macro_rules! concat_exe {
    ($name:literal) => {
        if cfg!(windows) { concat!($name, ".exe") } else { $name }
    };
}

/// In the order they are replaced: the application comes last.
pub const PROGRAMS: [&str; 3] = [
    concat_exe!("chambre-noire-cli"),
    concat_exe!("chambre-noire-mcp"),
    concat_exe!("chambre-noire"),
];
/// The application.
pub const MAIN: &str = PROGRAMS[2];
pub const TEXTS: [&str; 3] = ["LICENSE", "README.md", "LICENCES-TIERCES.txt"];

/// Largest files once unpacked, one by one and together.
const MAX_FILE: u64 = 512 << 20;
const MAX_ALL: u64 = 1 << 30;

/// All of them, texts first, in the order they are replaced.
pub fn files() -> impl Iterator<Item = &'static str> {
    TEXTS.into_iter().chain(PROGRAMS)
}

pub fn is_program(name: &str) -> bool {
    PROGRAMS.contains(&name)
}

/// Unpacks into `to`, an empty folder. `room`: told the total size before anything is
/// written, and refuses if it does not fit.
pub fn unpack(archive: &Path, to: &Path, room: &mut dyn FnMut(u64) -> Result<(), Failure>) -> Result<(), Failure> {
    let bad = |what: &str| Failure::refused(format!("L’archive de la nouvelle version n’a pas le contenu attendu ({what}). Elle n’est pas utilisée."));
    let broken = |e: zip::result::ZipError| bad(&e.to_string());
    let mut zip = ZipArchive::new(BufReader::new(File::open(archive)?)).map_err(broken)?;
    if zip.has_duplicate_names() {
        return Err(bad("un fichier y est deux fois"));
    }
    let (mut found, mut total) = (vec![], 0);
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i).map_err(broken)?;
        // Only these very names: a path, a folder or a name to be cleaned cannot match.
        let Some(name) = files().find(|n| n.as_bytes() == f.name_raw()) else {
            return Err(bad(&format!("fichier imprévu : {}", String::from_utf8_lossy(f.name_raw()).escape_debug())));
        };
        let regular = f.unix_mode().is_none_or(|m| matches!(m & 0o170000, 0 | 0o100000));
        if !f.is_file() || f.is_symlink() || !regular {
            return Err(bad(&format!("{name} n’est pas un simple fichier")));
        }
        if f.encrypted() || !matches!(f.compression(), CompressionMethod::Stored | CompressionMethod::Deflated) {
            return Err(bad(&format!("{name} est chiffré ou compressé autrement")));
        }
        if found.contains(&name) {
            return Err(bad("un fichier y est deux fois"));
        }
        total += f.size();
        if f.size() > MAX_FILE || total > MAX_ALL {
            return Err(bad("taille absurde"));
        }
        found.push(name);
    }
    if let Some(p) = PROGRAMS.iter().find(|p| !found.contains(p)) {
        return Err(bad(&format!("il manque {p}")));
    }
    room(total)?;
    for (i, name) in found.into_iter().enumerate() {
        let mut f = zip.by_index(i).map_err(broken)?;
        let size = f.size();
        let path = to.join(name);
        let mut out = File::options().write(true).create_new(true).open(&path)?;
        // The end is read too: this is where the checksum of the file is compared.
        let (mut done, mut buffer) = (0, vec![0; 64 << 10]);
        loop {
            let n = f.read(&mut buffer).map_err(|e| bad(&format!("{name} : {e}")))?;
            if n == 0 {
                break;
            }
            done += n as u64;
            if done > size {
                break;
            }
            out.write_all(&buffer[..n])?;
        }
        if done != size || (is_program(name) && size == 0) {
            return Err(bad(&format!("taille de {name}")));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            out.set_permissions(std::fs::Permissions::from_mode(if is_program(name) { 0o755 } else { 0o644 }))?;
        }
        out.sync_all()?;
    }
    Ok(())
}
