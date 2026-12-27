//! A site of updates on this computer, signed with a key made for the tests, and folders of
//! programs that are only small texts.
#![allow(dead_code)]
use chambre_noire::update::package::{MAIN, PROGRAMS, TEXTS};
use chambre_noire::update::source::{Source, hex};
use chambre_noire::update::{Key, Setup, Version, platform};
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub struct Answer {
    pub status: u16,
    pub headers: Vec<String>,
    pub body: Vec<u8>,
    /// Sends the headers and half of the body, then waits for this lock.
    pub hold: Option<Arc<Mutex<()>>>,
}

#[derive(Clone)]
pub struct Site {
    pub url: String,
    pub answers: Arc<Mutex<HashMap<String, Answer>>>,
    /// First line and headers of each request.
    pub requests: Arc<Mutex<Vec<Vec<String>>>>,
}

pub fn signing() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

pub fn key() -> Key {
    Key::from_hex(&hex(signing().verifying_key().as_bytes())).unwrap()
}

pub fn newer() -> Version {
    let v = Version::current();
    Version(v.0, v.1 + 1, 0)
}

impl Site {
    pub fn new() -> Site {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}", server.local_addr().unwrap().port());
        let site = Site { url, answers: Arc::default(), requests: Arc::default() };
        let s = site.clone();
        std::thread::spawn(move || {
            for c in server.incoming().flatten() {
                let s = s.clone();
                std::thread::spawn(move || s.answer(c));
            }
        });
        site
    }

    fn answer(&self, mut c: std::net::TcpStream) {
        let lines: Vec<String> = BufReader::new(c.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
        let Some(path) = lines.first().and_then(|l| l.split(' ').nth(1)).map(str::to_owned) else { return };
        self.requests.lock().unwrap().push(lines);
        let (head, body, hold) = match self.answers.lock().unwrap().get(&path) {
            Some(a) => {
                let length = if a.headers.iter().any(|h| h.starts_with("Content-Length")) { String::new() } else { format!("Content-Length: {}\r\n", a.body.len()) };
                let more: String = a.headers.iter().map(|h| format!("{h}\r\n")).collect();
                (format!("HTTP/1.1 {} X\r\n{length}{more}Connection: close\r\n\r\n", a.status), a.body.clone(), a.hold.clone())
            }
            None => ("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(), vec![], None),
        };
        let half = if hold.is_some() { body.len() / 2 } else { body.len() };
        let _ = c.write_all(head.as_bytes()).and_then(|_| c.write_all(&body[..half])).and_then(|_| c.flush());
        if let Some(h) = hold {
            drop(h.lock());
            let _ = c.write_all(&body[half..]);
        }
    }

    pub fn put(&self, path: &str, body: impl Into<Vec<u8>>) {
        self.put_with(path, 200, &[], body.into());
    }

    pub fn put_with(&self, path: &str, status: u16, headers: &[&str], body: Vec<u8>) {
        let a = Answer { status, headers: headers.iter().map(|h| h.to_string()).collect(), body, hold: None };
        self.answers.lock().unwrap().insert(format!("/{path}"), a);
    }

    pub fn hold(&self, path: &str, lock: &Arc<Mutex<()>>) {
        self.answers.lock().unwrap().get_mut(&format!("/{path}")).unwrap().hold = Some(lock.clone());
    }

    pub fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    pub fn sign(&self, manifest: &str) {
        self.put("update.json", manifest);
        self.put("update.json.sig", signing().sign(manifest.as_bytes()).to_bytes());
    }

    /// Publishes this archive, for this computer.
    pub fn publish(&self, version: Version, archive: Vec<u8>) {
        self.sign(&manifest(version, "nouveau.zip", &archive));
        self.put("nouveau.zip", archive);
    }

    pub fn setup(&self, program: &Path) -> Setup {
        Setup { source: Source::folder(&self.url).unwrap(), key: key(), current: Version::current(), platform: platform(), program: program.to_owned(), trial: true }
    }
}

pub fn manifest(version: Version, name: &str, archive: &[u8]) -> String {
    let file = serde_json::json!({ "name": name, "size": archive.len(), "sha256": hex(&Sha256::digest(archive)) });
    let notes = "Recadrage plus rapide.\nLes vignettes des portraits sont droites.";
    serde_json::json!({ "format": 1, "version": version.to_string(), "date": "2026-12-27", "notes": notes, "files": { platform().unwrap(): file } }).to_string()
}

pub type Entries = Vec<(String, Vec<u8>, u32)>;

/// What a right archive holds: each file says whose it is.
pub fn entries(mark: &str) -> Entries {
    let of = |n: &str, mode| (n.to_owned(), format!("{mark} {n}").into_bytes(), mode);
    PROGRAMS.iter().map(|n| of(n, 0o755)).chain(TEXTS.iter().map(|n| of(n, 0o644))).collect()
}

pub fn zip(entries: &Entries) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(vec![]));
    for (name, bytes, mode) in entries {
        let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).unix_permissions(*mode);
        match name.strip_suffix('/') {
            Some(d) => z.add_directory(d, o).unwrap(),
            None if *mode == 0o777 => z.add_symlink(name.as_str(), "elsewhere", o).unwrap(),
            None => {
                z.start_file(name.as_str(), o).unwrap();
                z.write_all(bytes).unwrap();
            }
        }
    }
    z.finish().unwrap().into_inner()
}

/// Programs in use.
pub fn programs(dir: &Path, mark: &str) {
    std::fs::create_dir_all(dir).unwrap();
    for (n, b, _) in entries(mark) {
        std::fs::write(dir.join(n), b).unwrap();
    }
}

/// Whose files these are, if they all go together.
pub fn whose(dir: &Path) -> String {
    let read = |n: &str| std::fs::read_to_string(dir.join(n)).unwrap_or_else(|e| panic!("{n}: {e}"));
    let mark = read(MAIN).split(' ').next().unwrap().to_owned();
    for n in PROGRAMS.iter().chain(&TEXTS) {
        assert_eq!(read(n), format!("{mark} {n}"));
    }
    mark
}
