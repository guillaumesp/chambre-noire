//! Updates of the application: what is published, and whether it can be trusted. Only the
//! application uses this; the command line and the MCP server never update anything.
//!
//! `update.json` is signed, and holds the digest of each archive: nothing is read from it
//! before its signature is checked, and nothing from an archive before its digest is.
pub mod install;
pub mod package;
pub mod source;

use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use source::Source;
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// Where a person downloads the programs.
pub const RELEASES: &str = "https://github.com/guillaumesp/chambre-noire/releases";

/// Largest `update.json`.
pub const MAX_MANIFEST: u64 = 64 << 10;
/// Largest archive.
pub const MAX_ARCHIVE: u64 = 256 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    /// No answer.
    Unreachable,
    /// There is no release yet.
    NothingPublished,
    /// Signature, size, digest or content: nothing of it is used.
    Refused,
    /// This program cannot do it, the user can.
    ByHand,
    /// Programs must be closed first.
    Busy,
    Cancelled,
    Failed,
}

/// `message` is meant for the user, in French.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub kind: Kind,
    pub message: String,
}

impl Failure {
    pub fn new(kind: Kind, message: impl Into<String>) -> Failure {
        Failure { kind, message: message.into() }
    }

    fn refused(message: impl Into<String>) -> Failure {
        Failure::new(Kind::Refused, message)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Failure {
        let full = |e: &std::io::Error| matches!(e.kind(), std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded);
        match e.downcast::<Failure>() {
            Ok(f) => f,
            Err(e) if e.chain().filter_map(|e| e.downcast_ref()).any(full) => Failure::new(Kind::Failed, "Il n’y a plus de place sur le disque."),
            Err(e) => Failure::new(Kind::Failed, format!("{e:#}")),
        }
    }
}

impl From<std::io::Error> for Failure {
    fn from(e: std::io::Error) -> Failure {
        anyhow::Error::from(e).into()
    }
}

/// Three numbers, written in one way only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Version(pub u32, pub u32, pub u32);

impl Version {
    /// That of this program.
    pub fn current() -> Version {
        env!("CARGO_PKG_VERSION").parse().expect("a version like 1.2.3 in Cargo.toml")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

impl FromStr for Version {
    type Err = String;
    fn from_str(s: &str) -> Result<Version, String> {
        let n: Vec<u32> = s.split('.').filter_map(|n| n.parse().ok()).collect();
        match n[..] {
            // Refuses signs, zeros in front and anything else beside the numbers.
            [a, b, c] if Version(a, b, c).to_string() == s => Ok(Version(a, b, c)),
            _ => Err(format!("version incorrecte : {s:?}")),
        }
    }
}

impl TryFrom<String> for Version {
    type Error = String;
    fn try_from(s: String) -> Result<Version, String> {
        s.parse()
    }
}

impl From<Version> for String {
    fn from(v: Version) -> String {
        v.to_string()
    }
}

/// Public key the announcements are signed with.
#[derive(Clone)]
pub struct Key(VerifyingKey);

impl Key {
    /// The one of the project. The other half never leaves the computer of its author.
    pub fn embedded() -> Key {
        Key::from_hex(include_str!("../update.pub")).expect("src/update.pub holds a key")
    }

    pub fn from_hex(text: &str) -> Option<Key> {
        let t = text.trim();
        if t.len() != 64 || !t.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut b = [0; 32];
        for (i, b) in b.iter_mut().enumerate() {
            *b = u8::from_str_radix(&t[2 * i..2 * i + 2], 16).ok()?;
        }
        VerifyingKey::from_bytes(&b).ok().map(Key)
    }

    pub fn verifies(&self, message: &[u8], signature: &[u8]) -> bool {
        Signature::from_slice(signature).is_ok_and(|s| self.0.verify_strict(message, &s).is_ok())
    }
}

/// One archive of the three programs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Archive {
    pub name: String,
    pub size: u64,
    /// In lower case hexadecimal.
    pub sha256: String,
}

/// What `update.json` says, for this computer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    pub version: Version,
    pub date: String,
    pub notes: String,
    /// `None`: there is no program for this computer.
    pub archive: Option<Archive>,
}

/// Name of this kind of computer in `update.json`.
pub fn platform() -> Option<&'static str> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "aarch64") => "windows-arm64",
        ("windows", "x86_64") => "windows-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("linux", "x86_64") => "linux-x64",
        ("macos", "aarch64") => "macos-arm64",
        _ => return None,
    })
}

/// Where the user replaces the application. macOS watches those that change themselves, and a
/// change inside an `.app` breaks its signature: nothing is ever written there. Whatever
/// `platform` says, a program made for macOS never replaces itself.
pub fn by_hand(platform: Option<&str>) -> bool {
    cfg!(target_os = "macos") || platform.is_some_and(|p| p.starts_with("macos-"))
}

/// Checks the signature, then reads. In this order: whoever cannot sign cannot reach the
/// parser.
pub fn read(manifest: &[u8], signature: &[u8], key: &Key, platform: Option<&str>) -> Result<Offer, Failure> {
    if !key.verifies(manifest, signature) {
        return Err(Failure::refused("L’annonce de la nouvelle version n’est pas signée par l’auteur de Chambre noire. Elle est ignorée."));
    }
    #[derive(Deserialize)]
    struct Format {
        format: u32,
    }
    #[derive(Deserialize)]
    struct Manifest {
        version: Version,
        #[serde(default)]
        date: String,
        #[serde(default)]
        notes: String,
        files: BTreeMap<String, Archive>,
    }
    let unreadable = |e: serde_json::Error| Failure::refused(format!("L’annonce de la nouvelle version est illisible : {e}"));
    let f: Format = serde_json::from_slice(manifest).map_err(unreadable)?;
    if f.format != 1 {
        return Err(Failure::new(Kind::ByHand, "Une nouvelle version existe, mais celle-ci est trop ancienne pour l’installer elle-même. Téléchargez-la depuis la page des versions."));
    }
    let mut m: Manifest = serde_json::from_slice(manifest).map_err(unreadable)?;
    let archive = platform.and_then(|p| m.files.remove(p));
    if let Some(a) = &archive {
        let plain = a.name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
        let digest = a.sha256.len() == 64 && a.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if !plain || a.name.starts_with('.') || !a.name.ends_with(".zip") || !digest {
            return Err(Failure::refused("L’annonce de la nouvelle version est incorrecte. Elle est ignorée."));
        }
        if a.size == 0 || a.size > MAX_ARCHIVE {
            return Err(Failure::refused("L’annonce de la nouvelle version donne une taille absurde. Elle est ignorée."));
        }
    }
    let clean = |s: String| s.chars().filter(|c| *c == '\n' || !c.is_control()).collect::<String>();
    Ok(Offer { version: m.version, date: clean(m.date), notes: clean(m.notes).trim().to_owned(), archive })
}

/// How this program finds and trusts its updates.
#[derive(Clone)]
pub struct Setup {
    pub source: Source,
    pub key: Key,
    pub current: Version,
    pub platform: Option<&'static str>,
    /// This program.
    pub program: PathBuf,
    /// An address was given for a trial: the programs may then be in a temporary folder.
    pub trial: bool,
}

impl Setup {
    pub fn here(program: &Path) -> Result<Setup, Failure> {
        let (source, trial) = Source::chosen()?;
        Ok(Setup { source, key: Key::embedded(), current: Version::current(), platform: platform(), program: program.to_owned(), trial })
    }

    /// Asks which version is published. `None`: not newer than this one.
    pub fn check(&self) -> Result<Option<Offer>, Failure> {
        let client = self.source.client();
        let ask = || -> Result<Offer, Failure> {
            let manifest = client.get(&self.source.manifest(), MAX_MANIFEST)?;
            let signature = client.get(&self.source.signature(), 64)?;
            read(&manifest, &signature, &self.key, self.platform)
        };
        let offer = match ask() {
            // A release published between the two requests looks the same: once more.
            Err(e) if e.kind == Kind::Refused => ask()?,
            r => r?,
        };
        Ok(Some(offer).filter(|o| o.version > self.current))
    }
}
