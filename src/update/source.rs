//! Where updates come from, and the requests. They say nothing about the user: neither the
//! version in use, nor the computer, nor an identifier.
use super::{Failure, Kind, RELEASES, Version};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;
use ureq::tls::{RootCerts, TlsConfig};

/// Another place to look, for trials: the address of a folder that holds `update.json`, its
/// signature and the archives. The signature is checked all the same.
pub const VARIABLE: &str = "CHAMBRE_NOIRE_UPDATES";

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// The releases of the project.
    Project,
    /// Everything in one folder, with its address.
    Folder(String),
}

/// Host of an address without encryption, only allowed on this computer.
fn is_local(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else { return false };
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or("");
    let (host, port) = authority.split_once(':').unwrap_or((authority, "80"));
    matches!(host, "127.0.0.1" | "localhost") && port.parse::<u16>().is_ok()
}

impl Source {
    /// Also tells if it was given by [`VARIABLE`].
    pub fn chosen() -> Result<(Source, bool), Failure> {
        match std::env::var_os(VARIABLE) {
            None => Ok((Source::Project, false)),
            Some(v) => Ok((Source::folder(&v.to_string_lossy())?, true)),
        }
    }

    pub fn folder(url: &str) -> Result<Source, Failure> {
        let url = url.trim().trim_end_matches('/');
        if url.starts_with("https://") || is_local(url) {
            Ok(Source::Folder(url.to_owned()))
        } else {
            Err(Failure::new(Kind::Failed, format!("{VARIABLE} : il faut une adresse https, ou http sur cet ordinateur.")))
        }
    }

    pub fn manifest(&self) -> String {
        match self {
            Source::Project => format!("{RELEASES}/latest/download/update.json"),
            Source::Folder(f) => format!("{f}/update.json"),
        }
    }

    pub fn signature(&self) -> String {
        self.manifest() + ".sig"
    }

    /// The address of one version: a release published meanwhile cannot change the file.
    pub fn archive(&self, version: Version, name: &str) -> String {
        match self {
            Source::Project => format!("{RELEASES}/download/v{version}/{name}"),
            Source::Folder(f) => format!("{f}/{name}"),
        }
    }

    pub fn client(&self) -> Client {
        let local = matches!(self, Source::Folder(f) if is_local(f));
        let tls = TlsConfig::builder().root_certs(RootCerts::PlatformVerifier);
        #[cfg(windows)]
        let tls = tls.provider(ureq::tls::TlsProvider::NativeTls);
        // Deprecated for want of post-quantum algorithms; the other provider needs more tools
        // to be built. What is received is signed in any case.
        #[cfg(not(windows))]
        #[allow(deprecated)]
        let tls = tls.unversioned_rustls_crypto_provider(std::sync::Arc::new(rustls::crypto::ring::default_provider()));
        let mut c = ureq::Agent::config_builder()
            .https_only(!local)
            .user_agent("chambre-noire")
            .tls_config(tls.build())
            .timeout_resolve(Some(Duration::from_secs(15)))
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_per_read(Some(Duration::from_secs(60)));
        if local {
            // Nothing of a trial on this computer goes elsewhere.
            c = c.proxy(None).max_redirects(0);
        }
        Client(c.build().new_agent())
    }
}

pub struct Client(ureq::Agent);

impl Client {
    fn open(&self, url: &str) -> Result<ureq::Body, Failure> {
        match self.0.get(url).call() {
            Ok(r) if r.status().is_success() => Ok(r.into_body()),
            Ok(r) => Err(Failure::new(Kind::Unreachable, format!("Réponse inattendue du site ({}).", r.status().as_u16()))),
            Err(ureq::Error::StatusCode(404)) => Err(Failure::new(Kind::NothingPublished, "Aucune version n’est publiée pour l’instant.")),
            Err(ureq::Error::StatusCode(n)) => Err(Failure::new(Kind::Unreachable, format!("Le site des mises à jour a répondu par une erreur ({n})."))),
            Err(e) => Err(unreachable(e)),
        }
    }

    /// A small file, at most `max` bytes.
    pub fn get(&self, url: &str, max: u64) -> Result<Vec<u8>, Failure> {
        let mut b = vec![];
        self.open(url)?.into_reader().take(max + 1).read_to_end(&mut b).map_err(unreachable)?;
        if b.len() as u64 > max {
            return Err(Failure::refused("L’annonce de la nouvelle version est anormalement longue. Elle est ignorée."));
        }
        Ok(b)
    }

    /// Writes the archive to `to`, and checks it. `on` is told how many bytes came, and stops
    /// it by returning false.
    pub fn download(&self, url: &str, to: &Path, size: u64, sha256: &str, on: &mut dyn FnMut(u64) -> bool) -> Result<(), Failure> {
        let body = self.open(url)?;
        let wrong = || Failure::refused("Le fichier téléchargé n’a pas la taille annoncée. Il n’est pas utilisé.");
        if body.content_length().is_some_and(|n| n != size) {
            return Err(wrong());
        }
        let mut from = body.into_reader().take(size + 1);
        let mut file = std::fs::File::create(to)?;
        let (mut hash, mut done, mut buffer) = (Sha256::new(), 0, vec![0; 64 << 10]);
        loop {
            if !on(done) {
                return Err(Failure::new(Kind::Cancelled, "Téléchargement annulé."));
            }
            let n = match from.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(unreachable(e)),
            };
            hash.update(&buffer[..n]);
            file.write_all(&buffer[..n])?;
            done += n as u64;
        }
        if done != size {
            return Err(wrong());
        }
        if hex(&hash.finalize()) != sha256 {
            return Err(Failure::refused("Le fichier téléchargé est abîmé ou a été modifié. Il n’est pas utilisé."));
        }
        Ok(file.sync_all()?)
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unreachable(e: impl std::fmt::Display) -> Failure {
    Failure::new(Kind::Unreachable, format!("Le site des mises à jour ne répond pas. Vérifiez la connexion à Internet. (Détail : {e})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_encrypted_addresses_except_on_this_computer() {
        for ok in ["https://example.org/a/", "http://127.0.0.1:8000", "http://localhost/x", "http://127.0.0.1"] {
            assert!(Source::folder(ok).is_ok(), "{ok}");
        }
        for bad in [
            "http://example.org",
            "http://127.0.0.1.example.org/",
            "http://127.0.0.1@example.org/",
            "http://localhost:80@example.org/",
            "http://localhost:x/",
            "ftp://localhost/",
            "file:///C:/a",
            "C:\\a",
            "",
        ] {
            assert!(Source::folder(bad).unwrap_err().message.contains("https"), "{bad}");
        }
    }

    #[test]
    fn archives_come_from_the_address_of_their_version() {
        assert_eq!(Source::Project.manifest(), "https://github.com/guillaumesp/chambre-noire/releases/latest/download/update.json");
        assert_eq!(Source::Project.signature(), "https://github.com/guillaumesp/chambre-noire/releases/latest/download/update.json.sig");
        assert_eq!(Source::Project.archive(Version(1, 2, 3), "a.zip"), "https://github.com/guillaumesp/chambre-noire/releases/download/v1.2.3/a.zip");
        assert_eq!(Source::folder("https://e.org/x/").unwrap().archive(Version(1, 2, 3), "a.zip"), "https://e.org/x/a.zip");
    }
}
