//! Updates: what is refused, what a request says, and the replacement of the programs, cut
//! at any point. The site is on this computer, and signs with a key made here.
//!
//! Not named after updates: Windows asks for the rights of an administrator before it starts
//! a program whose name says so.
#![cfg(feature = "gui")]
#[path = "common/releases.rs"]
mod releases;
#[path = "common/v4.rs"]
mod v4;
use chambre_noire::catalog;
use chambre_noire::migrate;
use chambre_noire::update::install::*;
use chambre_noire::update::package::{MAIN, PROGRAMS, unpack};
use chambre_noire::update::source::Source;
use chambre_noire::update::{Failure, Key, Kind, MAX_ARCHIVE, Setup, Version, by_hand, platform, read};
use releases::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const V1: Version = Version(1, 0, 0);

struct Lab {
    dir: tempfile::TempDir,
}

impl Lab {
    fn new() -> Lab {
        let l = Lab { dir: tempfile::tempdir().unwrap() };
        programs(&l.app(), "old");
        l
    }
    fn app(&self) -> PathBuf {
        self.dir.path().join("app")
    }
    fn folder(&self) -> Folder {
        Folder(self.app())
    }
    fn catalog(&self) -> PathBuf {
        self.dir.path().join("data/catalogue")
    }
    fn staged(&self) {
        let site = Site::new();
        site.publish(newer(), zip(&entries("new")));
        drop(stage(&site.setup(&self.app().join(MAIN)), &self.folder(), &mut |_, _| true).unwrap());
    }
    /// As the closing application leaves it: the previous programs are kept, the journal is
    /// written, and nothing is replaced.
    fn ready(&self) {
        self.staged();
        let to = self.app().join(PREVIOUS);
        programs(&to, "old");
        let files: Vec<String> = entries("").into_iter().map(|e| e.0).collect();
        let about = Previous { format: 1, version: V1, catalog_version: version(&self.catalog()), files };
        fs::write(to.join("version.json"), serde_json::to_vec(&about).unwrap()).unwrap();
        self.write(&self.journal(State::Ready));
    }
    fn journal(&self, state: State) -> Journal {
        let catalog = self.catalog();
        Journal { format: 1, state, from: V1, to: newer(), catalog_version: version(&catalog), catalog, args: vec!["--data-dir".into(), "é".into()], tries: 0, asked: false, reason: None, added: vec![], begun: false }
    }
    fn write(&self, j: &Journal) {
        fs::create_dir_all(self.app().join(WORK)).unwrap();
        fs::write(self.app().join(WORK).join("journal.json"), serde_json::to_vec(j).unwrap()).unwrap();
    }
    fn message(&self) -> Option<Message> {
        serde_json::from_slice(&fs::read(self.app().join(WORK).join("message.json")).ok()?).ok()
    }
    /// Nothing is under way any more.
    fn assert_settled(&self) {
        let left: Vec<_> = fs::read_dir(self.app().join(WORK)).unwrap().map(|e| e.unwrap().file_name()).filter(|n| n != "verrou" && n != "message.json").collect();
        assert!(left.is_empty(), "{left:?}");
    }
}

fn version(catalog: &Path) -> Option<i64> {
    let f = catalog::file(catalog);
    f.exists().then(|| rusqlite::Connection::open(f).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap())
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap().flatten() {
        let to = to.join(e.file_name());
        if e.path().is_dir() { copy_tree(&e.path(), &to) } else { fs::copy(e.path(), to).map(drop).unwrap() }
    }
}

/// How a program behaves, as soon as it is asked.
struct Fake {
    steps: Box<dyn FnMut() -> Option<String>>,
    killed: std::rc::Rc<std::cell::Cell<bool>>,
}

impl Running for Fake {
    fn ended(&mut self) -> Option<String> {
        (self.steps)()
    }
    fn kill(&mut self) {
        self.killed.set(true);
    }
}

fn fake(steps: impl FnMut() -> Option<String> + 'static) -> Box<dyn Running> {
    Box::new(Fake { steps: Box::new(steps), killed: Default::default() })
}

/// The new version works if `works`; the old one always does. Returns what was started.
fn act(l: &Lab, works: bool, on: &mut dyn FnMut(Step) -> anyhow::Result<()>) -> (anyhow::Result<()>, Vec<String>) {
    let mut started = vec![];
    let app = l.app();
    let mut launch = |p: &Path, args: &[String]| {
        assert_eq!((p, args), (app.join(MAIN).as_path(), &["--data-dir".to_owned(), "é".into()][..]));
        let who = whose(&app);
        started.push(who.clone());
        let trial = app.join(WORK).join("essai");
        Ok(fake(move || {
            if who == "new" && works {
                fs::remove_file(&trial).unwrap();
            }
            Some("exit code: 3".into())
        }))
    };
    let r = Actor { folder: l.folder(), closing: Duration::ZERO, patience: Duration::ZERO, ask: &mut |_| false, launch: &mut launch, on }.act();
    (r, started)
}

fn quiet(_: Step) -> anyhow::Result<()> {
    Ok(())
}

// ---------------------------------------------------------------- announcement

#[test]
fn versions_are_three_plain_numbers() {
    let v = |s: &str| s.parse::<Version>();
    assert!(v("0.3.0").unwrap() < v("0.10.0").unwrap() && v("1.0.0").unwrap() > v("0.99.99").unwrap());
    for bad in ["", "1", "1.2", "1.2.3.4", "1.2.x", "v1.2.3", "01.2.3", "1.2.+3", "1.2.3-beta", "1.2.3 ", "1.2.99999999999"] {
        assert!(v(bad).is_err(), "{bad}");
    }
    assert_eq!(Version::current().to_string(), env!("CARGO_PKG_VERSION"));
}

#[test]
fn only_a_signed_announcement_is_read() {
    use ed25519_dalek::Signer;
    let m = manifest(newer(), "a.zip", b"abc");
    let s = signing().sign(m.as_bytes()).to_bytes();
    let refused = |m: &[u8], s: &[u8], k: &Key| read(m, s, k, Some("x")).unwrap_err();
    assert_eq!(read(m.as_bytes(), &s, &key(), Some("x")).unwrap().version, newer());
    let mut other = m.clone().into_bytes();
    other[10] ^= 1;
    // Not even parsed: an unsigned text that is no announcement gets the same answer.
    for (m, s, k) in [(&other[..], &s[..], key()), (m.as_bytes(), &s[..63], key()), (m.as_bytes(), &[0; 64], key()), (m.as_bytes(), &[], key()), (m.as_bytes(), &s, Key::embedded()), (b"{", &s, key())] {
        let e = refused(m, s, &k);
        assert!(e.kind == Kind::Refused && e.message.contains("n’est pas signée"), "{e}");
    }
    assert!(Key::from_hex("12").is_none() && Key::from_hex(&"g".repeat(64)).is_none());
}

#[test]
fn a_signed_announcement_must_still_make_sense() {
    use ed25519_dalek::Signer;
    let good = manifest(newer(), "a.zip", b"abc");
    let read = |m: &str| read(m.as_bytes(), &signing().sign(m.as_bytes()).to_bytes(), &key(), chambre_noire::update::platform());
    let o = read(&good).unwrap();
    assert!(o.archive.unwrap().size == 3 && o.notes.starts_with("Recadrage") && o.date == "2026-12-27");
    let digest = good.split("\"sha256\":\"").nth(1).unwrap()[..64].to_owned();
    for (from, to) in [
        ("a.zip", "../a.zip"),
        ("a.zip", "x/a.zip"),
        ("a.zip", "x\\\\a.zip"),
        ("a.zip", "a.zip?x=.zip"),
        ("a.zip", ".zip"),
        ("a.zip", "a.exe"),
        ("\"size\":3", "\"size\":0"),
        ("\"size\":3", &format!("\"size\":{}", MAX_ARCHIVE + 1)),
        ("\"size\":3", "\"size\":-3"),
        (digest.as_str(), &digest[1..]),
        (digest.as_str(), &digest.to_uppercase()),
        (&newer().to_string(), "1.0"),
        ("\"files\"", "\"file\""),
    ] {
        let m = good.replace(from, to);
        assert!(m != good, "{from}");
        assert_eq!(read(&m).unwrap_err().kind, Kind::Refused, "{to}");
    }
    // Of another time: whatever else it holds.
    let e = read(r#"{"format":2,"version":[9]}"#).unwrap_err();
    assert!(e.kind == Kind::ByHand && e.message.contains("Téléchargez-la"), "{e}");
    let other = good.replace(chambre_noire::update::platform().unwrap(), "amiga");
    assert!(read(&other).unwrap().archive.is_none());
    assert!(!read(&good.replace("Recadrage", "\\u001b[2J\\u0000")).unwrap().notes.contains(['\u{1b}', '\0']));
}

#[test]
fn a_check_says_nothing_about_the_user() {
    let site = Site::new();
    let setup = site.setup(Path::new("app"));
    assert_eq!(setup.check().unwrap_err().kind, Kind::NothingPublished);
    site.requests.lock().unwrap().clear();
    site.publish(newer(), zip(&entries("new")));
    assert_eq!(setup.check().unwrap().unwrap().version, newer());
    let requests = site.requests.lock().unwrap().clone();
    assert_eq!(requests.iter().map(|r| r[0].as_str()).collect::<Vec<_>>(), ["GET /update.json HTTP/1.1", "GET /update.json.sig HTTP/1.1"]);
    for r in requests {
        let mut names: Vec<String> = r[1..].iter().map(|h| h.split(':').next().unwrap().to_lowercase()).collect();
        names.sort();
        names.retain(|n| n != "connection");
        assert_eq!(names, ["accept", "host", "user-agent"], "{r:?}");
        assert!(r.iter().any(|h| h.eq_ignore_ascii_case("user-agent: chambre-noire")), "{r:?}");
    }
    // The same and older ones are not updates.
    for v in [Version::current(), Version(0, 0, 9)] {
        site.publish(v, zip(&entries("new")));
        assert_eq!(setup.check(), Ok(None));
    }
}

#[test]
fn a_site_that_misbehaves_is_only_an_error() {
    let site = Site::new();
    let setup = site.setup(Path::new("app"));
    site.publish(newer(), b"x".to_vec());
    site.put("update.json.sig", [1; 64]);
    assert_eq!(setup.check().unwrap_err().kind, Kind::Refused);
    site.put("update.json.sig", vec![1; 65]);
    assert!(setup.check().unwrap_err().message.contains("longue"));
    site.put("update.json", vec![b' '; (64 << 10) + 1]);
    assert!(setup.check().unwrap_err().message.contains("longue"));
    site.put_with("update.json", 500, &[], vec![]);
    assert!(setup.check().unwrap_err().message.contains("(500)"));
    // A trial on this computer is not sent elsewhere.
    site.put_with("update.json", 302, &["Location: http://localhost:9/"], vec![]);
    assert_eq!(setup.check().unwrap_err().kind, Kind::Unreachable);
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let nobody = Setup { source: Source::folder(&format!("http://127.0.0.1:{free}")).unwrap(), ..setup };
    let e = nobody.check().unwrap_err();
    assert!(e.kind == Kind::Unreachable && e.message.contains("connexion à Internet"), "{e}");
}

// ---------------------------------------------------------------- download

fn try_stage(l: &Lab, site: &Site) -> Failure {
    let e = stage(&site.setup(&l.app().join(MAIN)), &l.folder(), &mut |_, _| true).err().expect("refused");
    assert_eq!(whose(&l.app()), "old");
    if l.app().join(WORK).exists() {
        l.assert_settled();
    }
    e
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn a_right_archive_is_unpacked_beside_the_programs() {
    let l = Lab::new();
    let site = Site::new();
    site.publish(newer(), zip(&entries("new")));
    let mut seen = vec![];
    let s = stage(&site.setup(&l.app().join(MAIN)), &l.folder(), &mut |n, all| {
        seen.push((n, all));
        true
    })
    .unwrap();
    assert!(seen[0].0 == 0 && seen.last().unwrap().0 == seen[0].1 && s.offer.version == newer());
    assert_eq!((whose(&l.app()), whose(&l.app().join(WORK).join("nouveau"))), ("old".into(), "new".into()));
    #[cfg(unix)]
    for p in PROGRAMS {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(l.app().join(WORK).join("nouveau").join(p).metadata().unwrap().permissions().mode() & 0o777, 0o755);
    }
    // Another window keeps away from it, and does not clean it.
    let e = stage(&site.setup(&l.app().join(MAIN)), &l.folder(), &mut |_, _| true).err().unwrap();
    assert!(e.kind == Kind::Busy && e.message.contains("autre fenêtre"), "{e}");
    assert!(matches!(at_start(&l.app().join(MAIN)), Start::Run { trial: None, message: None }));
    assert!(l.app().join(WORK).join("nouveau").exists());
    // Given up: cleaned at the next start.
    drop(s);
    assert!(matches!(at_start(&l.app().join(MAIN)), Start::Run { trial: None, message: None }));
    l.assert_settled();
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn a_wrong_file_is_refused() {
    let l = Lab::new();
    let site = Site::new();
    let archive = zip(&entries("new"));
    site.publish(newer(), archive.clone());
    for (body, said) in [(archive[..archive.len() - 1].to_vec(), "taille"), ([&archive[..], b"x"].concat(), "taille"), ([&archive[..archive.len() - 1], b"x"].concat(), "abîmé")] {
        site.put("nouveau.zip", body);
        let e = try_stage(&l, &site);
        assert!(e.kind == Kind::Refused && e.message.contains(said), "{e}");
    }
    // Cut on the way, although the right size was announced.
    site.put_with("nouveau.zip", 200, &[&format!("Content-Length: {}", archive.len())], archive[..50].to_vec());
    assert!(matches!(try_stage(&l, &site).kind, Kind::Unreachable | Kind::Refused));
    site.answers.lock().unwrap().remove("/nouveau.zip");
    assert_eq!(try_stage(&l, &site).kind, Kind::NothingPublished);
    // Published meanwhile: an older one never comes in.
    site.publish(Version::current(), archive.clone());
    assert!(try_stage(&l, &site).message.contains("pas plus récente"));
    site.sign(&manifest(newer(), "nouveau.zip", &archive).replace(chambre_noire::update::platform().unwrap(), "amiga"));
    let e = try_stage(&l, &site);
    assert!(e.kind == Kind::ByHand && e.message.contains("pas proposée pour cet ordinateur"), "{e}");
    // The user stops it.
    site.publish(newer(), archive);
    let e = stage(&site.setup(&l.app().join(MAIN)), &l.folder(), &mut |n, _| n == 0).err().unwrap();
    assert_eq!(e.kind, Kind::Cancelled);
    l.assert_settled();
}

#[test]
fn an_archive_holds_the_programs_and_nothing_else() {
    let good = entries("new");
    let with = |name: &str, mode| [good.clone(), vec![(name.to_owned(), b"x".to_vec(), mode)]].concat();
    let without = |name: &str| good.iter().filter(|e| e.0 != name).cloned().collect::<Entries>();
    let mut link = good.clone();
    link[0].2 = 0o777;
    let mut empty = good.clone();
    empty[2].1.clear();
    // Same length: the names can be changed inside the archive.
    let twice = {
        let mut b = zip(&good);
        let (from, to) = (PROGRAMS[1].as_bytes(), PROGRAMS[0].as_bytes());
        for i in 0..b.len() - from.len() {
            if b[i..].starts_with(from) && !b[..i].ends_with(b"new ") {
                b[i..i + from.len()].copy_from_slice(to);
            }
        }
        b
    };
    // The size after unpacking, in the list at the end.
    let sized = |n: u32| {
        let mut b = zip(&good);
        let at = b.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        b[at + 24..at + 28].copy_from_slice(&n.to_le_bytes());
        b
    };
    let crc = {
        let mut b = zip(&good);
        let at = b.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        b[at + 16] ^= 1;
        b
    };
    let cases = [
        (zip(&with("../evil.exe", 0o644)), "imprévu"),
        (zip(&with("..\\evil.exe", 0o644)), "imprévu"),
        (zip(&with("C:/evil.exe", 0o644)), "imprévu"),
        (zip(&with("sub/chambre-noire", 0o644)), "imprévu"),
        (zip(&with("sub/", 0o755)), "imprévu"),
        (zip(&with("dxgi.dll", 0o644)), "imprévu"),
        (zip(&with("license", 0o644)), "imprévu"),
        (zip(&link), "simple fichier"),
        (zip(&without(PROGRAMS[0])), PROGRAMS[0]),
        (zip(&without(PROGRAMS[1])), PROGRAMS[1]),
        (zip(&without(MAIN)), MAIN),
        (zip(&empty), "taille"),
        (twice, "contenu attendu"),
        (sized(600 << 20), "absurde"),
        (sized(3), "contenu attendu"),
        (sized(4000), "contenu attendu"),
        (crc, "contenu attendu"),
        (b"not an archive".to_vec(), "contenu attendu"),
    ];
    for (i, (bytes, said)) in cases.into_iter().enumerate() {
        let t = tempfile::tempdir().unwrap();
        let (file, to) = (t.path().join("a.zip"), t.path().join("to"));
        fs::write(&file, bytes).unwrap();
        fs::create_dir(&to).unwrap();
        let e = unpack(&file, &to, &mut |_| Ok(())).unwrap_err();
        assert!(e.kind == Kind::Refused && e.message.contains(said), "{i}: {e}");
        assert_eq!(fs::read_dir(t.path()).unwrap().count(), 2, "{i}: nothing outside");
    }
    // The texts may be missing. The room is known before anything is written.
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("a.zip");
    fs::write(&file, zip(&without("LICENSE"))).unwrap();
    let e = unpack(&file, t.path(), &mut |n| Err(Failure::new(Kind::Failed, n.to_string()))).unwrap_err();
    let total: usize = without("LICENSE").iter().map(|e| e.1.len()).sum();
    assert_eq!((e.message, fs::read_dir(t.path()).unwrap().count()), (total.to_string(), 1));
    unpack(&file, t.path(), &mut |_| Ok(())).unwrap();
    assert_eq!(fs::read_dir(t.path()).unwrap().count(), 6);
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn programs_are_only_replaced_where_it_makes_sense() {
    let l = Lab::new();
    let site = Site::new();
    let place = |p: PathBuf, trial| Place::of(&Setup { trial, ..site.setup(&p) });
    assert_eq!(place(l.app().join(MAIN), true), Place::Here(l.folder()));
    assert_eq!(fs::read_dir(l.app()).unwrap().count(), 6, "the test of the folder leaves nothing");
    assert_eq!(place(l.app().join(MAIN), false), Place::Temporary);
    assert_eq!(place(l.app().join("photos.exe"), true), Place::Renamed);
    assert_eq!(place(l.app().join(PREVIOUS).join(MAIN), true), Place::Kept);
    assert_eq!(place(l.dir.path().join("nowhere").join(MAIN), true), Place::ReadOnly);
    assert_eq!(place(env!("CARGO_BIN_EXE_chambre-noire").into(), true), Place::Development);
}

const MAC: Option<&str> = Some("macos-arm64");

fn contents(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut all = std::collections::BTreeMap::new();
    for e in fs::read_dir(dir).unwrap().flatten() {
        if e.path().is_dir() {
            all.insert(e.path(), vec![]);
            all.extend(contents(&e.path()));
        } else {
            all.insert(e.path(), fs::read(e.path()).unwrap());
        }
    }
    all
}

/// Whatever is found beside the programs, nothing is replaced, downloaded or even written.
#[test]
fn a_mac_application_is_left_to_the_user() {
    assert!(by_hand(MAC) && by_hand(Some("macos-x64")));
    for other in [None, Some("windows-arm64"), Some("linux-x64")] {
        assert_eq!(by_hand(other), cfg!(target_os = "macos"));
    }
    let l = Lab::new();
    let site = Site::new();
    site.publish(newer(), zip(&entries("new")));
    // Signs of an update under way: another system would go on with it.
    programs(&l.app().join(PREVIOUS), "older");
    fs::write(l.app().join(PREVIOUS).join("version.json"), serde_json::to_vec(&Previous { format: 1, version: V1, catalog_version: None, files: vec![MAIN.into()] }).unwrap()).unwrap();
    l.write(&l.journal(State::Replacing));
    let before = contents(l.dir.path());
    for main in [l.app().join(MAIN), l.app().join(PREVIOUS).join(MAIN), l.app().join("autre")] {
        for trial in [false, true] {
            let place = Place::of(&Setup { platform: MAC, trial, ..site.setup(&main) });
            assert!(place == Place::Bundle && place.explanation().unwrap().contains("dossier Applications"));
        }
        assert!(matches!(at_start_on(&main, MAC), Start::Run { trial: None, message: None }));
    }
    let e = stage(&Setup { platform: MAC, ..site.setup(&l.app().join(MAIN)) }, &l.folder(), &mut |_, _| true).err().unwrap();
    assert!(e.kind == Kind::ByHand && site.count() == 0, "{e}");
    if cfg!(target_os = "macos") {
        assert_eq!(platform(), MAC.filter(|_| cfg!(target_arch = "aarch64")));
        assert_eq!(hand_over(&order(&l), vec![]).unwrap_err().kind, Kind::ByHand);
        assert!(window_lock(&l.app().join(MAIN)).is_none());
        assert!(matches!(at_start(&l.app().join(MAIN)), Start::Run { trial: None, message: None }));
    }
    assert_eq!(contents(l.dir.path()), before);
}

// ---------------------------------------------------------------- replacement

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn the_three_programs_are_replaced_and_the_former_ones_kept() {
    let l = Lab::new();
    l.ready();
    let mut steps = vec![];
    let (r, started) = act(&l, true, &mut |s| {
        steps.push(s);
        Ok(())
    });
    r.unwrap();
    assert!(steps[0] == Step::Wait && steps[6] == Step::Replace(MAIN) && steps[7..] == [Step::Launch, Step::Finish], "{steps:?}");
    assert_eq!((started, whose(&l.app()), whose(&l.app().join(PREVIOUS))), (vec!["new".to_owned()], "new".into(), "old".into()));
    assert_eq!(l.folder().previous().unwrap().version, V1);
    assert_eq!(l.message(), None);
    l.assert_settled();
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn a_version_that_does_not_start_gives_way_to_the_former_one() {
    let l = Lab::new();
    l.ready();
    let (r, started) = act(&l, false, &mut quiet);
    r.unwrap();
    assert_eq!((started, whose(&l.app())), (vec!["new".to_owned(), "old".into()], "old".into()));
    let m = l.message().unwrap();
    assert!(m.error && m.refused == Some(newer()), "{m:?}");
    assert!(m.text.contains("a été annulée : elle s’est arrêtée avant d’être prête (exit code: 3). La version 1.0.0 est de retour."), "{}", m.text);
    assert!(l.folder().previous().is_none(), "nothing to go back to");
    l.assert_settled();
    // Said once.
    assert!(matches!(at_start(&l.app().join(MAIN)), Start::Run { message: Some(_), .. }));
    assert!(matches!(at_start(&l.app().join(MAIN)), Start::Run { message: None, .. }));
}

/// The folders as a cut would leave them before each step, on the way there and on the way
/// back; then the previous application goes on.
#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn a_cut_at_any_step_is_repaired() {
    for works in [true, false] {
        let l = Lab::new();
        l.ready();
        let mut cuts = vec![];
        let (r, _) = act(&l, works, &mut |s| {
            let to = Lab { dir: tempfile::tempdir().unwrap() };
            copy_tree(&l.app(), &to.app());
            cuts.push((s, to));
            Ok(())
        });
        r.unwrap();
        assert_eq!(cuts.len(), if works { 9 } else { 15 }, "{:?}", cuts.iter().map(|c| c.0).collect::<Vec<_>>());
        for (s, cut) in cuts {
            for then_works in [true, false] {
                let l = Lab { dir: tempfile::tempdir().unwrap() };
                copy_tree(&cut.app(), &l.app());
                let main = fs::read_to_string(l.app().join(MAIN)).unwrap();
                assert!(main == format!("old {MAIN}") || main == format!("new {MAIN}"), "{s:?}: always one to start");
                let back = matches!(s, Step::Restore(_) | Step::Restored);
                if matches!(s, Step::Finish | Step::Restored) {
                    // Finished without the previous application.
                    let Start::Run { trial: None, message } = at_start(&l.app().join(MAIN)) else { panic!("{s:?}") };
                    assert_eq!(message.is_some(), back);
                } else {
                    let (r, started) = act(&l, then_works, &mut quiet);
                    r.unwrap();
                    assert_eq!(started.last().unwrap(), if back || !then_works { "old" } else { "new" }, "{s:?}");
                }
                assert_eq!(whose(&l.app()), if back || (!then_works && s != Step::Finish) { "old" } else { "new" }, "{s:?}");
                l.assert_settled();
            }
        }
    }
}

/// An error at each step on the way there: the former programs are back, together.
#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn an_error_at_any_step_brings_the_former_programs_back() {
    for stop in entries("").iter().map(|e| Step::Replace(PROGRAMS.iter().chain(&chambre_noire::update::package::TEXTS).find(|n| **n == e.0).unwrap())).chain([Step::Wait, Step::Launch]) {
        let l = Lab::new();
        l.ready();
        let (r, started) = act(&l, true, &mut |s| if s == stop { Err(std::io::Error::other("panne").into()) } else { Ok(()) });
        r.unwrap();
        assert_eq!((started, whose(&l.app())), (vec!["old".to_owned()], "old".into()), "{stop:?}");
        assert!(l.message().unwrap().text.contains("panne"), "{stop:?}");
        l.assert_settled();
    }
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn a_way_back_that_fails_is_taken_up_again() {
    let l = Lab::new();
    l.ready();
    let (r, started) = act(&l, false, &mut |s| if s == Step::Restore(PROGRAMS[1]) { anyhow::bail!("panne") } else { Ok(()) });
    assert!(r.unwrap_err().to_string().contains("panne"));
    assert_eq!((started.len(), l.folder().journal().unwrap().state), (1, State::Undoing));
    let (r, started) = act(&l, false, &mut quiet);
    r.unwrap();
    assert_eq!((started, whose(&l.app())), (vec!["old".to_owned()], "old".into()));
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn a_version_cut_twice_is_not_tried_for_ever() {
    for (tries, started_first) in [(1, "new"), (2, "old")] {
        let l = Lab::new();
        l.ready();
        let mut j = l.journal(State::Trying);
        j.tries = tries;
        let new = l.app().join(WORK).join("nouveau");
        for e in entries("") {
            fs::rename(new.join(&e.0), l.app().join(&e.0)).unwrap();
        }
        fs::write(l.app().join(WORK).join("essai"), b"").unwrap();
        l.write(&j);
        let (r, started) = act(&l, true, &mut quiet);
        r.unwrap();
        assert_eq!(started, [started_first]);
    }
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn a_file_that_was_not_there_before_leaves_again() {
    let l = Lab::new();
    fs::remove_file(l.app().join("LICENSE")).unwrap();
    l.ready();
    fs::remove_file(l.app().join(PREVIOUS).join("LICENSE")).unwrap();
    l.write(&Journal { added: vec!["LICENSE".into(), "../keep".into()], ..l.journal(State::Ready) });
    fs::write(l.dir.path().join("keep"), b"").unwrap();
    let app = l.app();
    let mut launch = |_: &Path, _: &[String]| Ok(fake(|| Some("1".into())));
    Actor { folder: l.folder(), closing: Duration::ZERO, patience: Duration::ZERO, ask: &mut |_| false, launch: &mut launch, on: &mut quiet }.act().unwrap();
    assert!(!app.join("LICENSE").exists() && l.dir.path().join("keep").exists() && app.join(MAIN).exists());
}

/// Neither stopped while the catalogue is being upgraded or a question is on screen, however
/// long; stopped once it gives no sign any more.
#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn a_silent_version_is_stopped_but_not_a_busy_one() {
    for (busy, confirms) in [(true, true), (true, false), (false, false)] {
        let l = Lab::new();
        l.ready();
        fs::create_dir_all(l.catalog()).unwrap();
        let (work, app) = (l.app().join(WORK), l.app());
        let opening = fs::File::create(l.catalog().join("ouverture.lock")).unwrap();
        let killed = std::rc::Rc::new(std::cell::Cell::new(false));
        let mut launch = |_: &Path, _: &[String]| -> anyhow::Result<Box<dyn Running>> {
            let mut asked = 0;
            if whose(&app) == "old" {
                return Ok(fake(|| None));
            }
            if busy {
                opening.lock()?;
            }
            let (work, opening) = (work.clone(), opening.try_clone()?);
            Ok(Box::new(Fake {
                killed: killed.clone(),
                steps: Box::new(move || {
                    asked += 1;
                    match asked {
                        5 if busy => {
                            fs::write(work.join("attente"), b"").unwrap();
                            opening.unlock().unwrap();
                        }
                        10 if confirms => fs::remove_file(work.join("essai")).unwrap(),
                        10 if busy => fs::remove_file(work.join("attente")).unwrap(),
                        _ => {}
                    }
                    None
                }),
            }))
        };
        Actor { folder: l.folder(), closing: Duration::ZERO, patience: Duration::from_millis(200), ask: &mut |_| false, launch: &mut launch, on: &mut quiet }.act().unwrap();
        assert_eq!((killed.get(), whose(&l.app()).as_str()), (!confirms, if confirms { "new" } else { "old" }));
        assert_eq!(l.message().is_some_and(|m| m.text.contains("ne répondait pas")), !confirms);
    }
}

// ---------------------------------------------------------------- with the catalogue

fn old_catalog(l: &Lab) {
    v4::write_v4(&catalog::file(&l.catalog()), &l.dir.path().join("photos"));
}

fn upgrade(l: &Lab) {
    migrate::upgrade(&l.catalog(), &mut |_| Ok(())).unwrap();
    assert_eq!(version(&l.catalog()), Some(5));
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn the_catalogue_comes_back_with_its_programs() {
    // Cut or not once the catalogue is back.
    for cut in [false, true] {
        let l = Lab::new();
        old_catalog(&l);
        l.ready();
        let app = l.app();
        let mut launch = |_: &Path, _: &[String]| {
            if whose(&app) == "new" {
                upgrade(&l);
            }
            Ok(fake(|| Some("1".into())))
        };
        let mut on = |s| if cut && s == Step::Restore("LICENSE") { anyhow::bail!("cut") } else { Ok(()) };
        let r = Actor { folder: l.folder(), closing: Duration::ZERO, patience: Duration::ZERO, ask: &mut |_| false, launch: &mut launch, on: &mut on }.act();
        assert_eq!(r.is_err(), cut);
        if cut {
            act(&l, false, &mut quiet).0.unwrap();
        }
        assert_eq!((whose(&l.app()), version(&l.catalog())), ("old".into(), Some(4)));
        let kept = migrate::kept(&l.catalog());
        assert_eq!(kept.iter().map(|k| k.version).collect::<Vec<_>>(), [5, 4], "the newer one is not lost");
        l.assert_settled();
    }
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn a_catalogue_in_use_stops_the_way_back_until_it_is_free() {
    let l = Lab::new();
    old_catalog(&l);
    l.ready();
    let app = l.app();
    let mut lock = None;
    let mut launch = |_: &Path, _: &[String]| {
        if whose(&app) == "new" {
            upgrade(&l);
            let f = fs::File::create(l.catalog().join("catalogue.lock"))?;
            f.lock_shared()?;
            lock = Some(f);
        }
        Ok(fake(|| Some("1".into())))
    };
    let mut asked = vec![];
    let r = Actor { folder: l.folder(), closing: Duration::ZERO, patience: Duration::ZERO, ask: &mut |t| { asked.push(t.to_owned()); false }, launch: &mut launch, on: &mut quiet }.act();
    assert!(r.is_err() && asked.len() == 1 && asked[0].contains("(comme Claude)") && asked[0].contains("prochain démarrage"), "{asked:?}");
    assert_eq!((whose(&l.app()), version(&l.catalog())), ("new".into(), Some(5)), "together");
    drop(lock);
    act(&l, false, &mut quiet).0.unwrap();
    assert_eq!((whose(&l.app()), version(&l.catalog())), ("old".into(), Some(4)));
}

/// The user goes back, long after.
#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn going_back_on_request() {
    for older in [false, true] {
        let l = Lab::new();
        old_catalog(&l);
        if !older {
            upgrade(&l);
        }
        l.ready();
        act(&l, true, &mut quiet).0.unwrap();
        if older {
            upgrade(&l);
        }
        let before = l.folder().previous().unwrap().catalog_version;
        let j = Journal { from: newer(), to: V1, asked: true, catalog_version: before, ..l.journal(State::Undoing) };
        // Something in the way: nothing changes.
        l.write(&j);
        let lock = fs::File::create(l.catalog().join("catalogue.lock")).unwrap();
        if older {
            lock.lock_shared().unwrap();
            let (r, started) = act(&l, true, &mut quiet);
            r.unwrap();
            assert_eq!((started, whose(&l.app()), version(&l.catalog())), (vec!["new".to_owned()], "new".into(), Some(5)));
            assert!(l.message().unwrap().text.contains("rien n’a changé") && l.folder().previous().is_some());
            l.write(&j);
        }
        drop(lock);
        let (r, started) = act(&l, true, &mut quiet);
        r.unwrap();
        assert_eq!((started, whose(&l.app()), version(&l.catalog())), (vec!["old".to_owned()], "old".into(), Some(if older { 4 } else { 5 })));
        let m = l.message().unwrap();
        assert_eq!((m.text.as_str(), m.error, m.refused), ("Vous êtes revenu à la version 1.0.0.", false, Some(newer())));
        l.assert_settled();
    }
}

// ---------------------------------------------------------------- with real programs

fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < Duration::from_secs(60), "waited too long for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The real application and tools in use, and this very test as the new application.
fn real(l: &Lab, new_main: &Path) {
    let programs = [env!("CARGO_BIN_EXE_chambre-noire-cli"), env!("CARGO_BIN_EXE_chambre-noire-mcp"), env!("CARGO_BIN_EXE_chambre-noire")];
    let new = l.app().join(WORK).join("nouveau");
    fs::create_dir_all(&new).unwrap();
    for (n, p) in PROGRAMS.iter().zip(programs) {
        fs::copy(p, l.app().join(n)).unwrap();
        fs::copy(if *n == MAIN { new_main } else { Path::new(p) }, new.join(n)).unwrap();
    }
}

fn order(l: &Lab) -> Order {
    Order { folder: l.folder(), from: V1, to: newer(), back: false, catalog: l.catalog() }
}

#[test]
#[ignore = "started by other tests"]
fn helper_is_a_new_version_that_works() {
    let Start::Run { trial: Some(t), .. } = at_start(&std::env::current_exe().unwrap()) else { panic!() };
    assert!(t.confirm());
}

fn helper() -> Vec<String> {
    ["helper_is_a_new_version_that_works", "--exact", "--ignored"].map(str::to_owned).to_vec()
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn the_real_application_replaces_itself() {
    let l = Lab::new();
    let me = std::env::current_exe().unwrap();
    real(&l, &me);
    // Claude keeps its tool open.
    let mut mcp = Command::new(l.app().join(PROGRAMS[1])).env("CHAMBRE_NOIRE_DIR", l.dir.path().join("data")).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn().unwrap();
    let mut window = window_lock(&l.app().join(MAIN));
    let other = window_lock(&l.app().join(MAIN));
    assert!(window.is_some() && other.is_some());
    let e = can_replace(&l.folder(), &mut window).unwrap_err();
    assert!(e.kind == Kind::Busy && e.message.contains("Claude") && e.message.contains("autre fenêtre") && !e.message.contains("ligne de commande"), "{e}");
    assert_eq!(hand_over(&order(&l), helper()).unwrap_err().kind, Kind::Busy);
    assert!(l.folder().journal().is_none() && !l.app().join(PREVIOUS).exists());
    drop(other);
    drop(mcp.stdin.take());
    mcp.wait().unwrap();
    can_replace(&l.folder(), &mut window).unwrap();
    assert!(window.is_some(), "still held by this window");
    drop(window);

    hand_over(&order(&l), helper()).unwrap();
    wait("the new version", || l.folder().journal().is_none());
    assert!(fs::read(l.app().join(MAIN)).unwrap() == fs::read(&me).unwrap());
    assert!(fs::read(l.app().join(PREVIOUS).join(MAIN)).unwrap() == fs::read(env!("CARGO_BIN_EXE_chambre-noire")).unwrap());
    assert_eq!(l.folder().previous().unwrap().version, V1);
    assert_eq!(l.message(), None);
}

/// The new application ends at once, or is not even a program.
#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn the_real_application_comes_back() {
    for broken in [false, true] {
        let l = Lab::new();
        let text = l.dir.path().join("text");
        fs::write(&text, b"not a program").unwrap();
        real(&l, if broken { &text } else { Path::new(env!("CARGO_BIN_EXE_chambre-noire-mcp")) });
        // Every program then only writes its help.
        hand_over(&order(&l), vec!["--help".into()]).unwrap();
        wait("the former version", || l.folder().journal().is_none());
        assert!(fs::read(l.app().join(MAIN)).unwrap() == fs::read(env!("CARGO_BIN_EXE_chambre-noire")).unwrap());
        assert!(l.message().unwrap().text.contains(if broken { "elle n’a pas pu démarrer" } else { "elle s’est arrêtée avant d’être prête" }));
        assert!(l.folder().previous().is_none());
    }
}

/// After a cut, the application the user starts hands over instead of opening its window,
/// whether it is the old one or the new one.
#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn a_start_after_a_cut_goes_on_with_the_update() {
    for state in [State::Ready, State::Replacing, State::Trying] {
        let l = Lab::new();
        real(&l, &std::env::current_exe().unwrap());
        let kept = l.app().join(PREVIOUS);
        fs::create_dir(&kept).unwrap();
        for n in PROGRAMS {
            fs::copy(l.app().join(n), kept.join(n)).unwrap();
        }
        if state != State::Ready {
            fs::rename(l.app().join(WORK).join("nouveau").join(PROGRAMS[0]), l.app().join(PROGRAMS[0])).unwrap();
        }
        let args = if state == State::Trying {
            // The new one is there, and cannot be: this one only knows how to hand over.
            fs::remove_dir_all(l.app().join(WORK).join("nouveau")).unwrap();
            fs::write(l.app().join(WORK).join("essai"), b"").unwrap();
            vec!["--help".to_owned()]
        } else {
            helper()
        };
        l.write(&Journal { args, tries: 1, ..l.journal(state) });
        let s = Command::new(l.app().join(MAIN)).arg("--data-dir").arg(l.dir.path().join("data")).status().unwrap();
        assert!(s.success());
        wait("the end of the update", || l.folder().journal().is_none());
        let expected = if state == State::Trying { PathBuf::from(env!("CARGO_BIN_EXE_chambre-noire")) } else { std::env::current_exe().unwrap() };
        assert!(fs::read(l.app().join(MAIN)).unwrap() == fs::read(expected).unwrap(), "{state:?}");
        assert_eq!(l.message().is_some(), state == State::Trying);
        assert!(!l.dir.path().join("data").exists(), "no window was opened");
    }
}

/// `version-precedente` was deleted by hand in the middle: still an application to use.
#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn without_the_former_programs_the_application_still_opens() {
    for (state, trial, said) in [(State::Ready, false, "interrompue avant de commencer"), (State::Replacing, false, "Téléchargez à nouveau"), (State::Trying, true, ""), (State::Undoing, false, "est de retour")] {
        let l = Lab::new();
        l.staged();
        fs::write(l.app().join(WORK).join("essai"), b"").unwrap();
        l.write(&Journal { reason: Some("panne.".into()), ..l.journal(state) });
        let Start::Run { trial: t, message } = at_start(&l.app().join(MAIN)) else { panic!("{state:?}") };
        assert_eq!((t.is_some(), message.is_some()), (trial, !trial), "{state:?}");
        assert!(message.is_none_or(|m| m.text.contains(said)), "{state:?}");
        if let Some(t) = t {
            assert!(t.confirm());
        }
        l.assert_settled();
    }
}
