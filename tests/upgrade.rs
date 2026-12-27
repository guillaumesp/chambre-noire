//! Catalogues of older and newer versions, upgrades, older catalogues kept, second backup
//! folder. Starts from a catalogue frozen as version 4 left it.
mod common;
#[path = "common/v4.rs"]
mod v4;
use chambre_noire::catalog::{self, RecoverFrom};
use chambre_noire::core::*;
use chambre_noire::import::ImportRequest;
use chambre_noire::migrate::{self, Stage};
use chambre_noire::params::{Edit, sidecar_path};
use chambre_noire::settings::Backups;
use chambre_noire::sidecar::{Flag, Label};
use common::{Lab, exposure, tree};
use v4::{NAMES, SIDECARS, write_v4};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::process::Command;

fn data(l: &Lab) -> PathBuf {
    l.path("catalogue")
}

fn db(l: &Lab) -> PathBuf {
    catalog::file(&data(l))
}

/// Library of version 4, as a crash left it: the rating of the fourth photo is still in the log.
fn old() -> Lab {
    let l = Lab::new(&[]);
    let photos = l.path("photos");
    std::fs::create_dir_all(&photos).unwrap();
    for (i, n) in NAMES.iter().enumerate() {
        std::fs::write(photos.join(n), common::dng(&common::Scene { seed: i as u16, ..Default::default() })).unwrap();
    }
    for (n, s) in NAMES.iter().zip(SIDECARS) {
        std::fs::write(sidecar_path(&photos.join(n)), s).unwrap();
    }
    std::fs::write(sidecar_path(&photos.join(NAMES[3])), SIDECARS[2].replace("\"rating\": 2", "\"rating\": 3")).unwrap();
    let work = l.path("work/catalogue.db");
    write_v4(&work, &photos);
    let c = Connection::open(&work).unwrap();
    c.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(())).unwrap();
    c.execute("UPDATE photos SET rating = 3 WHERE id = 4", []).unwrap();
    std::fs::create_dir_all(data(&l)).unwrap();
    for f in ["catalogue.db", "catalogue.db-wal"] {
        std::fs::copy(l.path("work").join(f), data(&l).join(f)).unwrap();
    }
    assert!(std::fs::metadata(data(&l).join("catalogue.db-wal")).unwrap().len() > 0);
    l
}

fn quiet(_: Stage) -> anyhow::Result<()> {
    Ok(())
}

fn upgraded(l: &Lab) -> Core {
    Core::open_upgraded(&data(l), &mut quiet).unwrap()
}

/// What the application does next.
fn move_to_library(c: &mut Core) -> StorageReport {
    match c.execute(Request::ChangeStorage { to: Storage::Library }).unwrap() {
        Response::StorageChanged(r) => r,
        r => panic!("{r:?}"),
    }
}

fn storage(c: &mut Core) -> Storage {
    let Response::Storage(s) = c.execute(Request::Storage).unwrap() else { panic!() };
    s.storage
}

fn photos(c: &mut Core) -> Vec<Photo> {
    let filter = Filter { flags: vec![Flag::None, Flag::Picked, Flag::Rejected], ..Default::default() };
    let Response::Photos { photos, .. } = c.execute(Request::Photos { filter, sort: Sort::default(), offset: 0, limit: None }).unwrap() else { panic!() };
    photos
}

fn edit_of(c: &mut Core, photo: Id) -> Edit {
    let Response::Edit { edit, .. } = c.execute(Request::GetEdit { photo }).unwrap() else { panic!() };
    edit
}

fn rate(c: &mut Core, photo: Id, n: u8) {
    let r = Request::Mark { photos: vec![photo].into(), rating: Some(n), flag: None, label: None, add_keywords: vec![], remove_keywords: vec![] };
    let Response::Changed(r) = c.execute(r).unwrap() else { panic!() };
    assert!(r.failed.is_empty(), "{r:?}");
}

/// All the tables, to compare the contents of two catalogues.
fn dump(file: &Path) -> String {
    let c = Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut out = String::new();
    for t in ["photos", "edits", "files", "contexts", "journal", "changes", "presets", "reviews", "nodes", "collection_photos", "sqlite_sequence"] {
        let mut s = c.prepare(&format!("SELECT * FROM {t} ORDER BY 1")).unwrap();
        let n = s.column_count();
        let mut rows = s.query([]).unwrap();
        while let Some(r) = rows.next().unwrap() {
            let row: Vec<rusqlite::types::Value> = (0..n).map(|i| r.get(i).unwrap()).collect();
            out += &format!("{t} {row:?}\n");
        }
    }
    out
}

/// The same, whatever is left in the log, without touching the files.
fn content(dir: &Path) -> String {
    let t = tempfile::tempdir().unwrap();
    for f in ["catalogue.db", "catalogue.db-wal"] {
        if dir.join(f).exists() {
            std::fs::copy(dir.join(f), t.path().join(f)).unwrap();
        }
    }
    // Merges the log, which reading alone cannot do.
    Connection::open(t.path().join("catalogue.db")).unwrap().query_row("PRAGMA journal_mode = DELETE", [], |_| Ok(())).unwrap();
    dump(&t.path().join("catalogue.db"))
}

fn version(file: &Path) -> i64 {
    Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap()
}

/// Files that matter: locks are empty, and SQLite makes the index of the log again.
fn files(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    for p in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
        if p.is_dir() {
            out.extend(files(&p));
        } else if !matches!(p.extension().and_then(|e| e.to_str()), Some("lock" | "db-shm" | "log")) {
            out.insert(p.clone(), std::fs::read(&p).unwrap());
        }
    }
    out
}

const STAGES: [Stage; 7] = [Stage::Look, Stage::Copy, Stage::Kept, Stage::Convert(5), Stage::Verify, Stage::Close, Stage::Replace];

// ---------------------------------------------------------------- upgrade

#[test]
fn an_older_catalogue_is_upgraded_and_nothing_is_lost() {
    let l = old();
    let before = content(&data(&l));
    let raw = files(&data(&l));
    // Only the application upgrades it.
    for origin in [Origin::Cli, Origin::Mcp, Origin::Gui] {
        let e = Core::open(&data(&l), origin).err().unwrap();
        assert!(e.code == Code::NeedsUpgrade && e.message.contains("Ouvrez l'application Chambre noire une fois"), "{e}");
        assert!(files(&data(&l)) == raw, "nothing is written");
    }
    let mut seen = vec![];
    let mut c = Core::open_upgraded(&data(&l), &mut |s| {
        seen.push(s);
        Ok(())
    })
    .unwrap();
    assert_eq!(seen, [&STAGES[..], &[Stage::Done]].concat());
    assert!(c.warnings().is_empty());
    assert_eq!(content(&data(&l)), before, "every row, journal included");
    assert_eq!(version(&db(&l)), catalog::VERSION);

    // Seen through the commands.
    let p = photos(&mut c);
    assert_eq!(p.iter().map(|p| p.marks.rating).collect::<Vec<_>>(), [4, 4, 2, 3, 0], "with what was in the log");
    assert_eq!((p[0].marks.flag, p[0].marks.label, p[0].marks.keywords.join(",")), (Flag::Picked, Label::Blue, "mer,Été".into()));
    assert_eq!((edit_of(&mut c, 1), edit_of(&mut c, 2), edit_of(&mut c, 3)), (exposure(0.7), exposure(1.5), Edit::default()));
    let Response::Collections { nodes } = c.execute(Request::Collections).unwrap() else { panic!() };
    let shape: Vec<_> = nodes.iter().map(|n| (n.name.as_str(), n.kind, n.parent.and_then(|p| nodes.iter().find(|n| n.id == p)).map(|n| n.name.as_str()))).collect();
    use NodeKind::*;
    assert_eq!(shape.iter().filter(|s| s.1 == Group).count(), 3);
    assert!(shape.contains(&("Islande", Group, Some("Voyages"))) && shape.contains(&("Plages", Collection, Some("Islande"))));
    let beaches = nodes.iter().find(|n| n.name == "Plages").unwrap().id;
    let r = c.execute(Request::Photos { filter: Filter { node: Some(beaches), ..Default::default() }, sort: Sort { key: SortKey::Manual, descending: false }, offset: 0, limit: None });
    let Ok(Response::Photos { photos: within, .. }) = r else { panic!() };
    assert_eq!(within.iter().map(|p| p.id).collect::<Vec<_>>(), [4, 1, 2], "in its order");
    let Response::Reviews { reviews, .. } = c.execute(Request::Reviews { photos: None, offset: 0, limit: None }).unwrap() else { panic!() };
    assert_eq!((reviews.len(), reviews[0].photo, reviews[0].question.as_deref()), (1, 5, Some("Plus clair ?")));

    // The old one is kept, whole.
    let kept = migrate::kept(&data(&l));
    assert_eq!((kept.len(), kept[0].version, kept[0].program.as_deref()), (1, 4, Some("0.1.0")));
    assert_eq!(kept[0].bytes, std::fs::metadata(&kept[0].path).unwrap().len());
    assert_eq!((dump(&kept[0].path), version(&kept[0].path)), (before, 4));
    assert!(std::fs::read_to_string(data(&l).join(migrate::JOURNAL)).unwrap().contains("4 -> 5: done"));

    // What was done before can still be undone, before and after the edits move.
    let entry = |c: &mut Core, command: &str| {
        let Response::Journal { entries } = c.execute(Request::Journal { after: 0, limit: None }).unwrap() else { panic!() };
        entries.iter().filter(|e| e.command == command).map(|e| e.id).max().unwrap()
    };
    let last = entry(&mut c, "set_edits");
    c.execute(Request::Undo { entry: Some(last), confirm: false }).unwrap();
    assert_eq!(edit_of(&mut c, 2), Edit::default());
    assert!(move_to_library(&mut c).failed.is_empty());
    c.execute(Request::Undo { entry: Some(last - 1), confirm: false }).unwrap();
    assert_eq!(edit_of(&mut c, 1), Edit::default());
}

#[test]
fn starting_again_does_nothing_more() {
    let l = old();
    let mut c = upgraded(&l);
    move_to_library(&mut c);
    drop(c);
    drop(upgraded(&l));
    let before = files(&data(&l));
    for _ in 0..2 {
        let mut stages = 0;
        let mut c = Core::open_upgraded(&data(&l), &mut |_| {
            stages += 1;
            Ok(())
        })
        .unwrap();
        assert!(stages == 0 && !c.moves_to_library() && storage(&mut c) == Storage::Library);
    }
    assert!(files(&data(&l)) == before);
}

/// An error, such as a full disk, at each step of the work.
#[test]
fn an_error_at_any_step_leaves_the_old_catalogue_in_use() {
    for stop in STAGES {
        let l = old();
        let before = content(&data(&l));
        for _ in 0..3 {
            let e = Core::open_upgraded(&data(&l), &mut |s| match s == stop {
                true => Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into()),
                false => Ok(()),
            })
            .err()
            .unwrap();
            assert!(e.code == Code::UpgradeFailed && e.message.contains("Disque plein"), "{stop:?}: {e}");
            assert_eq!((version(&db(&l)), content(&data(&l)) == before), (4, true), "{stop:?}");
            assert_eq!(Core::open(&data(&l), Origin::Mcp).err().unwrap().code, Code::NeedsUpgrade);
            assert!(files(&l.root()).keys().all(|p| p.extension().is_none_or(|e| e != "part")), "{stop:?}: nothing left behind");
        }
        assert!(std::fs::read_to_string(data(&l).join(migrate::JOURNAL)).unwrap().contains(&format!("failed at {stop:?}")));
        drop(upgraded(&l));
        assert_eq!(content(&data(&l)), before);
        assert_eq!(migrate::kept(&data(&l)).len(), 1, "{stop:?}: the same copy is not kept again and again");
    }
}

/// The files as a power cut would leave them at each step, and after the last one.
#[test]
fn a_cut_at_any_step_leaves_one_whole_catalogue() {
    let l = old();
    let before = content(&data(&l));
    let mut cuts = vec![];
    migrate::upgrade(&data(&l), &mut |s| {
        let to = l.path(&format!("cut-{}/catalogue", cuts.len()));
        for (p, bytes) in files(&data(&l)) {
            let p = to.join(p.strip_prefix(data(&l)).unwrap());
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
        cuts.push((s, to));
        Ok(())
    })
    .unwrap();
    assert_eq!(cuts.len(), STAGES.len() + 1);
    for (s, dir) in cuts {
        // A copy half written is not taken for a whole one.
        std::fs::create_dir_all(dir.join("versions")).unwrap();
        for p in ["migration.part", "versions/catalogue-v4-20260101-000000-000.part"] {
            std::fs::write(dir.join(p), b"SQLite format 3\0 half").unwrap();
        }
        assert_eq!((version(&db_in(&dir)), content(&dir) == before), (if s == Stage::Done { 5 } else { 4 }, true), "{s:?}");
        drop(Core::open_upgraded(&dir, &mut quiet).unwrap_or_else(|e| panic!("{s:?}: {e}")));
        assert_eq!((version(&db_in(&dir)), content(&dir) == before), (5, true), "{s:?}");
        assert_eq!(migrate::kept(&dir).len(), 1, "{s:?}");
        assert!(files(&dir).keys().all(|p| p.extension().is_none_or(|e| e != "part")), "{s:?}: cleaned");
    }
}

fn db_in(dir: &Path) -> PathBuf {
    dir.join("catalogue.db")
}

#[test]
fn a_full_disk_is_noticed_before_anything_is_written() {
    let l = old();
    let before = files(&data(&l));
    let e = migrate::upgrade_with(&data(&l), &mut quiet, &|_| Some(3 << 20)).unwrap_err();
    let e = e.downcast_ref::<Error>().unwrap();
    assert!(e.code == Code::DiskFull && e.message.contains("3 Mo libres"), "{e}");
    assert!(files(&data(&l)) == before);
    // Unknown is not full.
    migrate::upgrade_with(&data(&l), &mut quiet, &|_| None).unwrap();
}

#[test]
fn a_catalogue_in_use_is_not_upgraded() {
    let l = old();
    let before = files(&data(&l));
    let other = std::fs::File::create(data(&l).join("catalogue.lock")).unwrap();
    other.lock_shared().unwrap();
    let e = Core::open_upgraded(&data(&l), &mut quiet).err().unwrap();
    assert!(e.code == Code::Busy && e.message.contains("Fermez"), "{e}");
    assert!(files(&data(&l)) == before);
    drop(other);
    upgraded(&l);
}

/// Some other tool writes to it without knowing our locks.
#[test]
fn a_change_made_meanwhile_is_not_lost() {
    let l = old();
    let mut other = None;
    let e = Core::open_upgraded(&data(&l), &mut |s| {
        if s == Stage::Verify {
            let c = Connection::open(db(&l)).unwrap();
            c.execute("UPDATE contexts SET json = '{\"late\":1}'", []).unwrap();
            other = Some(c);
        }
        Ok(())
    })
    .err()
    .unwrap();
    assert!(matches!(e.code, Code::Busy | Code::UpgradeFailed), "{e}");
    drop(other);
    assert_eq!(version(&db(&l)), 4);
    upgraded(&l);
    assert!(content(&data(&l)).contains("late"));
}

#[test]
#[ignore = "started by other tests"]
fn helper_opens_the_catalogue() {
    let dir = PathBuf::from(std::env::var("UPGRADE_DIR").unwrap());
    let mut c = Core::open_upgraded(&dir, &mut quiet).unwrap();
    assert_eq!(photos(&mut c).len(), 5);
}

#[test]
fn programs_starting_together_upgrade_it_once() {
    let l = old();
    let start = || {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(["helper_opens_the_catalogue", "--exact", "--ignored"]).env("UPGRADE_DIR", data(&l)).stdout(std::process::Stdio::null());
        c.spawn().unwrap()
    };
    let mut all: Vec<_> = (0..4).map(|_| start()).collect();
    assert!(all.iter_mut().all(|c| c.wait().unwrap().success()));
    assert_eq!((version(&db(&l)), migrate::kept(&data(&l)).len()), (5, 1));
    let log = std::fs::read_to_string(data(&l).join(migrate::JOURNAL)).unwrap();
    assert_eq!(log.matches(": done").count(), 1, "{log}");
}

#[test]
fn a_newer_catalogue_is_refused_and_left_alone() {
    for (newer, mode) in [(catalog::VERSION + 1, "sidecars"), (999, "library")] {
        let l = old();
        {
            let c = Connection::open(db(&l)).unwrap();
            c.execute_batch(&format!("PRAGMA user_version = {newer}; INSERT OR REPLACE INTO settings VALUES ('storage', '{mode}')")).unwrap();
            // Still in the log.
            let at = l.path("newer");
            std::fs::create_dir_all(at.join("sauvegardes")).unwrap();
            for f in ["catalogue.db", "catalogue.db-wal"] {
                std::fs::copy(data(&l).join(f), at.join(f)).unwrap();
            }
        }
        let dir = l.path("newer");
        std::fs::copy(db(&l), dir.join("sauvegardes/catalogue-20270101-000000-000.db")).unwrap();
        let before = files(&dir);
        for origin in [Origin::Gui, Origin::Cli, Origin::Mcp] {
            let e = Core::open(&dir, origin).err().unwrap();
            assert!(e.code == Code::NewerVersion && e.message.contains("Mettez l'application à jour") && !e.message.contains("supprimer"), "{e}");
        }
        assert_eq!(Core::open_upgraded(&dir, &mut quiet).err().unwrap().code, Code::NewerVersion);
        assert_eq!(Core::replace_other_version(&dir, Origin::Gui).err().unwrap().code, Code::NewerVersion, "never deleted");
        assert!(catalog::backups(&dir).is_empty());
        assert!(files(&dir) == before);
    }
}

#[test]
fn a_damaged_older_catalogue_comes_back_from_its_backup() {
    let l = old();
    let b = data(&l).join("sauvegardes/catalogue-20261220-080000-000.db");
    write_v4(&b, &l.path("photos"));
    let _ = std::fs::remove_file(data(&l).join("catalogue.db-wal"));
    let sound = std::fs::read(db(&l)).unwrap();
    let mut holes = sound;
    holes[4096..].chunks_mut(4096).step_by(2).for_each(|page| page[..200].fill(0xff));
    std::fs::write(db(&l), &holes).unwrap();
    let e = Core::open_upgraded(&data(&l), &mut quiet).err().unwrap();
    assert!(e.code == Code::Damaged && e.message.contains("1 sauvegarde"), "{e}");
    assert!(std::fs::read(db(&l)).unwrap() == holes, "left as it was");
    let mut stages = vec![];
    let (mut c, _) = Core::recover_with(&data(&l), &RecoverFrom::Latest, &mut |s| {
        stages.push(s);
        Ok(())
    })
    .unwrap();
    assert_eq!(stages.last(), Some(&Stage::Done));
    assert_eq!((photos(&mut c).len(), edit_of(&mut c, 2)), (5, exposure(1.5)));
    assert!(c.moves_to_library());
}

// ---------------------------------------------------------------- place of the edits

#[test]
fn new_catalogues_keep_the_edits_to_themselves() {
    let l = Lab::new(&[1500]);
    let mut c = Core::open(&data(&l), Origin::Gui).unwrap();
    assert!(storage(&mut c) == Storage::Library && !c.moves_to_library());
    c.execute(Request::Import(ImportRequest::in_place(l.path("photos")))).unwrap();
    let id = photos(&mut c)[0].id;
    rate(&mut c, id, 4);
    assert_eq!(tree(&l.path("photos")).len(), 1, "no file beside the photo");
    drop(c);
    assert_eq!(photos(&mut Core::open(&data(&l), Origin::Mcp).unwrap())[0].marks.rating, 4);
}

#[test]
fn the_edits_move_once_and_take_what_changed_outside() {
    let l = old();
    // By another program, since the last start.
    exposure(-1.0).save_sidecar(&l.path("photos/DSC0.ARW")).unwrap();
    let before = files(&l.path("photos"));
    let mut c = upgraded(&l);
    assert!(c.moves_to_library() && storage(&mut c) == Storage::Sidecars);
    assert!(move_to_library(&mut c).failed.is_empty());
    assert_eq!((storage(&mut c), c.moves_to_library(), edit_of(&mut c, 1)), (Storage::Library, false, exposure(-1.0)));
    rate(&mut c, 1, 1);
    assert!(files(&l.path("photos")) == before, "the files stay, and are no longer updated");
    // Who chooses the sidecars afterwards keeps them.
    c.execute(Request::ChangeStorage { to: Storage::Sidecars }).unwrap();
    drop(c);
    let mut c = upgraded(&l);
    assert!(storage(&mut c) == Storage::Sidecars && !c.moves_to_library());
    drop(c);
    // Even when an older catalogue comes back.
    let old = migrate::kept(&data(&l)).into_iter().find(|k| k.version == 4).unwrap();
    migrate::take_back(&data(&l), &old.path).unwrap();
    let mut c = upgraded(&l);
    assert!(storage(&mut c) == Storage::Sidecars && !c.moves_to_library());
}

#[test]
fn a_catalogue_that_had_the_edits_does_not_read_the_sidecars() {
    let l = old();
    Connection::open(db(&l)).unwrap().execute("INSERT INTO settings VALUES ('storage', 'library')", []).unwrap();
    exposure(-1.0).save_sidecar(&l.path("photos/DSC0.ARW")).unwrap();
    let mut c = upgraded(&l);
    assert!(!c.moves_to_library() && storage(&mut c) == Storage::Library);
    assert_eq!(edit_of(&mut c, 1), exposure(0.7));
}

/// A disk that is not there, a sidecar that cannot be read.
#[test]
fn edits_of_unreachable_photos_are_kept() {
    let l = old();
    std::fs::rename(l.path("photos/DSC0.ARW"), l.path("elsewhere.ARW")).unwrap();
    std::fs::rename(sidecar_path(&l.path("photos/DSC0.ARW")), l.path("elsewhere.json")).unwrap();
    std::fs::write(sidecar_path(&l.path("photos/DSC1.ARW")), "{ half").unwrap();
    let mut c = upgraded(&l);
    let r = move_to_library(&mut c);
    assert_eq!((r.storage, r.failed.iter().map(|f| f.photo).collect::<Vec<_>>()), (Storage::Library, vec![1, 2]), "{r:?}");
    let check = |c: &mut Core| {
        assert_eq!((edit_of(c, 1), edit_of(c, 2)), (exposure(0.7), exposure(1.5)));
        assert_eq!(photos(c).iter().filter(|p| p.marks.rating == 4).count(), 2);
    };
    check(&mut c);
    // The disk comes back.
    std::fs::rename(l.path("elsewhere.ARW"), l.path("photos/DSC0.ARW")).unwrap();
    std::fs::rename(l.path("elsewhere.json"), sidecar_path(&l.path("photos/DSC0.ARW"))).unwrap();
    c.execute(Request::Refresh).unwrap();
    check(&mut c);
    assert_eq!(std::fs::read_to_string(sidecar_path(&l.path("photos/DSC1.ARW"))).unwrap(), "{ half");
}

#[test]
fn a_move_that_cannot_finish_is_tried_again_later() {
    let l = old();
    let mut c = upgraded(&l);
    // Stopped, as when the application closes.
    let Response::StorageChanged(r) = c.execute_with(Request::ChangeStorage { to: Storage::Library }, &mut |_| false).unwrap() else { panic!() };
    assert!(r.cancelled && storage(&mut c) == Storage::Sidecars && c.moves_to_library());
    let import = std::fs::File::create(data(&l).join("import.lock")).unwrap();
    import.lock().unwrap();
    assert_eq!(c.execute(Request::ChangeStorage { to: Storage::Library }).unwrap_err().code, Code::Busy);
    drop(import);
    // Meanwhile everything works as before.
    rate(&mut c, 3, 5);
    assert!(std::fs::read_to_string(sidecar_path(&l.path("photos/DSC2.ARW"))).unwrap().contains("\"rating\": 5"));
    drop(c);
    let mut c = upgraded(&l);
    assert!(c.moves_to_library());
    // The user would rather not.
    c.execute(Request::ChangeStorage { to: Storage::Sidecars }).unwrap();
    assert!(!c.moves_to_library() && storage(&mut c) == Storage::Sidecars);
    drop(c);
    assert!(!upgraded(&l).moves_to_library());
}

// ---------------------------------------------------------------- going back

#[test]
fn going_back_to_an_older_catalogue_and_forth() {
    let l = old();
    let mut c = upgraded(&l);
    move_to_library(&mut c);
    rate(&mut c, 5, 5); // later work
    drop(c);
    let old = migrate::kept(&data(&l)).remove(0);
    let bytes = std::fs::read(&old.path).unwrap();
    let current = migrate::take_back(&data(&l), &old.path).unwrap();
    assert!(std::fs::read(db(&l)).unwrap() == bytes, "as an older program expects it");
    assert!(std::fs::read(&old.path).unwrap() == bytes, "and still kept");
    let kept = migrate::kept(&data(&l));
    assert_eq!(kept.iter().map(|k| (k.version, k.program.as_deref())).collect::<Vec<_>>(), [(5, Some(env!("CARGO_PKG_VERSION"))), (4, Some("0.1.0"))]);
    assert_eq!(kept[0].path, current);
    let mut c = upgraded(&l);
    assert_eq!(photos(&mut c)[4].marks.rating, 0, "later work is not in it");
    assert!(c.moves_to_library());
    move_to_library(&mut c);
    assert_eq!(edit_of(&mut c, 2), exposure(1.5));
    drop(c);
    migrate::take_back(&data(&l), &current).unwrap();
    let mut c = upgraded(&l);
    assert_eq!((photos(&mut c)[4].marks.rating, storage(&mut c)), (5, Storage::Library), "but it was not lost");
    drop(c);
    assert_eq!(migrate::kept(&data(&l)).len(), 3);
    // The same content is kept once.
    migrate::take_back(&data(&l), &current).unwrap();
    assert!(migrate::kept(&data(&l)).len() <= 4);
}

#[test]
fn going_back_stops_without_harm() {
    let l = old();
    let mut c = upgraded(&l);
    rate(&mut c, 5, 5);
    drop(c);
    let old = migrate::kept(&data(&l)).remove(0).path;
    let before = content(&data(&l));
    for stop in [Stage::Copy, Stage::Kept, Stage::Close, Stage::Replace] {
        let r = migrate::take_back_with(&data(&l), &old, &mut |s| if s == stop { anyhow::bail!("stopped") } else { Ok(()) }, &|_| None);
        assert!(r.is_err());
        assert_eq!((version(&db(&l)), content(&data(&l)) == before), (5, true), "{stop:?}");
    }
    assert!(migrate::take_back_with(&data(&l), &old, &mut quiet, &|_| Some(0)).is_err());
    std::fs::write(&old, b"SQLite format 3\0 damaged").unwrap();
    assert!(migrate::take_back(&data(&l), &old).is_err());
    assert!(migrate::take_back(&data(&l), &l.path("photos/DSC0.ARW")).is_err(), "only what was kept");
    assert_eq!(content(&data(&l)), before);
}

// ---------------------------------------------------------------- second folder

#[test]
fn backups_also_go_to_a_second_folder() {
    let l = Lab::new(&[1500]);
    let second = l.path("other disk");
    std::fs::create_dir_all(&second).unwrap();
    // Files of the user: a catalogue among them, and one with nearly the same name.
    let own = ["catalogue.db", "catalogue-2020.db", "catalogue-20200101-000000-000 (copie).db", "notes.txt", "catalogue-20200101-000000-000.txt"];
    let mut c = l.app();
    drop(Core::open(&data(&l), Origin::Gui).unwrap());
    let sample = catalog::backups(&data(&l)).remove(0);
    own.iter().for_each(|f| assert!(std::fs::copy(&sample, second.join(f)).unwrap() > 0));
    Backups { second_folder: Some(second.clone()) }.save(&l.path("preferences")).unwrap();
    let ours = || {
        let mut v: Vec<_> = tree(&second).into_keys().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).filter(|n| !own.contains(&n.as_str())).collect();
        v.sort();
        v
    };
    for _ in 0..12 {
        c.execute(Request::Backup).unwrap();
    }
    assert!(c.warnings().is_empty());
    let main: Vec<_> = tree(&data(&l).join("sauvegardes")).into_keys().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert!((3..=4).contains(&ours().len()) && ours().iter().all(|n| main.contains(n)), "same rotation: {:?} {main:?}", ours());
    assert!(own.iter().all(|f| second.join(f).is_file()));

    // Not there: a warning, and the backup is made all the same.
    let away = l.path("unplugged");
    std::fs::rename(&second, &away).unwrap();
    let Response::BackedUp { path } = c.execute(Request::Backup).unwrap() else { panic!() };
    assert!(path.is_file() && !second.exists());
    let w = c.warnings();
    assert!(w.len() == 1 && w[0].contains("second dossier") && w[0].contains("introuvable"), "{w:?}");
    std::fs::rename(&away, &second).unwrap();

    // Everything of the library is lost, except this folder.
    c.execute(Request::Backup).unwrap();
    drop(c);
    std::fs::remove_dir_all(data(&l)).unwrap();
    let e = Core::open(&data(&l), Origin::Gui).err().unwrap();
    assert!(e.code == Code::Damaged && e.message.contains("sauvegarde(s) disponible(s)"), "{e}");
    let (mut c, _) = Core::recover(&data(&l), &RecoverFrom::Latest, Origin::Gui).unwrap();
    assert_eq!(photos(&mut c).len(), 1);
}

/// Exports go on with the sidecars, which are then right; or say what to do.
#[test]
fn the_command_line_never_upgrades() {
    let l = old();
    let run = || {
        let c = Command::new(env!("CARGO_BIN_EXE_chambre-noire-cli")).env("CHAMBRE_NOIRE_DIR", l.root()).args(["--engine", "cpu", "-f", "png", "-o"]).arg(l.path("out")).arg(l.path("photos/DSC4.dng")).output().unwrap();
        (c.status.success(), String::from_utf8_lossy(&c.stderr).into_owned())
    };
    let (ok, text) = run();
    assert!(ok, "{text}");
    Connection::open(db(&l)).unwrap().execute("INSERT INTO settings VALUES ('storage', 'library')", []).unwrap();
    let (ok, text) = run();
    assert!(!ok && text.contains("Ouvrez l'application Chambre noire une fois"), "{text}");
    assert_eq!(version(&db(&l)), 4);
}

/// `cargo test --test upgrade -- --ignored --nocapture time_for`
#[test]
#[ignore = "a measure"]
fn time_for_ten_thousand_photos() {
    let l = old();
    Connection::open(db(&l)).unwrap().execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 10 UNION ALL SELECT i + 1 FROM n WHERE i < 10009)
         INSERT INTO photos(id, path, path_key, name, camera, lens, added, rating) SELECT i, 'x' || i, 'x' || i, 'x' || i, '', '', 0, 3 FROM n;
         INSERT INTO edits(id, json, automatic, embedded, edited, at) SELECT p.id, e.json, 0, 0, 1, 0 FROM photos p, edits e WHERE e.id = 1 AND p.id >= 10;
         INSERT INTO changes(entry, tbl, key, op, new) SELECT 1, 'edits', id, 'I', json FROM edits WHERE id >= 10;",
    ).unwrap();
    let t = std::time::Instant::now();
    let mut last = t;
    let mut c = Core::open_upgraded(&data(&l), &mut |s| {
        println!("{s:?}: {:?} since the previous step", last.elapsed());
        last = std::time::Instant::now();
        Ok(())
    })
    .unwrap();
    println!("open after {:?}, {} MB", t.elapsed(), std::fs::metadata(db(&l)).unwrap().len() >> 20);
    let t = std::time::Instant::now();
    let missing = move_to_library(&mut c).failed.len();
    println!("moved in {:?}, {missing} photos not found", t.elapsed());
}
