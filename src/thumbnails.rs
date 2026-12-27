//! Cache of the thumbnails: JPEG images in a database of their own, next to the catalogue.
//! It can be lost at any time: whatever goes wrong here only means making an image again.
//! Several processes share it.
use crate::core::Id;
use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior, params};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const FILE: &str = "vignettes.db";

/// Format of the database.
const VERSION: i64 = 1;
/// To change whenever thumbnails would look different: rendering, orientation, size.
const RENDER: u32 = 1;
/// Around fifty thousand photos.
const LIMIT: u64 = 2 << 30;
/// Entries deleted at once, so that no transaction lasts.
const STEP: usize = 64;
/// Before trying again a database that cannot be used.
const PAUSE: Duration = Duration::from_secs(20);

// The images are apart: noting that one was used must not write it again.
const SCHEMA: &str = "
CREATE TABLE entries(id INTEGER PRIMARY KEY, key TEXT NOT NULL UNIQUE, photo INTEGER, bytes INTEGER NOT NULL, used INTEGER NOT NULL);
CREATE INDEX entries_photo ON entries(photo) WHERE photo IS NOT NULL;
CREATE INDEX entries_used ON entries(used);
CREATE TABLE images(id INTEGER PRIMARY KEY, jpeg BLOB NOT NULL);
";

/// `edit`: photo and settings shown, in JSON; `None` for the photo as it was taken.
pub fn key(fingerprint: &str, edit: Option<(Id, &str)>) -> String {
    match edit {
        Some((id, json)) => format!("{RENDER}-{fingerprint}-{id}-{}", &blake3::hash(json.as_bytes()).to_hex()[..16]),
        None => format!("{RENDER}-{fingerprint}"),
    }
}

pub struct Item<'a> {
    pub key: String,
    /// For edited photos: the images with its former settings are deleted.
    pub photo: Option<Id>,
    pub jpeg: &'a [u8],
}

pub struct Cache {
    path: PathBuf,
    conn: Option<Connection>,
    /// Not before this time.
    again: Option<Instant>,
    limit: u64,
}

fn damaged(e: &rusqlite::Error) -> bool {
    // The last one: the tables are not those expected.
    matches!(e.sqlite_error_code(), Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase | ErrorCode::Unknown))
        || matches!(e, rusqlite::Error::InvalidColumnType(..) | rusqlite::Error::FromSqlConversionFailure(..))
}

/// Days, enough to tell what is no longer used.
fn today() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64 / 86400)
}

/// `None` for a database of another version.
fn open(path: &Path) -> rusqlite::Result<Option<Connection>> {
    let mut c = Connection::open(path)?;
    c.busy_timeout(Duration::from_millis(1000))?;
    let version = |c: &Connection| c.query_row("SELECT user_version, (SELECT count(*) FROM sqlite_master) FROM pragma_user_version", [], |r| Ok((r.get(0)?, r.get(1)?)));
    if version(&c)? == (0, 0) {
        // Both only count before the first table.
        c.execute_batch("PRAGMA page_size = 16384; PRAGMA auto_vacuum = INCREMENTAL;")?;
        c.pragma_update(None, "journal_mode", "WAL")?;
        let t = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if version(&t)? == (0, 0) {
            t.execute_batch(SCHEMA)?;
            t.pragma_update(None, "user_version", VERSION)?;
        }
        t.commit()?;
    }
    if version(&c)?.0 != VERSION {
        return Ok(None);
    }
    c.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA wal_autocheckpoint = 256; PRAGMA journal_size_limit = 8388608;")?;
    Ok(Some(c))
}

impl Cache {
    /// Opens nothing before it is needed.
    pub fn new(dir: &Path) -> Cache {
        Cache { path: dir.join(FILE), conn: None, again: None, limit: LIMIT }
    }

    /// Runs `f`, or gives up: `None` if the database cannot be used now.
    fn with<T>(&mut self, f: impl FnOnce(&mut Connection, u64) -> rusqlite::Result<T>) -> Option<T> {
        if self.conn.is_none() {
            if self.again.is_some_and(|t| Instant::now() < t) {
                return None;
            }
            self.conn = self.connect();
            self.again = Some(Instant::now() + PAUSE);
        }
        match f(self.conn.as_mut()?, self.limit) {
            Ok(t) => Some(t),
            Err(e) => {
                if damaged(&e) {
                    self.conn = None;
                    if self.delete() {
                        self.again = None;
                    }
                }
                None
            }
        }
    }

    fn connect(&self) -> Option<Connection> {
        match open(&self.path) {
            Ok(Some(c)) => return Some(c),
            Ok(None) => {}
            Err(e) if damaged(&e) => {}
            Err(_) => return None,
        }
        if self.delete() { open(&self.path).ok().flatten() } else { None }
    }

    /// Fails while another process uses it, on Windows: this one then does without.
    fn delete(&self) -> bool {
        if std::fs::remove_file(&self.path).is_err() && self.path.exists() {
            return false;
        }
        for end in ["-wal", "-shm"] {
            let mut p = self.path.clone().into_os_string();
            p.push(end);
            let _ = std::fs::remove_file(p);
        }
        true
    }

    /// The images already made, in the order of the keys.
    pub fn get(&mut self, keys: &[String]) -> Vec<Option<Vec<u8>>> {
        let found = self.with(|c, _| {
            let (mut out, mut old) = (vec![], vec![]);
            let today = today();
            {
                let t = c.transaction()?;
                let mut s = t.prepare_cached("SELECT e.id, e.used, i.jpeg FROM entries e JOIN images i ON i.id = e.id WHERE e.key = ?")?;
                for k in keys {
                    let row: Option<(i64, i64, Vec<u8>)> = s.query_row([k], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
                    out.push(row.and_then(|(id, used, jpeg)| {
                        if used < today {
                            old.push(id);
                        }
                        // Whole.
                        (jpeg.starts_with(&[0xff, 0xd8]) && jpeg.ends_with(&[0xff, 0xd9])).then_some(jpeg)
                    }));
                }
            }
            // At most once a day for each, and never waited for.
            if !old.is_empty() {
                c.busy_timeout(Duration::ZERO)?;
                let noted = (|| {
                    let t = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
                    for id in &old {
                        t.prepare_cached("UPDATE entries SET used = ? WHERE id = ?")?.execute([today, *id])?;
                    }
                    t.commit()
                })();
                c.busy_timeout(Duration::from_millis(1000))?;
                if let Err(e) = noted
                    && damaged(&e)
                {
                    return Err(e);
                }
            }
            Ok(out)
        });
        found.unwrap_or_else(|| vec![None; keys.len()])
    }

    /// Keeps these images. False if they could not be.
    pub fn put(&mut self, items: &[Item]) -> bool {
        let done = self.with(|c, limit| {
            let t = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for i in items {
                if let Some(photo) = i.photo {
                    t.prepare_cached("DELETE FROM images WHERE id IN (SELECT id FROM entries WHERE photo = ?)")?.execute([photo])?;
                    t.prepare_cached("DELETE FROM entries WHERE photo = ?")?.execute([photo])?;
                }
                let id: i64 = t
                    .prepare_cached(
                        "INSERT INTO entries(key, photo, bytes, used) VALUES (?, ?, ?, ?)
                         ON CONFLICT(key) DO UPDATE SET bytes = excluded.bytes, used = excluded.used RETURNING id",
                    )?
                    .query_row(params![i.key, i.photo, i.jpeg.len() as i64, today()], |r| r.get(0))?;
                t.prepare_cached("INSERT OR REPLACE INTO images(id, jpeg) VALUES (?, ?)")?.execute(params![id, i.jpeg])?;
            }
            t.commit()?;
            shrink(c, limit)
        });
        done.is_some()
    }
}

/// One step towards the limit, if it is exceeded: the others come with the next images.
fn shrink(c: &mut Connection, limit: u64) -> rusqlite::Result<()> {
    let number = |c: &Connection, name: &str| c.query_row(&format!("SELECT {name} FROM pragma_{name}"), [], |r| r.get::<_, i64>(0));
    let used = (number(c, "page_count")? - number(c, "freelist_count")?) * number(c, "page_size")?;
    if used as u64 > limit {
        let t = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let old: Vec<i64> = {
            let mut s = t.prepare_cached("SELECT id FROM entries ORDER BY used, id LIMIT ?")?;
            s.query_map([STEP as i64], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        for id in old {
            t.prepare_cached("DELETE FROM images WHERE id = ?")?.execute([id])?;
            t.prepare_cached("DELETE FROM entries WHERE id = ?")?.execute([id])?;
        }
        t.commit()?;
    }
    if number(c, "freelist_count")? > 0 {
        // Gives the space back to the disk, a few megabytes at a time.
        let mut s = c.prepare("PRAGMA incremental_vacuum(512)")?;
        let mut rows = s.query([])?;
        while rows.next()?.is_some() {}
    }
    Ok(())
}

/// Deletes the files of the former cache, one image each in the folder "vignettes".
/// Anything else in it stays.
pub fn delete_former(dir: &Path) {
    let root = dir.join("vignettes");
    let hex = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let ours = |folder: &str, name: &str| {
        let Some((stem, end)) = name.split_once('.') else { return false };
        // `fingerprint.process-number.part`: a write that was interrupted.
        let part = end.strip_suffix(".part").and_then(|p| p.split_once('-')).is_some_and(|(a, b)| number(a) && number(b));
        let parts: Vec<&str> = stem.split('-').collect();
        let stem = match parts[..] {
            [print] => hex(print, 32),
            [print, id, edit] => hex(print, 32) && number(id) && hex(edit, 16),
            _ => false,
        };
        stem && name.starts_with(folder) && (end == "jpg" || part)
    };
    for d in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        let folder = d.file_name().to_string_lossy().into_owned();
        if !hex(&folder, 2) || !d.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
            if f.file_type().is_ok_and(|t| t.is_file()) && ours(&folder, &f.file_name().to_string_lossy()) {
                let _ = std::fs::remove_file(f.path());
            }
        }
        let _ = std::fs::remove_dir(d.path()); // only if it is empty
    }
    let _ = std::fs::remove_dir(&root);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(n: usize, seed: u8) -> Vec<u8> {
        // Not compressible, as far as the database is concerned.
        let mut v = vec![0xff, 0xd8];
        v.extend((0..n).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)));
        v.extend([0xff, 0xd9]);
        v
    }

    fn put(c: &mut Cache, key: &str, photo: Option<Id>, jpeg: &[u8]) -> bool {
        c.put(&[Item { key: key.into(), photo, jpeg }])
    }

    fn get(c: &mut Cache, key: &str) -> Option<Vec<u8>> {
        c.get(&[key.to_owned()]).remove(0)
    }

    #[test]
    fn images_are_found_again_and_former_edits_leave() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Cache::new(dir.path());
        assert!(!dir.path().join(FILE).exists(), "opened when needed");
        assert_eq!(get(&mut c, "a"), None);
        let (a, b) = (jpeg(50_000, 1), jpeg(40_000, 2));
        assert!(put(&mut c, "a", None, &a) && put(&mut c, "a-7-x", Some(7), &b) && put(&mut c, "b-8-x", Some(8), &b));
        assert_eq!(c.get(&["a-7-x".into(), "none".into(), "a".into()]), [Some(b.clone()), None, Some(a.clone())]);
        // New settings of photo 7: its other image is of no use.
        assert!(put(&mut c, "a-7-y", Some(7), &a));
        assert_eq!((get(&mut c, "a-7-x"), get(&mut c, "a-7-y"), get(&mut c, "b-8-x")), (None, Some(a.clone()), Some(b.clone())));
        // Written again under the same key.
        assert!(put(&mut c, "a", None, &b));
        drop(c);
        let mut c = Cache::new(dir.path());
        assert_eq!(get(&mut c, "a"), Some(b));
        let n: i64 = c.conn.as_ref().unwrap().query_row("SELECT count(*) FROM images", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 3, "no image without its entry");
        assert_ne!(key("f", None), key("f", Some((1, "{}"))));
        assert_ne!(key("f", Some((1, "{}"))), key("f", Some((1, "{1}"))));
    }

    #[test]
    fn a_damaged_or_foreign_file_is_replaced_silently() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let good = jpeg(3000, 1);
        // Not a database, another version, tables of something else, cut in the middle.
        for i in 0..4 {
            let _ = std::fs::remove_file(&file);
            match i {
                0 => std::fs::write(&file, vec![7; 40_000]).unwrap(),
                1 => {
                    put(&mut Cache::new(dir.path()), "a", None, &good);
                    Connection::open(&file).unwrap().pragma_update(None, "user_version", VERSION + 1).unwrap();
                }
                2 => Connection::open(&file).unwrap().execute_batch(&format!("CREATE TABLE x(y); PRAGMA user_version = {VERSION}")).unwrap(),
                _ => {
                    let mut c = Cache::new(dir.path());
                    (0..20).for_each(|n| assert!(put(&mut c, &format!("k{n}"), None, &jpeg(30_000, n))));
                    drop(c);
                    let mut bytes = std::fs::read(&file).unwrap();
                    let n = bytes.len();
                    bytes[16384..n].fill(0x5a);
                    std::fs::write(&file, bytes).unwrap();
                }
            }
            let mut c = Cache::new(dir.path());
            // The damage may only show at the first read: then the next one works.
            assert_eq!((get(&mut c, "k3"), get(&mut c, "a")), (None, None), "{i}");
            assert!(put(&mut c, "a", None, &good), "{i}");
            assert_eq!(get(&mut c, "a"), Some(good.clone()), "{i}");
        }
        // An image that is not whole counts as missing.
        let mut c = Cache::new(dir.path());
        put(&mut c, "a", None, &good[..2000]);
        assert_eq!(get(&mut c, "a"), None);
    }

    #[test]
    fn a_folder_that_cannot_be_written_only_means_no_cache() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(FILE)).unwrap();
        let mut c = Cache::new(dir.path());
        assert!(!put(&mut c, "a", None, &jpeg(10, 0)) && get(&mut c, "a").is_none());
    }

    #[test]
    fn a_locked_cache_is_read_and_never_blocks_for_long() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Cache::new(dir.path());
        let a = jpeg(3000, 1);
        put(&mut c, "a", None, &a);
        c.conn.as_ref().unwrap().execute("UPDATE entries SET used = 1", []).unwrap();
        let mut other = Connection::open(dir.path().join(FILE)).unwrap();
        let t = other.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
        let start = Instant::now();
        assert_eq!(get(&mut c, "a"), Some(a.clone()));
        assert!(start.elapsed() < Duration::from_millis(500), "noting the use does not wait");
        assert!(!put(&mut c, "b", None, &a));
        assert!(start.elapsed() < Duration::from_secs(4));
        drop(t);
        assert!(put(&mut c, "b", None, &a));
        assert_eq!(get(&mut c, "a"), Some(a));
        let used: i64 = other.query_row("SELECT used FROM entries WHERE key = 'a'", [], |r| r.get(0)).unwrap();
        assert_eq!(used, today());
    }

    #[test]
    fn the_size_is_bounded_and_the_oldest_leave_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Cache::new(dir.path());
        c.limit = 6 << 20;
        let size = || [FILE.to_owned(), format!("{FILE}-wal")].iter().map(|f| std::fs::metadata(dir.path().join(f)).map_or(0, |m| m.len())).sum::<u64>();
        for i in 0..100u8 {
            put(&mut c, &format!("k{i}"), None, &jpeg(40_000, i));
        }
        c.conn.as_ref().unwrap().execute("UPDATE entries SET used = 1", []).unwrap();
        let kept = ["k3", "k50"];
        kept.iter().for_each(|k| drop(get(&mut c, k).unwrap()));
        let mut most = 0;
        for i in 100..700u32 {
            assert!(put(&mut c, &format!("k{i}"), None, &jpeg(40_000, i as u8)));
            most = most.max(size());
            if i < 160 {
                kept.iter().for_each(|k| assert!(get(&mut c, k).is_some(), "{k} was used today, {i}"));
            }
        }
        assert!(get(&mut c, "k4").is_none() && get(&mut c, "k699").is_some());
        // Rounded to whole pages, plus the log before it is emptied.
        assert!(most < 28 << 20, "{} MB", most >> 20);
        drop(c);
        assert!(size() < 9 << 20, "{} KB", size() >> 10);
    }

    /// Started by the next test in other processes.
    #[test]
    #[ignore]
    fn child() {
        let Ok(dir) = std::env::var("CN_TEST_CACHE") else { return };
        let mut c = Cache::new(Path::new(&dir));
        let me = std::process::id();
        // While the others write, the cache may give up for now: on a slow machine, the wait is over first.
        let keep = |c: &mut Cache, k: &str, image: &[u8]| {
            let start = Instant::now();
            while !put(c, k, None, image) {
                assert!(start.elapsed() < Duration::from_secs(60), "{k}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        for i in 0..150u32 {
            keep(&mut c, &format!("{me}-{i}"), &jpeg(20_000, i as u8));
            keep(&mut c, &format!("shared-{}", i % 10), &jpeg(20_000, 5));
            assert_eq!(get(&mut c, &format!("{me}-{}", i / 2)), Some(jpeg(20_000, (i / 2) as u8)));
        }
        println!("done {me}");
    }

    #[test]
    fn several_processes_share_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let start = || {
            let mut c = std::process::Command::new(std::env::current_exe().unwrap());
            c.args(["--exact", "thumbnails::tests::child", "--ignored", "--nocapture"]).env("CN_TEST_CACHE", dir.path());
            c.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap()
        };
        // They also create it together.
        let all: Vec<_> = (0..3).map(|_| start()).collect();
        for c in all {
            let out = c.wait_with_output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success() && text.contains("done "), "{text}");
        }
        let mut c = Cache::new(dir.path());
        assert_eq!(get(&mut c, "shared-3"), Some(jpeg(20_000, 5)));
        let n: i64 = c.conn.as_ref().unwrap().query_row("SELECT count(*) FROM entries", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 460);
    }

    #[test]
    fn only_the_files_of_the_former_cache_are_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let p = |s: &str| dir.path().join("vignettes").join(s);
        let print = "ab00112233445566778899aabbccddee";
        let ours = [format!("ab/{print}.jpg"), format!("ab/{print}-12-0123456789abcdef.jpg"), format!("ab/{print}.4321-7.part")];
        let others = [format!("ab/{print}-copie.jpg"), "ab/vacances.jpg".into(), format!("cd/{print}.jpg"), "mes photos/a.jpg".into(), "note.txt".into()];
        for f in ours.iter().chain(&others).chain(&["ef/ef00112233445566778899aabbccddee.jpg".to_owned()]) {
            std::fs::create_dir_all(p(f).parent().unwrap()).unwrap();
            std::fs::write(p(f), "x").unwrap();
        }
        delete_former(dir.path());
        assert!(ours.iter().all(|f| !p(f).exists()) && others.iter().all(|f| p(f).exists()) && !p("ef").exists());
        let empty = tempfile::tempdir().unwrap();
        delete_former(empty.path());
        std::fs::create_dir_all(empty.path().join("vignettes/ab")).unwrap();
        delete_former(empty.path());
        assert!(!empty.path().join("vignettes").exists());
    }
}
