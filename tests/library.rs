//! Library rules: catalogue, import, collections, edits, journal. Every test works in its own
//! temporary folder; originals are hashed before and after.
mod common;
use chambre_noire::catalog::{self, RecoverFrom};
use chambre_noire::core::*;
use chambre_noire::export;
use chambre_noire::import::{Gathering, ImportReport, ImportRequest, Stopped};
use chambre_noire::media::full_hash;
use chambre_noire::params::{Edit, Preset, Tone, WhiteBalance, sidecar_path};
use chambre_noire::sidecar::{Flag, Label, Sidecar};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- fixtures

/// Little-endian TIFF directory at `at`; returns its bytes, data included.
fn ifd(at: u32, tags: &[(u16, u16, Vec<u8>)]) -> Vec<u8> {
    let mut head = (tags.len() as u16).to_le_bytes().to_vec();
    let mut data: Vec<u8> = vec![];
    let base = at + 2 + 12 * tags.len() as u32 + 4;
    for (tag, ty, v) in tags {
        let size = match ty {
            3 => 2,
            4 => 4,
            5 => 8,
            _ => 1,
        };
        head.extend(tag.to_le_bytes());
        head.extend(ty.to_le_bytes());
        head.extend((v.len() as u32 / size).to_le_bytes());
        if v.len() <= 4 {
            let mut v = v.clone();
            v.resize(4, 0);
            head.extend(v);
        } else {
            head.extend((base + data.len() as u32).to_le_bytes());
            data.extend(v);
        }
    }
    head.extend([0; 4]);
    head.extend(data);
    head
}

struct Shot<'a> {
    model: &'a str,
    lens: &'a str,
    iso: u16,
    date: &'a str,
    xmp: Option<String>,
    /// Makes the content unique.
    seed: u32,
}

impl Default for Shot<'_> {
    fn default() -> Self {
        Shot { model: "ILCE-7M4", lens: "FE 35mm F1.4 GM", iso: 400, date: "2025:06:01 10:00:00", xmp: None, seed: 0 }
    }
}

/// Smallest file our metadata reader accepts, with a GPS position (12.3456, 65.4321).
fn raw(s: &Shot) -> Vec<u8> {
    let z = |s: &str| [s.as_bytes(), b"\0"].concat();
    let r = |n: u32, d: u32| [n.to_le_bytes(), d.to_le_bytes()].concat();
    let root = |exif: u32, gps: u32| {
        let mut tags = vec![(0x010f, 2, z("SONY")), (0x0110, 2, z(s.model))];
        if let Some(x) = &s.xmp {
            tags.push((0x02bc, 1, x.as_bytes().to_vec()));
        }
        tags.extend([(0x8769, 4, exif.to_le_bytes().to_vec()), (0x8825, 4, gps.to_le_bytes().to_vec())]);
        ifd(8, &tags)
    };
    let exif_at = 8 + root(0, 0).len() as u32;
    let exif = ifd(exif_at, &[
        (0x829a, 5, r(1, 800)),
        (0x829d, 5, r(28, 10)),
        (0x8827, 3, s.iso.to_le_bytes().to_vec()),
        (0x9003, 2, z(s.date)),
        (0x920a, 5, r(35, 1)),
        (0xa434, 2, z(s.lens)),
    ]);
    let gps_at = exif_at + exif.len() as u32;
    let coordinate = |v: u32| [r(v / 10000, 1), r(0, 1), r(v % 10000, 10000)].concat();
    let gps = ifd(gps_at, &[
        (1, 2, z("N")),
        (2, 5, coordinate(123456)),
        (3, 2, z("E")),
        (4, 5, coordinate(654321)),
    ]);
    [b"II*\0\x08\0\0\0".to_vec(), root(exif_at, gps_at), exif, gps, s.seed.to_le_bytes().to_vec()].concat()
}

struct Lab {
    dir: tempfile::TempDir,
}

impl Lab {
    fn new() -> Lab {
        Lab { dir: tempfile::tempdir().unwrap() }
    }
    fn path(&self, p: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(p)
    }
    fn write(&self, p: &str, bytes: &[u8]) -> PathBuf {
        let p = self.path(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, bytes).unwrap();
        p
    }
    /// `n` different photos named `DSC0.ARW`...
    fn photos(&self, folder: &str, n: u32) {
        for i in 0..n {
            let date = format!("2025:06:{:02} 10:00:00", 1 + i % 28);
            self.write(&format!("{folder}/DSC{i}.ARW"), &raw(&Shot { seed: i, date: &date, ..Default::default() }));
        }
    }
    fn core(&self, origin: Origin) -> Core {
        common::open_beside_photos(&self.path("data"), origin)
    }
    /// Library of `n` photos added in place.
    fn library(&self, n: u32) -> Core {
        self.photos("photos", n);
        let mut c = self.core(Origin::Gui);
        assert_eq!(import(&mut c, ImportRequest::in_place(self.path("photos"))).added.len(), n as usize);
        c
    }
}

/// Hash of each RAW file below a folder.
fn originals(dir: &Path) -> BTreeMap<PathBuf, String> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        if e.path().is_dir() {
            out.extend(originals(&e.path()));
        } else if chambre_noire::raw::is_raw(&e.path()) {
            out.insert(e.path(), full_hash(&e.path()).unwrap());
        }
    }
    out
}

/// Every file below a folder, whatever it is.
fn tree(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        if e.path().is_dir() { out.extend(tree(&e.path())) } else { out.push(e.path()) }
    }
    out.sort();
    out
}

fn import(c: &mut Core, r: ImportRequest) -> ImportReport {
    match c.execute(Request::Import(r)).unwrap() {
        Response::Imported(r) => r,
        r => panic!("{r:?}"),
    }
}

fn photos_by(c: &mut Core, filter: Filter, sort: Sort) -> Vec<Photo> {
    match c.execute(Request::Photos { filter, sort, offset: 0, limit: None }).unwrap() {
        Response::Photos { photos, total } => {
            assert_eq!(total, photos.len());
            photos
        }
        r => panic!("{r:?}"),
    }
}

fn photos(c: &mut Core, filter: Filter) -> Vec<Photo> {
    photos_by(c, filter, Sort::default())
}

fn names(c: &mut Core, filter: Filter) -> Vec<String> {
    photos(c, filter).into_iter().map(|p| p.name).collect()
}

fn ids(c: &mut Core) -> Vec<Id> {
    photos(c, everything()).iter().map(|p| p.id).collect()
}

fn everything() -> Filter {
    Filter { flags: vec![Flag::None, Flag::Picked, Flag::Rejected], ..Default::default() }
}

fn changed(c: &mut Core, r: Request) -> Changed {
    match c.execute(r).unwrap() {
        Response::Changed(c) => c,
        r => panic!("{r:?}"),
    }
}

fn mark(photos: Vec<Id>) -> Request {
    Request::Mark { photos: photos.into(), rating: None, flag: None, label: None, add_keywords: vec![], remove_keywords: vec![] }
}

fn rate(photos: Vec<Id>, n: u8) -> Request {
    let mut r = mark(photos);
    if let Request::Mark { rating, .. } = &mut r {
        *rating = Some(n);
    }
    r
}

fn edit(exposure: f32) -> Edit {
    Edit { tone: Tone { exposure, ..Default::default() }, ..Default::default() }
}

fn set(photo: Id, edit: Option<Edit>, approval: Option<String>) -> Request {
    Request::SetEdits { edits: vec![SetEdit { photo, edit, approval }], automatic: false }
}

fn get(c: &mut Core, photo: Id) -> (Edit, bool, bool) {
    match c.execute(Request::GetEdit { photo }).unwrap() {
        Response::Edit { edit, saved, automatic, .. } => (edit, saved, automatic),
        r => panic!("{r:?}"),
    }
}

fn undo(c: &mut Core, entry: Option<Id>) -> Result<Response, Error> {
    c.execute(Request::Undo { entry, confirm: false })
}

fn created(r: Response) -> Id {
    match r {
        Response::Created { id, .. } => id,
        r => panic!("{r:?}"),
    }
}

fn collection(c: &mut Core, parent: Option<Id>, name: &str, photos: Vec<Id>) -> Id {
    created(c.execute(Request::CreateCollection { name: name.into(), parent, photos: Some(photos.into()) }).unwrap())
}

fn group(c: &mut Core, parent: Option<Id>, name: &str) -> Id {
    created(c.execute(Request::CreateGroup { name: name.into(), parent }).unwrap())
}

fn nodes(c: &mut Core) -> Vec<Node> {
    match c.execute(Request::Collections).unwrap() {
        Response::Collections { nodes } => nodes,
        r => panic!("{r:?}"),
    }
}

/// Photos of a collection or group, in its order.
fn within(c: &mut Core, node: Id) -> Vec<Id> {
    photos_by(c, Filter { node: Some(node), ..Default::default() }, Sort { key: SortKey::Manual, descending: false }).iter().map(|p| p.id).collect()
}

/// Tree and photos, to compare.
fn whole(c: &mut Core) -> Vec<(Node, Vec<Id>)> {
    nodes(c).into_iter().map(|n| { let p = within(c, n.id); (n, p) }).collect()
}

fn move_to(node: Id, to: Destination, before: Option<Id>) -> Request {
    Request::MoveNode { node, to: Some(to), before }
}

fn refresh(c: &mut Core) -> RefreshReport {
    match c.execute(Request::Refresh).unwrap() {
        Response::Refreshed(r) => r,
        r => panic!("{r:?}"),
    }
}

// ---------------------------------------------------------------- photos

#[test]
fn metadata_filters_and_sorting() {
    let l = Lab::new();
    l.write("p/a.ARW", &raw(&Shot { iso: 100, date: "2025:01:01 08:00:00", ..Default::default() }));
    l.write("p/b.ARW", &raw(&Shot { iso: 3200, model: "ILCE-7M5", date: "2025:02:01 08:00:00", ..Default::default() }));
    l.write("p/Été.ARW", &raw(&Shot { iso: 800, lens: "FE 200-600mm", date: "2024:07:14 08:00:00", ..Default::default() }));
    l.write("p/notes.txt", b"x");
    let mut c = l.core(Origin::Gui);
    let r = import(&mut c, ImportRequest::in_place(l.path("p")));
    assert_eq!((r.added.len(), r.unsupported.len(), r.warnings.len()), (3, 1, 0));

    let all = photos(&mut c, Filter::default());
    let a = &all[1];
    assert_eq!((a.name.as_str(), a.shot.camera.as_str(), a.shot.iso), ("a.ARW", "Sony ILCE-7M4", Some(100)));
    assert_eq!((a.shot.focal, a.shot.aperture, a.shot.shutter), (Some(35.0), Some(2.8), Some(1.0 / 800.0)));
    assert_eq!(a.shot.taken.as_deref(), Some("2025-01-01 08:00:00"));

    let f = Filter::default;
    assert_eq!(names(&mut c, f()), ["Été.ARW", "a.ARW", "b.ARW"], "by date");
    assert_eq!(names(&mut c, Filter { text: Some("ete".into()), ..f() }), ["Été.ARW"]);
    assert_eq!(names(&mut c, Filter { iso_min: Some(200), iso_max: Some(1000), ..f() }), ["Été.ARW"]);
    assert_eq!(names(&mut c, Filter { cameras: vec!["Sony ILCE-7M5".into()], ..f() }), ["b.ARW"]);
    assert_eq!(names(&mut c, Filter { lenses: vec!["FE 200-600mm".into()], ..f() }), ["Été.ARW"]);
    assert_eq!(names(&mut c, Filter { from: Some("2025-01-01".into()), to: Some("2025-01-01".into()), ..f() }), ["a.ARW"]);
    let by_iso = photos_by(&mut c, f(), Sort { key: SortKey::Iso, descending: true });
    assert_eq!(by_iso.iter().map(|p| p.shot.iso.unwrap()).collect::<Vec<_>>(), [3200, 800, 100]);

    let id = a.id;
    let m = Request::Mark {
        photos: vec![id].into(),
        rating: Some(4),
        flag: Some(Flag::Picked),
        label: Some(Label::Green),
        add_keywords: vec!["Forêt".into(), " foret ".into(), "Brume".into()],
        remove_keywords: vec![],
    };
    assert_eq!(changed(&mut c, m.clone()).photos, [id]);
    assert_eq!(changed(&mut c, m).entry, None, "nothing left to change");
    assert_eq!(names(&mut c, Filter { keywords: vec!["foret".into()], rating_min: Some(4), labels: vec![Label::Green], flags: vec![Flag::Picked], ..f() }), ["a.ARW"]);
    assert_eq!(names(&mut c, Filter { text: Some("brume a.arw".into()), ..f() }), ["a.ARW"]);
    assert!(c.execute(rate(vec![id], 6)).is_err());

    let Response::Facets(x) = c.execute(Request::Facets).unwrap() else { panic!() };
    assert_eq!((x.total, x.cameras.len(), x.lenses.len(), x.keywords.len()), (3, 2, 2, 2));

    // Rejected photos are hidden, not gone.
    let mut r = mark(vec![id]);
    if let Request::Mark { flag, .. } = &mut r {
        *flag = Some(Flag::Rejected);
    }
    changed(&mut c, r);
    assert_eq!(photos(&mut c, f()).len(), 2);
    assert_eq!(photos(&mut c, everything()).len(), 3);
}

#[test]
fn gps_never_reaches_the_catalogue() {
    let l = Lab::new();
    let mut c = l.library(2);
    let id = ids(&mut c)[0];
    changed(&mut c, set(id, Some(edit(1.0)), None));
    let r = c.execute(Request::History { filter: everything(), automatic: None, offset: 0, limit: None }).unwrap();
    let json = serde_json::to_string(&r).unwrap().to_lowercase();
    assert!(!json.contains("gps") && !json.contains("latitude") && !json.contains(&*l.path("").to_string_lossy()));
    c.execute(Request::Backup).unwrap();
    drop(c);
    for f in tree(&l.path("data")) {
        let b = std::fs::read(&f).unwrap();
        assert!(!b.windows(3).any(|w| w.eq_ignore_ascii_case(b"gps")), "{}", f.display());
    }
}

#[test]
fn moved_files_are_flagged_then_relinked() {
    let l = Lab::new();
    let mut c = l.library(3);
    let all = ids(&mut c);
    changed(&mut c, rate(all.clone(), 3));
    std::fs::create_dir(l.path("elsewhere")).unwrap();
    // Moved and renamed, without its sidecar.
    std::fs::rename(l.path("photos/DSC1.ARW"), l.path("elsewhere/renamed.ARW")).unwrap();
    std::fs::rename(l.path("photos/DSC2.ARW"), l.path("elsewhere/DSC2.ARW")).unwrap();
    assert_eq!(refresh(&mut c).missing, [all[1], all[2]]);
    assert_eq!(names(&mut c, Filter { missing: Some(true), ..Default::default() }), ["DSC1.ARW", "DSC2.ARW"]);
    let r = changed(&mut c, rate(vec![all[0], all[1]], 5));
    assert_eq!((r.photos, r.failed.len()), (vec![all[0]], 1), "a missing photo does not block the others");

    let Response::Relinked { photos: found, still_missing, entry, .. } = c.execute(Request::Relink { folder: l.path("elsewhere") }).unwrap() else { panic!() };
    assert_eq!((found.len(), still_missing), (2, 0));
    assert!(refresh(&mut c).missing.is_empty());
    let p = photos(&mut c, Filter { text: Some("renamed".into()), ..Default::default() }).remove(0);
    assert_eq!((p.id, p.marks.rating), (all[1], 3));
    assert_eq!(Sidecar::load(&l.path("elsewhere/renamed.ARW")).unwrap().unwrap().marks.rating, 3, "sidecar restored");
    undo(&mut c, entry).unwrap();
    assert_eq!(refresh(&mut c).missing.len(), 2);

    // One by one: another photo is refused unless accepted.
    let other = l.write("elsewhere/other.ARW", &raw(&Shot { seed: 99, ..Default::default() }));
    let one = |path: PathBuf, accept_different| Request::RelinkPhoto { photo: all[1], path, accept_different };
    assert_eq!(c.execute(one(other.clone(), false)).unwrap_err().code, Code::Invalid);
    c.execute(one(other, true)).unwrap();
}

#[test]
fn thumbnails_are_cached() {
    let l = Lab::new();
    let img = image::RgbImage::from_fn(900, 600, |x, _| image::Rgb([(x / 4) as u8, 80, 90]));
    let mut jpeg = vec![];
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode_image(&img).unwrap();
    // The preview follows its directory; orientation 6 is a quarter turn.
    let dir = |at: u32| {
        ifd(8, &[
            (0x0112, 3, 6u16.to_le_bytes().to_vec()),
            (0x0201, 4, at.to_le_bytes().to_vec()),
            (0x0202, 4, (jpeg.len() as u32).to_le_bytes().to_vec()),
        ])
    };
    let at = 8 + dir(0).len() as u32;
    l.write("p/a.ARW", &[b"II*\0\x08\0\0\0".to_vec(), dir(at), jpeg.clone()].concat());
    l.write("p/broken.ARW", b"not a photo");
    let mut c = l.core(Origin::Gui);
    assert_eq!(import(&mut c, ImportRequest::in_place(l.path("p"))).warnings.len(), 2, "kept despite unreadable data");
    let all = ids(&mut c);
    let thumbs = |c: &mut Core| match c.execute(Request::Thumbnails { photos: all.clone().into() }).unwrap() {
        Response::Thumbnails { thumbnails } => thumbnails,
        r => panic!("{r:?}"),
    };
    let t = thumbs(&mut c);
    let good = t.iter().position(|t| t.jpeg.is_some()).unwrap();
    assert!(t[1 - good].error.is_some());
    let size = image::load_from_memory(t[good].jpeg.as_ref().unwrap()).unwrap().to_rgb8().dimensions();
    assert_eq!(size.1, 512, "upright: {size:?}");
    let id = all[good];
    changed(&mut c, set(id, Some(edit(1.0)), None));
    assert!(!thumbs(&mut c)[good].current, "shows the unedited photo");
    assert!(c.store_thumbnail(id, &edit(1.0), &jpeg).unwrap());
    let shown = &thumbs(&mut c)[good];
    assert!(shown.current && shown.jpeg.as_ref() == Some(&jpeg));
    // The assistant and the interface share them.
    assert!(thumbs(&mut l.core(Origin::Mcp))[good].current);
    std::fs::remove_file(l.path("p/a.ARW")).unwrap();
    assert!(thumbs(&mut c)[good].jpeg.is_some(), "still visible when the file is missing");
    // Not in the backups of the catalogue, nor next to the photos.
    let Response::BackedUp { path } = c.execute(Request::Backup).unwrap() else { panic!() };
    assert!(l.path("data").join("vignettes.db").is_file() && !path.parent().unwrap().join("vignettes.db").exists());
}

// ---------------------------------------------------------------- import

#[test]
fn copy_sorts_by_date_and_verifies() {
    let l = Lab::new();
    l.write("card/DCIM/1/DSC1.ARW", &raw(&Shot { seed: 1, ..Default::default() }));
    // Same name, different photo, same day; and the first one again under another name.
    l.write("card/DCIM/2/DSC1.ARW", &raw(&Shot { seed: 2, ..Default::default() }));
    l.write("card/DCIM/2/copy.ARW", &raw(&Shot { seed: 1, ..Default::default() }));
    l.write("card/DCIM/2/DSC1.JPG", b"jpeg");
    l.write("card/DCIM/2/._DSC1.ARW", b"macOS junk");
    let before: Vec<_> = tree(&l.path("card")).iter().map(|p| (p.clone(), full_hash(p).unwrap())).collect();
    let mut c = l.core(Origin::Gui);
    let r = import(&mut c, ImportRequest::copy(l.path("card"), l.path("dest")));
    assert_eq!((r.added.len(), r.duplicates.len(), r.unsupported.len(), r.errors.len()), (2, 1, 1, 0));
    let day = l.path("dest/2025/2025-06-01");
    assert_eq!(tree(&l.path("dest")), [day.join("DSC1-1.ARW"), day.join("DSC1.ARW")]);
    for a in &r.added {
        assert_eq!(full_hash(&a.source).unwrap(), full_hash(&a.path).unwrap());
        assert_eq!(a.source.metadata().unwrap().modified().unwrap(), a.path.metadata().unwrap().modified().unwrap());
    }
    let r = import(&mut c, ImportRequest::copy(l.path("card"), l.path("dest")));
    assert_eq!((r.added.len(), r.duplicates.len(), r.entry), (0, 3, None));

    // Option off: everything is copied, under free names.
    let r = import(&mut c, ImportRequest { skip_duplicates: false, ..ImportRequest::copy(l.path("card"), l.path("dest")) });
    assert_eq!((r.added.len(), tree(&l.path("dest")).len(), photos(&mut c, everything()).len()), (3, 5, 5));

    let after: Vec<_> = tree(&l.path("card")).iter().map(|p| (p.clone(), full_hash(p).unwrap())).collect();
    assert_eq!(before, after, "card untouched");
    let inside = ImportRequest::copy(l.path("card"), l.path("card/new"));
    assert_eq!(c.execute(Request::Import(inside)).unwrap_err().code, Code::Invalid);
    assert!(!l.path("card/new").exists());
}

#[test]
fn same_samples_but_different_content_are_not_duplicates() {
    let l = Lab::new();
    // Only one byte differs, outside the fingerprinted samples.
    let mut b = vec![7u8; 1 << 20];
    l.write("card/a.ARW", &b);
    b[100_000] = 8;
    l.write("card/b.ARW", &b);
    let mut c = l.core(Origin::Gui);
    let r = import(&mut c, ImportRequest::copy(l.path("card"), l.path("dest")));
    assert_eq!((r.added.len(), r.duplicates.len()), (2, 0));
}

#[test]
fn in_place_import_writes_nothing_and_handles_duplicates() {
    let l = Lab::new();
    l.photos("photos", 2);
    std::fs::copy(l.path("photos/DSC0.ARW"), l.path("photos/zz.ARW")).unwrap();
    let before = tree(&l.path("photos"));
    let mut c = l.core(Origin::Gui);
    let r = import(&mut c, ImportRequest::in_place(l.path("photos")));
    assert_eq!((r.added.len(), r.duplicates.len()), (2, 1));
    let r = import(&mut c, ImportRequest { skip_duplicates: false, ..ImportRequest::in_place(l.path("photos")) });
    assert_eq!((r.added.len(), r.already.len()), (1, 2));
    assert_eq!(before, tree(&l.path("photos")));
}

#[test]
fn importing_a_lost_photo_again_brings_it_back() {
    let l = Lab::new();
    l.photos("card", 2);
    let mut c = l.core(Origin::Gui);
    import(&mut c, ImportRequest::copy(l.path("card"), l.path("dest")));
    let all = ids(&mut c);
    changed(&mut c, rate(all.clone(), 5));
    std::fs::remove_dir_all(l.path("dest")).unwrap();
    let r = import(&mut c, ImportRequest::copy(l.path("card"), l.path("new")));
    assert_eq!((r.relinked.len(), r.added.len()), (2, 0));
    let p = photos(&mut c, everything());
    assert!(p.len() == 2 && p.iter().all(|p| p.marks.rating == 5 && Path::new(&p.path).is_file()));
}

/// Skipping them would leave the only copy on a card about to be erased.
#[test]
fn photos_known_only_on_the_card_are_copied() {
    let l = Lab::new();
    l.photos("card", 2);
    let mut c = l.core(Origin::Gui);
    import(&mut c, ImportRequest::in_place(l.path("card")));
    let r = import(&mut c, ImportRequest::copy(l.path("card"), l.path("dest")));
    assert_eq!((r.relinked.len(), r.added.len(), r.duplicates.len()), (2, 0, 0));
    assert!(photos(&mut c, everything()).iter().all(|p| Path::new(&p.path).starts_with(l.path("dest"))));
    assert_eq!(originals(&l.path("dest")).len(), 2);
}

#[test]
fn cancelled_import_keeps_complete_photos_and_is_undone_as_one() {
    let l = Lab::new();
    l.photos("card", 6);
    let mut c = l.core(Origin::Gui);
    let mut calls = 0;
    let r = c.execute_with(Request::Import(ImportRequest::copy(l.path("card"), l.path("dest"))), &mut |p| {
        calls += 1;
        p.done < 3
    });
    let Response::Imported(r) = r.unwrap() else { panic!() };
    assert_eq!((r.added.len(), r.stopped, r.remaining.len()), (3, Some(Stopped::Cancelled), 3));
    assert_eq!(tree(&l.path("dest")).len(), 3);
    let r2 = import(&mut c, ImportRequest::copy(l.path("card"), l.path("dest")));
    assert_eq!((r2.added.len(), r2.duplicates.len()), (3, 3));
    undo(&mut c, None).unwrap();
    undo(&mut c, None).unwrap();
    assert!(ids(&mut c).is_empty());
    assert_eq!(originals(&l.path("dest")).len(), 6, "undoing an import leaves the files");
    assert_eq!(undo(&mut c, None).unwrap_err().code, Code::NotFound);
}

#[test]
fn files_and_folders_go_into_a_collection() {
    let l = Lab::new();
    l.photos("a", 3);
    l.write("b/seule.ARW", &raw(&Shot { seed: 50, ..Default::default() }));
    l.write("b/autre.ARW", &raw(&Shot { seed: 51, ..Default::default() }));
    l.write("b/film.mp4", b"film");
    let before = [originals(&l.path("a")), originals(&l.path("b"))];
    let mut c = l.core(Origin::Gui);
    let nodes = |c: &mut Core| {
        let Response::Collections { nodes } = c.execute(Request::Collections).unwrap() else { panic!() };
        nodes
    };
    let request = |paths: &[&str], copy_to: Option<PathBuf>, collection: Gathering| ImportRequest {
        sources: paths.iter().map(|p| l.path(p)).collect(),
        copy_to,
        skip_duplicates: true,
        collection: Some(collection),
    };
    // In place: a folder, one of its photos again, a single photo, a film, a missing file.
    let r = import(&mut c, request(&["a", "a/DSC1.ARW", "b/seule.ARW", "b/film.mp4", "absent.ARW"], None, Gathering::New(" Été ".into())));
    assert_eq!((r.added.len(), r.unsupported.len(), r.errors.len(), r.stopped), (4, 1, 1, None), "{r:?}");
    assert!(r.errors[0].path.ends_with("absent.ARW"));
    let n = nodes(&mut c);
    assert_eq!((n[0].name.as_str(), n[0].photos, Some(n[0].id)), ("Été", 4, r.collection));

    // Copied: those already in the library go into the collection too.
    let r = import(&mut c, request(&["a", "b/autre.ARW"], Some(l.path("copies")), Gathering::New("Copies".into())));
    assert_eq!((r.added.len(), r.relinked.len(), r.photos().len()), (1, 3, 4), "{r:?}");
    let r = import(&mut c, request(&["b"], None, Gathering::Existing(n[0].id)));
    assert_eq!((r.added.len(), r.duplicates.len(), r.already.len(), r.unsupported.len()), (0, 1, 1, 1), "{r:?}");
    assert_eq!(nodes(&mut c)[0].photos, 5);
    // One action to undo, photos and collection together.
    undo(&mut c, None).unwrap();
    assert_eq!(nodes(&mut c)[0].photos, 4);
    undo(&mut c, None).unwrap();
    assert_eq!((nodes(&mut c).len(), ids(&mut c).len()), (1, 4));

    // Refused before anything is done, and no collection for nothing.
    let refused = |c: &mut Core, r| c.execute(Request::Import(r)).unwrap_err().code;
    assert_eq!(refused(&mut c, request(&["b"], None, Gathering::New("ete".into()))), Code::Invalid);
    assert_eq!(refused(&mut c, request(&["b"], None, Gathering::New(" ".into()))), Code::Invalid);
    assert_eq!(refused(&mut c, request(&["b"], None, Gathering::Existing(999))), Code::NotFound);
    assert_eq!(refused(&mut c, request(&[], None, Gathering::New("Vide".into()))), Code::Invalid);
    let r = import(&mut c, request(&["b/film.mp4"], None, Gathering::New("Vide".into())));
    assert_eq!((r.collection, r.entry, r.unsupported.len()), (None, None, 1));
    assert_eq!((nodes(&mut c).len(), ids(&mut c).len()), (1, 4));

    // Cancelled: what was copied stays, in the collection.
    l.photos("c", 9);
    for i in 0..9 {
        l.write(&format!("c/DSC{i}.ARW"), &raw(&Shot { seed: 100 + i, ..Default::default() }));
    }
    let mut calls = 0;
    let r = c.execute_with(Request::Import(request(&["c"], Some(l.path("copies")), Gathering::New("Carte".into()))), &mut |p| {
        calls += 1;
        p.done < 3
    });
    let Response::Imported(r) = r.unwrap() else { panic!() };
    assert_eq!((r.added.len(), r.stopped, r.remaining.len(), r.photos().len()), (3, Some(Stopped::Cancelled), 6, 3));
    let n = nodes(&mut c);
    assert_eq!(n.iter().find(|n| n.name == "Carte").map(|n| (Some(n.id), n.photos)), Some((r.collection, 3)));
    assert_eq!(before, [originals(&l.path("a")), originals(&l.path("b"))]);
}

/// State left by a kill between choosing the final name and moving the copy there.
#[test]
fn empty_reservations_are_reused() {
    let l = Lab::new();
    l.photos("card", 1);
    l.write("dest/2025/2025-06-01/DSC0.ARW", b"");
    l.write("dest/2025/2025-06-01/.DSC0.ARW.cn-part", b"half");
    let mut c = l.core(Origin::Gui);
    assert_eq!(import(&mut c, ImportRequest::copy(l.path("card"), l.path("dest"))).added.len(), 1);
    assert_eq!(tree(&l.path("dest")).len(), 1);
}

/// State left by a kill between moving the copy and recording it.
#[test]
fn unrecorded_copies_are_adopted() {
    let l = Lab::new();
    l.photos("card", 1);
    std::fs::create_dir_all(l.path("dest/2025/2025-06-01")).unwrap();
    std::fs::copy(l.path("card/DSC0.ARW"), l.path("dest/2025/2025-06-01/DSC0.ARW")).unwrap();
    let mut c = l.core(Origin::Gui);
    assert_eq!(import(&mut c, ImportRequest::copy(l.path("card"), l.path("dest"))).added.len(), 1);
    assert_eq!(tree(&l.path("dest")).len(), 1);
}

#[test]
fn killed_import_resumes() {
    let l = Lab::new();
    for i in 0..60u32 {
        let mut b = raw(&Shot { seed: i, ..Default::default() });
        b.resize(3 << 20, i as u8);
        l.write(&format!("card/DSC{i:03}.ARW"), &b);
    }
    drop(l.core(Origin::Gui));
    let mut child = helper("import", &l);
    let dest = l.path("dest/2025/2025-06-01");
    let start = Instant::now();
    while std::fs::read_dir(&dest).map_or(0, |d| d.count()) < 5 {
        assert!(start.elapsed() < Duration::from_secs(60) && child.try_wait().unwrap().is_none());
        std::thread::sleep(Duration::from_millis(1));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let mut c = l.core(Origin::Gui);
    let known = ids(&mut c).len();
    assert!(known < 60, "killed too late to prove anything");
    let r = import(&mut c, ImportRequest::copy(l.path("card"), l.path("dest")));
    // A copy finished but not yet recorded is adopted, not copied again.
    assert_eq!((r.added.len() + known, r.duplicates.len(), r.errors.len()), (60, known, 0));
    assert_eq!(tree(&l.path("dest")).len(), 60, "no partial file, no second copy");
    let card: Vec<_> = originals(&l.path("card")).into_values().collect();
    let mut copies: Vec<_> = originals(&l.path("dest")).into_values().collect();
    copies.sort();
    let mut card = card;
    card.sort();
    assert_eq!(card, copies);
}

#[test]
fn unusual_dates_stay_inside_the_destination() {
    let l = Lab::new();
    l.write("card/a.ARW", &raw(&Shot { date: "../../../../../../x", ..Default::default() }));
    let mut c = l.core(Origin::Gui);
    let r = import(&mut c, ImportRequest::copy(l.path("card"), l.path("dest")));
    let rel = r.added[0].path.strip_prefix(l.path("dest")).unwrap();
    assert_eq!(rel.components().count(), 3, "{}", rel.display());
}

// ---------------------------------------------------------------- collections

#[test]
fn photos_of_collections() {
    let l = Lab::new();
    let mut c = l.library(5);
    let p = ids(&mut c);
    let trip = group(&mut c, None, "Voyage");
    let a = collection(&mut c, Some(trip), "Islande", vec![p[2], p[0]]);
    let b = collection(&mut c, Some(trip), "Portraits", vec![p[1], p[2]]);
    assert_eq!((within(&mut c, a), within(&mut c, b)), (vec![p[2], p[0]], vec![p[1], p[2]]));
    assert_eq!(within(&mut c, trip), [p[2], p[0], p[1]], "each once, in the order of the collections");
    assert_eq!(nodes(&mut c).iter().map(|n| n.photos).collect::<Vec<_>>(), [3, 2, 2]);

    // Independent of each other.
    changed(&mut c, Request::RemoveFromCollection { collection: a, photos: vec![p[2]].into() });
    assert_eq!((within(&mut c, a), within(&mut c, b)), (vec![p[0]], vec![p[1], p[2]]));
    assert_eq!(within(&mut c, trip), [p[0], p[1], p[2]]);
    changed(&mut c, Request::AddToCollection { collection: a, photos: p.clone().into() });
    assert_eq!(within(&mut c, a), [p[0], p[1], p[2], p[3], p[4]]);
    assert!(changed(&mut c, Request::AddToCollection { collection: a, photos: p.clone().into() }).entry.is_none(), "already there");

    // Manual order.
    let arrange = |photos: Vec<Id>, before| Request::ArrangePhotos { collection: a, photos, before };
    changed(&mut c, arrange(vec![p[4], p[0]], Some(p[2])));
    assert_eq!(within(&mut c, a), [p[1], p[4], p[0], p[2], p[3]]);
    let moved = changed(&mut c, arrange(vec![p[1]], None));
    assert_eq!(within(&mut c, a), [p[4], p[0], p[2], p[3], p[1]]);
    undo(&mut c, moved.entry).unwrap();
    assert_eq!(within(&mut c, a), [p[1], p[4], p[0], p[2], p[3]]);
    for wrong in [arrange(vec![p[0], p[0]], None), arrange(vec![999], None), arrange(vec![p[0]], Some(p[0]))] {
        assert_eq!(c.execute(wrong).unwrap_err().code, Code::Invalid);
    }

    // Never in a group.
    let one = || Target::from(vec![p[0]]);
    for r in [
        Request::AddToCollection { collection: trip, photos: one() },
        Request::RemoveFromCollection { collection: trip, photos: one() },
        Request::ArrangePhotos { collection: trip, photos: vec![p[0]], before: None },
    ] {
        let e = c.execute(r).unwrap_err();
        assert!(e.code == Code::Invalid && e.message.contains("« Voyage » est un groupe"), "{e}");
    }

    // From criteria, and commands on a group: each photo once.
    changed(&mut c, rate(vec![p[3]], 5));
    let best = Target::Filter(Filter { node: Some(trip), rating_min: Some(5), ..Default::default() });
    let best = created(c.execute(Request::CreateCollection { name: "Meilleures".into(), parent: None, photos: Some(best) }).unwrap());
    assert_eq!(within(&mut c, best), [p[3]]);
    let all = Target::Filter(Filter { node: Some(trip), ..Default::default() });
    let r = Request::Mark { photos: all, rating: Some(2), flag: None, label: None, add_keywords: vec![], remove_keywords: vec![] };
    assert_eq!(changed(&mut c, r).photos, [p[1], p[4], p[0], p[2], p[3]]);
    let gone = Request::Photos { filter: Filter { node: Some(999), ..Default::default() }, sort: Sort::default(), offset: 0, limit: None };
    assert_eq!(c.execute(gone).unwrap_err().code, Code::NotFound);
}

#[test]
fn tree_of_groups() {
    let l = Lab::new();
    let mut c = l.library(3);
    let p = ids(&mut c);
    let (a, b) = (group(&mut c, None, "A"), group(&mut c, None, "B"));
    let inner = group(&mut c, Some(a), "Intérieur");
    let x = collection(&mut c, Some(inner), "X", vec![p[0]]);
    let y = collection(&mut c, Some(a), "Y", vec![p[1]]);
    let order = |c: &mut Core| nodes(c).iter().map(|n| n.id).collect::<Vec<_>>();
    assert_eq!(order(&mut c), [a, inner, x, y, b]);

    // Names: unique in one place, ignoring case and accents.
    let named = |name: &str, parent| Request::CreateCollection { name: name.into(), parent, photos: None };
    for (name, parent) in [("a", None), ("interieur", Some(a)), ("  ", None)] {
        assert_eq!(c.execute(named(name, parent)).unwrap_err().code, Code::Invalid, "{name}");
    }
    let same = collection(&mut c, Some(b), "Y", vec![]);
    let rename = |node, name: &str| Request::RenameNode { node, name: name.into() };
    assert!(c.execute(rename(y, "INTÉRIEUR")).is_err());
    changed(&mut c, rename(inner, " intérieur "));
    assert_eq!(nodes(&mut c)[1].name, "intérieur", "its own name is not in the way");

    // Nothing under a collection, no group in itself, no name twice.
    for r in [named("z", Some(x)), move_to(y, Destination::Group(x), None), move_to(a, Destination::Group(a), None), move_to(a, Destination::Group(inner), None), move_to(y, Destination::Group(b), None)] {
        let e = c.execute(r.clone()).unwrap_err();
        assert_eq!(e.code, Code::Invalid, "{r:?}: {e}");
    }
    assert_eq!(c.execute(move_to(y, Destination::Top, Some(x))).unwrap_err().code, Code::NotFound, "not a neighbour");
    assert_eq!(c.execute(named("z", Some(999))).unwrap_err().code, Code::NotFound);

    // Every command, undone then redone.
    let steps = [
        Request::MoveNode { node: y, to: None, before: Some(inner) },
        move_to(inner, Destination::Group(b), Some(same)),
        move_to(x, Destination::Top, Some(b)),
        rename(b, "C"),
        Request::DeleteNode { node: same, confirm: false },
        Request::AddToCollection { collection: x, photos: p.clone().into() },
        Request::ArrangePhotos { collection: x, photos: vec![p[2]], before: Some(p[0]) },
        Request::RemoveFromCollection { collection: x, photos: vec![p[1]].into() },
        Request::DeleteNode { node: b, confirm: true },
    ];
    for r in steps {
        let before = whole(&mut c);
        let entry = changed(&mut c, r.clone()).entry;
        let after = whole(&mut c);
        assert_ne!(before, after, "{r:?}");
        let Response::Undone { entry: undone, .. } = undo(&mut c, entry).unwrap() else { panic!() };
        assert_eq!(whole(&mut c), before, "{r:?}");
        undo(&mut c, undone).unwrap();
        assert_eq!(whole(&mut c), after, "{r:?}");
    }
    assert_eq!(order(&mut c), [a, y, x]);
    assert_eq!(within(&mut c, x), [p[2], p[0]]);
}

#[test]
fn deleting_a_group() {
    let l = Lab::new();
    let mut c = l.library(4);
    let p = ids(&mut c);
    // Deep: nothing recursive may overflow.
    let mut at = group(&mut c, None, "Racine");
    let root = at;
    let deep = 200;
    for i in 0..deep {
        if i % 50 == 0 {
            collection(&mut c, Some(at), "Photos", vec![p[3], p[i / 50]]);
        }
        at = group(&mut c, Some(at), "G");
    }
    let other = collection(&mut c, None, "Autre", vec![p[0]]);
    let before = whole(&mut c);
    assert_eq!(within(&mut c, root), [p[3], p[0], p[1], p[2]]);
    assert!(c.execute(move_to(root, Destination::Group(at), None)).is_err());

    let delete = |confirm| Request::DeleteNode { node: root, confirm };
    let Response::DeletionNeedsConfirmation(d) = c.execute(delete(false)).unwrap() else { panic!() };
    assert_eq!((d.groups, d.collections, d.photos), (deep, 4, 4));
    let text = d.describe();
    assert!(text.contains("200 groupes et 4 collections") && text.contains("4 photos restent dans la bibliothèque"), "{text}");
    assert_eq!(whole(&mut c), before);
    let entry = changed(&mut c, delete(true)).entry;
    assert_eq!((nodes(&mut c).len(), within(&mut c, other), ids(&mut c).len()), (1, vec![p[0]], 4));
    undo(&mut c, entry).unwrap();
    assert_eq!(whole(&mut c), before, "order and photos as they were");
    let empty = group(&mut c, None, "Vide");
    assert!(changed(&mut c, Request::DeleteNode { node: empty, confirm: false }).entry.is_some(), "nothing to ask");
}

#[test]
fn undo_keeps_the_tree_sound() {
    let l = Lab::new();
    let mut c = l.library(1);
    let refused = |c: &mut Core, entry, why: &str| {
        let before = whole(c);
        let e = undo(c, entry).unwrap_err();
        assert!(e.code == Code::Superseded && e.message.contains(why), "{e}");
        assert_eq!(whole(c), before);
    };
    let (a, b) = (group(&mut c, None, "A"), group(&mut c, None, "B"));
    changed(&mut c, move_to(b, Destination::Group(a), None));
    let out = changed(&mut c, move_to(b, Destination::Top, None)).entry;
    changed(&mut c, move_to(a, Destination::Group(b), None));
    refused(&mut c, out, "lui-même");

    let x = collection(&mut c, None, "X", vec![]);
    let renamed = changed(&mut c, Request::RenameNode { node: x, name: "Y".into() }).entry;
    let x2 = collection(&mut c, None, "x", vec![]);
    refused(&mut c, renamed, "« x »");
    let moved = changed(&mut c, move_to(x2, Destination::Group(a), None)).entry;
    undo(&mut c, renamed).unwrap();
    refused(&mut c, moved, "existe maintenant");
    let deleted = changed(&mut c, Request::DeleteNode { node: x, confirm: false }).entry;
    undo(&mut c, moved).unwrap();
    refused(&mut c, deleted, "existe maintenant");

    // A group that received something, and one whose place is gone.
    let g = group(&mut c, None, "G");
    let made = c.execute(Request::Journal { after: 0, limit: Some(1) }).unwrap();
    let Response::Journal { entries } = made else { panic!() };
    let inside = collection(&mut c, Some(g), "I", vec![]);
    refused(&mut c, Some(entries[0].id), "plus récents");
    let gone = changed(&mut c, Request::DeleteNode { node: inside, confirm: false }).entry;
    changed(&mut c, Request::DeleteNode { node: g, confirm: false });
    refused(&mut c, gone, "plus récents");
}

#[test]
fn leaving_the_library_only_touches_the_catalogue() {
    let l = Lab::new();
    let mut c = l.library(3);
    let p = ids(&mut c);
    changed(&mut c, rate(vec![p[0]], 4));
    let g = group(&mut c, None, "G");
    let a = collection(&mut c, Some(g), "A", vec![p[0]]);
    let files = tree(&l.path("photos"));
    let remove = |confirm| Request::RemoveFromLibrary { photos: vec![p[0], p[1]].into(), confirm };
    let Response::ConfirmationNeeded { leaving, only_here: 0 } = c.execute(remove(false)).unwrap() else { panic!() };
    assert_eq!(leaving, [Leaving { collection: a, path: "G › A".into(), photos: 1 }]);
    changed(&mut c, remove(true));
    assert_eq!((ids(&mut c), tree(&l.path("photos"))), (vec![p[2]], files));
    // Rated elsewhere meanwhile: the sidecar wins when the photo comes back.
    let raw = l.path("photos/DSC0.ARW");
    let mut s = Sidecar::load(&raw).unwrap().unwrap();
    s.marks.rating = 1;
    s.save(&raw).unwrap();
    undo(&mut c, None).unwrap();
    assert_eq!((ids(&mut c), within(&mut c, a)), (p.clone(), vec![p[0]]));
    assert_eq!(photos(&mut c, everything())[0].marks.rating, 1);
}

// ---------------------------------------------------------------- edits and sidecars

#[test]
fn old_sidecars_still_load() {
    let l = Lab::new();
    l.photos("photos", 2);
    let raw = l.path("photos/DSC0.ARW");
    std::fs::write(sidecar_path(&raw), serde_json::to_vec_pretty(&edit(1.5)).unwrap()).unwrap();
    std::fs::write(sidecar_path(&l.path("photos/DSC1.ARW")), r#"{"tone":{"contrast":12}}"#).unwrap();
    assert_eq!(Edit::load_sidecar(&raw).unwrap(), Some(edit(1.5)));
    let mut c = l.core(Origin::Gui);
    import(&mut c, ImportRequest::in_place(l.path("photos")));
    let p = ids(&mut c);
    assert_eq!(get(&mut c, p[0]), (edit(1.5), true, false));
    assert_eq!(get(&mut c, p[1]).0.tone.contrast, 12.0);
    // Rating it moves to the new format without losing the settings.
    changed(&mut c, rate(p, 2));
    assert_eq!(Edit::load_sidecar(&raw).unwrap(), Some(edit(1.5)));
    assert_eq!(export::edit_for(&raw, None).unwrap().0, edit(1.5));
}

#[test]
fn other_versions_and_unknown_fields_survive() {
    let l = Lab::new();
    let mut c = l.library(1);
    let id = ids(&mut c)[0];
    let raw = l.path("photos/DSC0.ARW");
    std::fs::write(
        sidecar_path(&raw),
        r#"{"chambre_noire": 2, "rating": 1, "future": [1, 2], "active": "b", "versions": [
            {"id": "a", "name": "N&B", "edit": {"tone": {"saturation": -100}}},
            {"id": "b", "edit": {"tone": {"exposure": 0.3}, "new_setting": 7}}]}"#,
    )
    .unwrap();
    assert_eq!(get(&mut c, id).0, edit(0.3));
    let read = || serde_json::from_slice::<serde_json::Value>(&std::fs::read(sidecar_path(&raw)).unwrap()).unwrap();
    changed(&mut c, rate(vec![id], 5));
    let v = read();
    assert_eq!((&v["rating"], &v["versions"][1]["edit"]["new_setting"], &v["versions"][1]["edit"]["tone"]["exposure"]), (&5.into(), &7.into(), &0.3.into()));
    changed(&mut c, set(id, Some(edit(0.7)), None));
    let v = read();
    assert_eq!((&v["future"][1], &v["versions"][0]["name"], &v["active"]), (&2.into(), &"N&B".into(), &"b".into()));
    assert_eq!((&v["versions"][0]["edit"]["tone"]["saturation"], &v["versions"][1]["edit"]["tone"]["exposure"]), (&(-100).into(), &0.7.into()));
    changed(&mut c, set(id, None, None));
    assert_eq!(get(&mut c, id), (Edit::default(), false, false), "reset does not fall back on another version");
    assert_eq!(read()["versions"][0]["name"], "N&B");
}

#[test]
fn damaged_or_newer_sidecars_are_never_overwritten() {
    let l = Lab::new();
    let mut c = l.library(2);
    let p = ids(&mut c);
    for bad in ["{ half", r#"{"chambre_noire": 99}"#, r#"{"chambre_noire": 2, "versions": [{"id": "1", "edit": {"tone": 3}}]}"#] {
        let file = sidecar_path(&l.path("photos/DSC0.ARW"));
        std::fs::write(&file, bad).unwrap();
        let r = changed(&mut c, rate(p.clone(), 3));
        assert_eq!((r.failed.len(), r.failed[0].photo), (1, p[0]));
        assert!(edit(1.0).save_sidecar(&l.path("photos/DSC0.ARW")).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), bad);
        assert_eq!(refresh(&mut c).failed.len(), 1);
    }
}

#[test]
fn sidecar_prevails_over_the_catalogue() {
    let l = Lab::new();
    let mut c = l.library(2);
    let p = ids(&mut c);
    let raw = l.path("photos/DSC0.ARW");
    edit(2.0).save_sidecar(&raw).unwrap(); // by another program
    assert_eq!(get(&mut c, p[0]), (edit(2.0), true, false));
    edit(3.0).save_sidecar(&raw).unwrap();
    assert_eq!(refresh(&mut c).updated, [p[0]]);
    assert_eq!(names(&mut c, Filter { edited: Some(true), ..Default::default() }), ["DSC0.ARW"]);
    std::fs::remove_file(sidecar_path(&raw)).unwrap();
    assert_eq!(refresh(&mut c).restored, [p[0]]);
    assert_eq!(Edit::load_sidecar(&raw).unwrap(), Some(edit(3.0)));
    for blank in [vec![], vec![0; 800]] {
        std::fs::write(sidecar_path(&raw), blank).unwrap(); // as after a power cut
        assert_eq!(get(&mut c, p[0]).0, edit(3.0));
        assert_eq!(Edit::load_sidecar(&raw).unwrap(), Some(edit(3.0)));
    }
}

#[test]
fn settings_embedded_in_a_dng() {
    let l = Lab::new();
    let xmp = chambre_noire::xmp::to_xmp(&edit(1.25));
    let dng = l.write("photos/a.dng", &raw(&Shot { xmp: Some(xmp), ..Default::default() }));
    let hash = full_hash(&dng).unwrap();
    let mut c = l.core(Origin::Gui);
    import(&mut c, ImportRequest::in_place(l.path("photos")));
    let id = ids(&mut c)[0];
    let same = |c: &mut Core| assert_eq!(get(c, id).0, export::edit_for(&dng, None).unwrap().0);
    assert_eq!(get(&mut c, id), (edit(1.25), true, false));
    changed(&mut c, rate(vec![id], 3));
    same(&mut c); // a sidecar holding only a rating does not hide the embedded settings
    assert_eq!(get(&mut c, id).0, edit(1.25));
    // An automated change must not hide them either.
    let mut mcp = l.core(Origin::Mcp);
    assert_eq!(changed(&mut mcp, set(id, Some(edit(9.0)), None)).conflicts.len(), 1);
    changed(&mut c, set(id, Some(edit(2.0)), None));
    same(&mut c);
    changed(&mut c, set(id, None, None));
    assert_eq!(get(&mut c, id).0, edit(1.25));
    same(&mut c);
    assert_eq!(full_hash(&dng).unwrap(), hash);
}

// ---------------------------------------------------------------- where edits are kept

fn storage(c: &mut Core) -> Storage {
    match c.execute(Request::Storage).unwrap() {
        Response::Storage(s) => s.storage,
        r => panic!("{r:?}"),
    }
}

fn keep_in(c: &mut Core, to: Storage) -> StorageReport {
    match c.execute(Request::ChangeStorage { to }).unwrap() {
        Response::StorageChanged(r) => r,
        r => panic!("{r:?}"),
    }
}

/// Every sidecar below a folder, with its bytes.
fn sidecars(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut all = contents(dir);
    all.retain(|p, _| p.to_string_lossy().contains(".cn.json"));
    all
}

fn keyword(photos: Vec<Id>, word: &str) -> Request {
    let mut r = mark(photos);
    if let Request::Mark { add_keywords, .. } = &mut r {
        add_keywords.push(word.into());
    }
    r
}

#[test]
fn library_only_never_touches_sidecars() {
    let l = Lab::new();
    let mut c = l.library(5);
    let p = ids(&mut c);
    let before_mode = changed(&mut c, set(p[0], Some(edit(0.5)), None)).entry;
    changed(&mut c, rate(vec![p[1]], 2));
    assert_eq!(storage(&mut c), Storage::Sidecars);
    let r = keep_in(&mut c, Storage::Library);
    assert_eq!((r.storage, r.photos, r.failed.len(), r.cancelled), (Storage::Library, 5, 0, false));
    let folder = l.path("photos");
    let files = sidecars(&folder);
    assert_eq!(files.len(), 2);

    // Edits, marks, presets, several photos at once.
    changed(&mut c, set(p[0], Some(edit(1.5)), None));
    changed(&mut c, rate(p.clone(), 4));
    changed(&mut c, keyword(p.clone(), "mer"));
    let preset = Preset { name: "Test".into(), edit: edit(0.3), include_wb: true, include_masks: true, only: None };
    changed(&mut c, Request::ApplyPreset { photos: vec![p[2], p[3]].into(), preset, automatic: false, approvals: vec![] });
    assert!(sidecars(&folder) == files);
    // Undo and redo, also of what was done when sidecars were in use.
    let last = undo(&mut c, None).unwrap();
    let Response::Undone { entry, .. } = last else { panic!() };
    assert_eq!(get(&mut c, p[2]).1, false);
    undo(&mut c, entry).unwrap();
    assert_eq!(get(&mut c, p[2]).0, edit(0.3));
    changed(&mut c, set(p[0], Some(edit(0.5)), None));
    let twice = undo(&mut c, None).unwrap();
    assert!(matches!(twice, Response::Undone { .. }));
    assert_eq!(get(&mut c, p[0]).0, edit(1.5));
    assert_eq!(undo(&mut c, before_mode).unwrap_err().code, Code::Superseded);
    assert!(sidecars(&folder) == files);

    // What other programs write is not read; what they delete is not restored.
    edit(-3.0).save_sidecar(&l.path("photos/DSC1.ARW")).unwrap();
    std::fs::write(sidecar_path(&l.path("photos/DSC2.ARW")), "{ damaged").unwrap();
    std::fs::remove_file(sidecar_path(&l.path("photos/DSC0.ARW"))).unwrap();
    let files = sidecars(&folder);
    let r = refresh(&mut c);
    assert!(r.updated.is_empty() && r.restored.is_empty() && r.failed.is_empty(), "{r:?}");
    assert_eq!((get(&mut c, p[0]).0, get(&mut c, p[1]).1, get(&mut c, p[2]).0), (edit(1.5), false, edit(0.3)));
    // Moved with its old sidecar: the library still prevails.
    std::fs::create_dir(l.path("ailleurs")).unwrap();
    for f in ["DSC1.ARW", "DSC1.ARW.cn.json"] {
        std::fs::rename(folder.join(f), l.path("ailleurs").join(f)).unwrap();
    }
    c.execute(Request::Relink { folder: l.path("ailleurs") }).unwrap();
    let moved = photos(&mut c, Filter { ids: Some(vec![p[1]]), ..Default::default() }).remove(0);
    assert!(moved.path.contains("ailleurs") && moved.marks.rating == 4 && !moved.edited);
    // The assistant and the command line obey as well.
    let mut mcp = l.core(Origin::Mcp);
    assert_eq!(storage(&mut mcp), Storage::Library);
    changed(&mut mcp, keyword(p.clone(), "claude"));
    assert_eq!(mcp.execute(Request::ChangeStorage { to: Storage::Sidecars }).unwrap_err().code, Code::NotAllowed);
    // Out of the library: the user is told what goes, and undoing brings it back.
    let leave = |confirm| Request::RemoveFromLibrary { photos: vec![p[0], p[4]].into(), confirm };
    let Response::ConfirmationNeeded { leaving, only_here: 2 } = c.execute(leave(false)).unwrap() else { panic!() };
    assert!(leaving.is_empty());
    changed(&mut c, leave(true));
    undo(&mut c, None).unwrap();
    assert_eq!(get(&mut c, p[0]).0, edit(1.5));
    let mut expected = files.clone();
    let old = expected.remove(&folder.join("DSC1.ARW.cn.json")).unwrap();
    expected.insert(l.path("ailleurs/DSC1.ARW.cn.json"), old);
    assert!(sidecars(&l.path("")) == expected, "byte for byte");
}

#[test]
fn library_only_still_takes_the_settings_of_new_photos() {
    let l = Lab::new();
    let mut c = l.core(Origin::Gui);
    keep_in(&mut c, Storage::Library);
    l.photos("carte", 2);
    edit(1.0).save_sidecar(&l.path("carte/DSC0.ARW")).unwrap();
    l.photos("photos", 4);
    edit(2.0).save_sidecar(&l.path("photos/DSC3.ARW")).unwrap();
    let r = import(&mut c, ImportRequest::copy(l.path("carte"), l.path("copies")));
    assert_eq!(r.added.len(), 2);
    assert!(sidecars(&l.path("copies")).is_empty(), "nothing written beside the copy");
    assert_eq!(get(&mut c, r.added[0].photo), (edit(1.0), true, false));
    assert_eq!(import(&mut c, ImportRequest::in_place(l.path("photos"))).added.len(), 2, "two are copies");
    let edited = photos(&mut c, Filter { edited: Some(true), ..Default::default() });
    assert_eq!(edited.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["DSC0.ARW", "DSC3.ARW"]);
    // Back beside the photos, the copy gets its own file.
    assert!(keep_in(&mut c, Storage::Sidecars).failed.is_empty());
    assert_eq!(sidecars(&l.path("copies")).len(), 1);
}

#[test]
fn changing_where_edits_are_kept_both_ways() {
    let l = Lab::new();
    let mut c = l.library(6);
    let p = ids(&mut c);
    let raw = |n: u32| l.path(&format!("photos/DSC{n}.ARW"));
    let other = l.core(Origin::Mcp);
    let mut other = other;
    changed(&mut c, rate(p.clone(), 1));
    changed(&mut c, set(p[0], Some(edit(0.1)), None));
    // Changed elsewhere since the library last looked, with fields we do not know.
    let file = sidecar_path(&raw(0));
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replacen('{', "{\n \"futur\": [1, 2],", 1).replacen("\"rating\": 1", "\"rating\": 5", 1)).unwrap();
    std::fs::write(sidecar_path(&raw(1)), "{ damaged").unwrap();
    std::fs::rename(raw(2), l.path("absente")).unwrap();
    let files = sidecars(&l.path("photos"));
    other.changed_elsewhere();
    let r = keep_in(&mut c, Storage::Library);
    assert_eq!(r.failed.iter().map(|f| f.photo).collect::<Vec<_>>(), [p[1], p[2]]);
    assert!(other.changed_elsewhere());
    assert_eq!(storage(&mut other), Storage::Library, "a process already open obeys at once");
    assert!(sidecars(&l.path("photos")) == files);
    let rating = |c: &mut Core, id: Id| photos(c, Filter { ids: Some(vec![id]), ..everything() })[0].marks.rating;
    assert_eq!((rating(&mut c, p[0]), rating(&mut c, p[1])), (5, 1));
    assert_eq!(keep_in(&mut c, Storage::Library).failed.len(), 0, "nothing left to do");

    // Edits made meanwhile, one of them back to nothing.
    changed(&mut c, set(p[0], Some(edit(0.9)), None));
    changed(&mut c, rate(vec![p[3]], 0));
    changed(&mut other, rate(vec![p[1], p[4]], 3));
    let r = keep_in(&mut c, Storage::Sidecars);
    assert_eq!((r.storage, r.failed.iter().map(|f| f.photo).collect::<Vec<_>>()), (Storage::Sidecars, vec![p[1], p[2]]));
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!((&v["futur"], &v["rating"]), (&serde_json::json!([1, 2]), &5.into()));
    assert_eq!(Edit::load_sidecar(&raw(0)).unwrap(), Some(edit(0.9)));
    let written = |n: u32| Sidecar::load(&raw(n)).unwrap().unwrap().marks.rating;
    assert_eq!((written(3), written(4), written(5)), (0, 3, 1));
    assert!(sidecars(&l.path("photos"))[&sidecar_path(&raw(5))] == files[&sidecar_path(&raw(5))], "left as it was");
    assert_eq!(std::fs::read(sidecar_path(&raw(1))).unwrap(), b"{ damaged");
    // Those left behind: the library prevails until their file is written.
    std::fs::remove_file(sidecar_path(&raw(1))).unwrap();
    std::fs::rename(l.path("absente"), raw(2)).unwrap();
    std::fs::write(sidecar_path(&raw(2)), r#"{"chambre_noire": 2, "rating": 4}"#).unwrap();
    assert!(refresh(&mut c).failed.is_empty());
    assert_eq!((written(1), written(2)), (3, 1));
    // From then on, files prevail again.
    edit(2.0).save_sidecar(&raw(2)).unwrap();
    assert_eq!(get(&mut c, p[2]).0, edit(2.0));
}

#[test]
fn interrupted_change_of_place_is_never_half_done() {
    let l = Lab::new();
    let mut c = l.library(450);
    let p = ids(&mut c);
    changed(&mut c, rate(p.clone(), 1));
    fn stop(c: &mut Core, to: Storage) -> StorageReport {
        let mut calls = 0;
        let mut twice = |_: &Progress| {
            calls += 1;
            calls < 3
        };
        match c.execute_with(Request::ChangeStorage { to }, &mut twice).unwrap() {
            Response::StorageChanged(r) => r,
            r => panic!("{r:?}"),
        }
    }
    let r = stop(&mut c, Storage::Library);
    assert_eq!((r.cancelled, r.storage, storage(&mut c)), (true, Storage::Sidecars, Storage::Sidecars));
    keep_in(&mut c, Storage::Library);
    changed(&mut c, rate(p.clone(), 2));
    let r = stop(&mut c, Storage::Sidecars);
    assert_eq!((r.cancelled, r.storage, storage(&mut c)), (true, Storage::Library, Storage::Library));
    changed(&mut c, rate(p.clone(), 3));
    let all = |c: &mut Core| photos(c, everything()).iter().map(|p| p.marks.rating).collect::<Vec<_>>();
    assert_eq!(all(&mut c), vec![3; 450]);

    // The process dies in the middle of writing the files.
    let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut calls = 0;
        let mut dies = |_: &Progress| {
            calls += 1;
            if calls == 3 { panic!("killed") } else { true }
        };
        c.execute_with(Request::ChangeStorage { to: Storage::Sidecars }, &mut dies)
    }));
    assert!(died.is_err());
    drop(c);
    let mut c = l.core(Origin::Gui);
    assert_eq!(storage(&mut c), Storage::Sidecars);
    let rating = |n: u32| Sidecar::load(&l.path(&format!("photos/DSC{n}.ARW"))).unwrap().unwrap().marks.rating;
    let late = (0..450).filter(|n| rating(*n) != 3).count();
    assert!(late > 0, "some files are still out of date");
    // Those are not believed, and are written at the first occasion.
    let one = (0..450).find(|n| rating(*n) != 3).unwrap();
    let id = photos(&mut c, Filter { text: Some(format!("DSC{one}.ARW")), ..Default::default() })[0].id;
    changed(&mut c, keyword(vec![id], "vu"));
    assert_eq!(rating(one), 3);
    assert!(refresh(&mut c).failed.is_empty());
    assert_eq!(all(&mut c), vec![3; 450]);
    assert!((0..450).all(|n| rating(n) == 3));
}

/// Undoing always acts on the library; files only follow when they are in use.
#[test]
fn undo_across_a_change_of_place() {
    let l = Lab::new();
    let mut c = l.library(2);
    let p = ids(&mut c);
    let raw = l.path("photos/DSC0.ARW");
    changed(&mut c, set(p[0], Some(edit(0.1)), None));
    let second = changed(&mut c, set(p[0], Some(edit(0.2)), None)).entry;
    keep_in(&mut c, Storage::Library);
    let Response::Undone { entry, .. } = undo(&mut c, None).unwrap() else { panic!() };
    assert_eq!(get(&mut c, p[0]).0, edit(0.1), "the change of place itself is not undone");
    assert_eq!(storage(&mut c), Storage::Library);
    assert_eq!(Edit::load_sidecar(&raw).unwrap(), Some(edit(0.2)), "the file stays as it was");
    assert!(second.is_some());
    keep_in(&mut c, Storage::Sidecars);
    assert_eq!(Edit::load_sidecar(&raw).unwrap(), Some(edit(0.1)));
    undo(&mut c, entry).unwrap();
    assert_eq!(Edit::load_sidecar(&raw).unwrap(), Some(edit(0.2)), "redone, with its file");

    // Taken out while edits were only in the library, back once files are in use.
    keep_in(&mut c, Storage::Library);
    changed(&mut c, set(p[0], Some(edit(0.7)), None));
    let gone = changed(&mut c, Request::RemoveFromLibrary { photos: vec![p[0]].into(), confirm: true }).entry;
    keep_in(&mut c, Storage::Sidecars);
    assert_eq!(Edit::load_sidecar(&raw).unwrap(), Some(edit(0.2)));
    undo(&mut c, gone).unwrap();
    assert_eq!(get(&mut c, p[0]).0, edit(0.7), "not the old file");
    assert_eq!(Edit::load_sidecar(&raw).unwrap(), Some(edit(0.7)));
}

#[test]
fn library_only_is_backed_up_on_closing_and_after_a_restoration() {
    let l = Lab::new();
    let mut c = l.library(3);
    let p = ids(&mut c);
    let data = l.path("data");
    let count = || catalog::backups(&data).len();
    changed(&mut c, rate(p.clone(), 1));
    c.backup_before_closing();
    assert_eq!(count(), 1, "sidecars have it all");
    keep_in(&mut c, Storage::Library);
    let latest = |n: usize| catalog::backups(&data)[n].clone();
    let after_change = latest(0);
    c.backup_before_closing();
    assert_eq!(latest(0), after_change, "nothing new");
    changed(&mut c, rate(p.clone(), 5));
    c.backup_before_closing();
    assert_ne!(latest(0), after_change);
    drop(c);
    std::fs::write(data.join("catalogue.db"), vec![7u8; 4096]).unwrap();
    for f in ["catalogue.db-wal", "catalogue.db-shm"] {
        let _ = std::fs::remove_file(data.join(f));
    }
    let e = Core::open(&data, Origin::Gui).err().unwrap();
    assert!(e.code == Code::Damaged && e.message.contains("à côté d'elles"), "{e}");
    let (mut c, _) = Core::recover(&data, &RecoverFrom::Latest, Origin::Gui).unwrap();
    assert_eq!(storage(&mut c), Storage::Library);
    assert!(photos(&mut c, everything()).iter().all(|p| p.marks.rating == 5));
}

/// Deleting it would lose the edits: refused, whatever asks for it.
#[test]
fn other_versions_holding_the_only_edits_are_not_replaced() {
    let l = Lab::new();
    let mut c = l.library(2);
    let p = ids(&mut c);
    keep_in(&mut c, Storage::Library);
    changed(&mut c, rate(p, 5));
    drop(c);
    let data = l.path("data");
    set_version(&data.join("catalogue.db"), 3);
    let files = contents(&data);
    let e = Core::open(&data, Origin::Gui).err().unwrap();
    assert!(e.code == Code::OtherVersionWithEdits && e.message.contains("retouches"), "{e}");
    assert_eq!(Core::replace_other_version(&data, Origin::Gui).err().unwrap().code, Code::OtherVersionWithEdits);
    assert!(contents(&data) == files, "nothing is written");
}

/// The command line does not go through the library, except when edits are nowhere else.
#[test]
fn command_line_exports_with_the_edits_in_force() {
    let l = Lab::new();
    let data = l.path("catalogue");
    l.write("photos/a.dng", &common::dng(&common::Scene::default()));
    l.write("photos/b.dng", &common::dng(&common::Scene { seed: 1, ..Default::default() }));
    let mut c = common::open_beside_photos(&data, Origin::Gui);
    import(&mut c, ImportRequest::in_place(l.path("photos/")));
    let p = ids(&mut c);
    let export = |out: &str| -> Vec<Vec<u8>> {
        let s = Command::new(env!("CARGO_BIN_EXE_chambre-noire-cli"))
            .env("CHAMBRE_NOIRE_DIR", l.path(""))
            .args(["--engine", "cpu", "-f", "png", "-o"])
            .arg(l.path(out))
            .arg(l.path("photos"))
            .output()
            .unwrap();
        assert!(s.status.success(), "{}", String::from_utf8_lossy(&s.stderr));
        contents(&l.path(out)).into_values().collect()
    };
    let plain = export("plain");
    assert_eq!(plain.len(), 2);
    changed(&mut c, set(p[0], Some(edit(1.0)), None));
    let bright = export("bright");
    assert!(bright[0] != plain[0] && bright[1] == plain[1]);
    keep_in(&mut c, Storage::Library);
    changed(&mut c, set(p[0], None, None));
    changed(&mut c, set(p[1], Some(edit(1.0)), None));
    let kept = export("kept");
    assert!(kept[0] == plain[0], "not the old file beside it");
    assert!(kept[1] != plain[1]);
}

// ---------------------------------------------------------------- journal

#[test]
fn batches_undo_and_redo_as_one() {
    let l = Lab::new();
    let mut c = l.library(4);
    let p = ids(&mut c);
    changed(&mut c, set(p[0], Some(edit(0.5)), None));
    let preset = Preset { name: "Test".into(), include_wb: false, include_masks: false, only: None, edit: edit(1.0) };
    let batch = Request::ApplyPreset { photos: p.clone().into(), preset, automatic: false, approvals: vec![] };
    let r = changed(&mut c, batch);
    assert_eq!(r.photos.len(), 4);
    let state = |c: &mut Core| p.iter().map(|&i| get(c, i).0.tone.exposure).collect::<Vec<_>>();
    assert_eq!(state(&mut c), [1.0; 4]);
    let Response::Undone { entry, undone, .. } = undo(&mut c, None).unwrap() else { panic!() };
    assert_eq!((state(&mut c), Some(undone)), (vec![0.5, 0.0, 0.0, 0.0], r.entry));
    assert_eq!(Edit::load_sidecar(&l.path("photos/DSC0.ARW")).unwrap(), Some(edit(0.5)));
    assert_eq!(Edit::load_sidecar(&l.path("photos/DSC1.ARW")).unwrap(), None);
    assert!(undo(&mut c, r.entry).is_err(), "already undone");
    undo(&mut c, entry).unwrap();
    assert_eq!(state(&mut c), [1.0; 4], "redone");
    undo(&mut c, None).unwrap();
    undo(&mut c, None).unwrap();
    assert_eq!(state(&mut c), [0.0; 4]);

    let Response::Journal { entries } = c.execute(Request::Journal { after: 0, limit: None }).unwrap() else { panic!() };
    assert!(entries.iter().all(|e| e.origin == Origin::Gui && !e.label.is_empty()));
    assert_eq!(entries.last().unwrap().command, "import");
    assert_eq!(entries.iter().filter(|e| e.undoes.is_some()).count(), 4);
}

#[test]
fn cancelled_batch_is_one_undoable_entry() {
    let l = Lab::new();
    let mut c = l.library(1200);
    let p = ids(&mut c);
    let r = c.execute_with(rate(p.clone(), 4), &mut |x| x.done < 1000).unwrap();
    let Response::Changed(r) = r else { panic!() };
    assert_eq!((r.photos.len(), r.remaining.len()), (1000, 200));
    let rated = Filter { rating_min: Some(4), ..Default::default() };
    assert_eq!(photos(&mut c, rated.clone()).len(), 1000);
    undo(&mut c, r.entry).unwrap();
    assert!(photos(&mut c, rated.clone()).is_empty());

    // Undone by someone else while running: it stops there.
    let mut other = l.core(Origin::Gui);
    let r = c.execute_with(rate(p, 5), &mut |x| {
        if x.done == 500 {
            undo(&mut other, None).unwrap();
        }
        true
    });
    let Response::Changed(r) = r.unwrap() else { panic!() };
    assert_eq!((r.photos.len(), r.failed.len(), r.remaining.len()), (500, 500, 200));
    assert!(photos(&mut c, rated).is_empty());
}

#[test]
fn undo_refuses_to_discard_later_work() {
    let l = Lab::new();
    let mut c = l.library(2);
    let p = ids(&mut c);
    let first = changed(&mut c, rate(p.clone(), 2)).entry;
    let label = Request::Mark { photos: p.clone().into(), rating: None, flag: None, label: Some(Label::Red), add_keywords: vec![], remove_keywords: vec![] };
    changed(&mut c, label);
    let second = changed(&mut c, rate(vec![p[0]], 5)).entry;
    assert_eq!(undo(&mut c, first).unwrap_err().code, Code::Superseded);
    assert_eq!(photos(&mut c, everything()).iter().map(|p| p.marks.rating).collect::<Vec<_>>(), [5, 2]);
    undo(&mut c, second).unwrap();
    undo(&mut c, first).unwrap();
    let s = Sidecar::load(&l.path("photos/DSC0.ARW")).unwrap().unwrap();
    assert_eq!((s.marks.rating, s.marks.label), (0, Label::Red), "unrelated later change kept");

    let import_entry = 1;
    assert_eq!(undo(&mut c, Some(import_entry)).unwrap_err().code, Code::Superseded, "photos labelled since");
    let a = collection(&mut c, None, "A", vec![]);
    let created = match c.execute(Request::Journal { after: 0, limit: Some(1) }).unwrap() {
        Response::Journal { entries } => entries[0].id,
        r => panic!("{r:?}"),
    };
    changed(&mut c, Request::AddToCollection { collection: a, photos: p.into() });
    assert_eq!(undo(&mut c, Some(created)).unwrap_err().code, Code::Superseded);
    assert_eq!(nodes(&mut c)[0].photos, 2);
}

#[test]
fn failed_undo_restores_the_sidecars() {
    let l = Lab::new();
    let mut c = l.library(3);
    let p = ids(&mut c);
    let e = changed(&mut c, rate(p.clone(), 4)).entry;
    std::fs::rename(l.path("photos/DSC2.ARW"), l.path("gone.ARW")).unwrap();
    assert!(undo(&mut c, e).is_err());
    for i in 0..2 {
        assert_eq!(Sidecar::load(&l.path(&format!("photos/DSC{i}.ARW"))).unwrap().unwrap().marks.rating, 4);
    }
    std::fs::rename(l.path("gone.ARW"), l.path("photos/DSC2.ARW")).unwrap();
    undo(&mut c, e).unwrap();
}

#[test]
fn automated_changes_never_replace_manual_ones_silently() {
    let l = Lab::new();
    let mut gui = l.library(3);
    let p = ids(&mut gui);
    let manual = changed(&mut gui, set(p[0], Some(edit(0.5)), None)).entry;
    let mut mcp = l.core(Origin::Mcp);
    let batch = |approval: Option<String>| Request::SetEdits {
        edits: p.iter().map(|&photo| SetEdit { photo, edit: Some(edit(2.0)), approval: approval.clone().filter(|_| photo == p[0]) }).collect(),
        automatic: false, // ignored: MCP is always automatic
    };
    let r = changed(&mut mcp, batch(None));
    assert_eq!((r.photos.as_slice(), r.conflicts.len()), (&p[1..], 1), "the rest does not wait");
    assert_eq!((r.conflicts[0].photo, &r.conflicts[0].current), (p[0], &edit(0.5)));
    assert_eq!(get(&mut mcp, p[0]), (edit(0.5), true, false));
    assert_eq!(get(&mut mcp, p[1]), (edit(2.0), true, true));

    // The approval only covers the settings that were shown.
    let approval = r.conflicts[0].approval.clone();
    changed(&mut gui, set(p[0], Some(edit(0.6)), None));
    let r = changed(&mut mcp, batch(Some(approval)));
    assert_eq!((r.entry, r.conflicts.len()), (None, 1));
    let r = changed(&mut mcp, batch(Some(r.conflicts[0].approval.clone())));
    assert_eq!((r.photos, r.conflicts.len()), (vec![p[0]], 0));
    assert_eq!(get(&mut gui, p[0]), (edit(2.0), true, true));

    // A manual change may replace anything, resets and other sources are covered too.
    let r = changed(&mut gui, set(p[1], Some(edit(1.0)), None)).entry;
    assert_eq!(changed(&mut mcp, set(p[1], None, None)).conflicts.len(), 1);
    edit(4.0).save_sidecar(&l.path("photos/DSC2.ARW")).unwrap(); // by hand, outside the catalogue
    assert_eq!(changed(&mut mcp, set(p[2], Some(edit(1.0)), None)).conflicts.len(), 1);

    // Nor does an automated undo.
    let Response::Changed(u) = undo(&mut mcp, r).unwrap() else { panic!() };
    assert_eq!((u.conflicts.len(), get(&mut gui, p[1]).0), (1, edit(1.0)));
    assert!(matches!(mcp.execute(Request::Undo { entry: r, confirm: true }).unwrap(), Response::Undone { .. }));
    assert_eq!(get(&mut gui, p[1]), (edit(2.0), true, true));
    assert_eq!(undo(&mut gui, manual).unwrap_err().code, Code::Superseded);
}

// ---------------------------------------------------------------- style history

#[test]
fn history_holds_final_settings_and_context() {
    let l = Lab::new();
    let mut c = l.library(3);
    let p = ids(&mut c);
    let mut e = edit(0.5);
    e.wb = WhiteBalance::Custom { temp: 5000.0, tint: 3.0 };
    e.camera_profile = Some(l.path("secret/Camera.dcp"));
    changed(&mut c, set(p[0], Some(edit(0.1)), None));
    changed(&mut c, set(p[0], Some(e), None));
    changed(&mut c, Request::SetEdits { edits: vec![SetEdit { photo: p[1], edit: Some(edit(1.0)), approval: None }], automatic: true });
    let color = chambre_noire::color::CameraColor { matrices: vec![(6504.0, chambre_noire::color::XYZ_TO_SRGB)], neutral: [0.5, 1.0, 0.7] };
    let src = chambre_noire::raw::Source::from_pixels(40, 40, vec![[3000, 9000, 5000]; 1600], color);
    c.record_context(p[0], &src).unwrap();
    let history = |c: &mut Core, automatic| match c.execute(Request::History { filter: Filter::default(), automatic, offset: 0, limit: None }).unwrap() {
        Response::History { records } => records,
        r => panic!("{r:?}"),
    };
    let all = history(&mut c, None);
    assert_eq!(all.len(), 2, "one record per edited photo");
    let r = history(&mut c, Some(false)).remove(0);
    assert_eq!((r.photo, r.edit.tone.exposure, r.shot.iso, r.automatic), (p[0], 0.5, Some(400), false));
    assert_eq!(r.edit.camera_profile, Some("Camera.dcp".into()), "no local folder");
    let ctx = r.context.unwrap();
    assert!(ctx.temp > 2000.0 && ctx.luma_ev[3] < 0.0 && ctx.histogram.len() == 64);
    assert_eq!(history(&mut c, Some(true))[0].context, None);
    undo(&mut c, None).unwrap();
    assert_eq!(history(&mut c, None).len(), 1, "follows undo");
}

// ---------------------------------------------------------------- catalogue safety

#[test]
fn damaged_catalogue_is_reported_and_recovered() {
    let l = Lab::new();
    let mut c = l.library(20);
    let p = ids(&mut c);
    changed(&mut c, rate(p.clone(), 3));
    let a = collection(&mut c, None, "A", p.clone());
    c.execute(Request::Backup).unwrap();
    changed(&mut c, rate(vec![p[0]], 5)); // after the backup: only the sidecar has it
    let data = l.path("data");
    assert_eq!(Core::recover(&data, &RecoverFrom::Latest, Origin::Gui).err().unwrap().code, Code::Busy, "still open");
    drop(c);

    let db = data.join("catalogue.db");
    let sound = std::fs::read(&db).unwrap();
    let mut holes = sound.clone();
    holes[4096..].chunks_mut(4096).step_by(2).for_each(|page| page[..200].fill(0xff));
    let damages: [(&str, &[u8]); 4] = [("not a database", b"garbage, garbage, garbage"), ("truncated", &sound[..sound.len() / 2]), ("damaged pages", &holes), ("empty", b"")];
    for (what, bytes) in damages {
        for f in ["catalogue.db-wal", "catalogue.db-shm"] {
            let _ = std::fs::remove_file(data.join(f));
        }
        std::fs::write(&db, bytes).unwrap();
        let e = Core::open(&data, Origin::Gui).err().unwrap_or_else(|| panic!("{what}: opened"));
        assert_eq!(e.code, Code::Damaged, "{what}: {e}");
        assert!(e.message.contains("sauvegarde"), "{e}");
        assert_eq!(std::fs::read(&db).unwrap(), bytes, "{what}: left as it was");
        // The latest backup may be damaged as well: an older one is used.
        std::fs::write(data.join("sauvegardes/catalogue-99991231-000000-000.db"), b"garbage").unwrap();
        let (mut c, r) = Core::recover(&data, &RecoverFrom::Latest, Origin::Gui).unwrap();
        assert_eq!(r.updated, [p[0]], "{what}");
        assert_eq!(photos(&mut c, everything()).iter().map(|p| p.marks.rating as usize).sum::<usize>(), 5 + 19 * 3);
        assert_eq!(within(&mut c, a).len(), 20);
    }
    let aside = std::fs::read_dir(&data).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("endommage-"));
    assert_eq!(aside.count(), 4, "damaged files are kept");

    // No backup at all: start afresh, the sidecars bring back ratings.
    std::fs::remove_dir_all(data.join("sauvegardes")).unwrap();
    std::fs::write(&db, b"garbage").unwrap();
    assert_eq!(Core::open(&data, Origin::Gui).err().unwrap().code, Code::Damaged);
    let (mut c, _) = Core::recover(&data, &RecoverFrom::Empty, Origin::Gui).unwrap();
    import(&mut c, ImportRequest::in_place(l.path("photos")));
    assert_eq!(photos(&mut c, Filter { rating_min: Some(3), ..Default::default() }).len(), 20);
}

#[test]
fn backups_rotate() {
    let l = Lab::new();
    let mut c = l.library(1);
    let data = l.path("data");
    assert_eq!(catalog::backups(&data).len(), 1, "made on opening");
    for _ in 0..14 {
        c.execute(Request::Backup).unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    let n = catalog::backups(&data).len();
    assert!((3..=4).contains(&n), "{n}"); // one more if the day changed meanwhile
    drop(l.core(Origin::Gui));
    assert_eq!(catalog::backups(&data).len(), n, "daily: none added on reopening");
}

/// Every file below a folder with its contents.
fn contents(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    tree(dir).into_iter().map(|p| (p.clone(), std::fs::read(&p).unwrap())).collect()
}

fn set_version(db: &Path, version: i64) {
    let db = rusqlite::Connection::open(db).unwrap();
    db.pragma_update(None, "user_version", version).unwrap();
    db.query_row("PRAGMA journal_mode = DELETE", [], |_| Ok(())).unwrap(); // a single file
}

#[test]
fn catalogues_of_other_versions_are_only_replaced_on_demand() {
    for version in [0, 1, 2, 3] {
        let l = Lab::new();
        let mut c = l.library(3);
        let p = ids(&mut c);
        let mut m = mark(vec![p[0]]);
        if let Request::Mark { rating, flag, label, add_keywords, .. } = &mut m {
            (*rating, *flag, *label, *add_keywords) = (Some(4), Some(Flag::Picked), Some(Label::Blue), vec!["mer".into()]);
        }
        changed(&mut c, m);
        changed(&mut c, set(p[1], Some(edit(0.7)), None));
        collection(&mut c, None, "Perdue", p.clone());
        c.execute(Request::Backup).unwrap();
        let photo = photos(&mut c, Filter { rating_min: Some(4), ..Default::default() }).remove(0);
        drop(c);
        let data = l.path("data");
        set_version(&data.join("catalogue.db"), version);
        let backups = tree(&data.join("sauvegardes"));
        for b in &backups {
            set_version(b, version);
        }
        // Former thumbnails, one file each, and a file that has nothing to do with them.
        let former = l.write("data/vignettes/ab/ab00112233445566778899aabbccddee.jpg", b"x");
        let own = l.write("data/vignettes/ab/moi.jpg", b"x");
        std::fs::write(data.join("autre.txt"), b"x").unwrap();
        let files = contents(&data);
        for origin in [Origin::Gui, Origin::Mcp, Origin::Cli] {
            let e = Core::open(&data, origin).err().unwrap();
            assert_eq!(e.code, Code::OtherVersion, "{version}: {e}");
            assert!(e.message.contains("Ouvrez l'application"), "{e}");
        }
        assert!(contents(&data) == files, "{version}: nothing is written");
        // Restoring a backup is no way around it.
        assert!(catalog::backups(&data).is_empty());

        // Somebody else, such as an older release still open, uses it.
        let other = std::fs::File::open(data.join("catalogue.lock")).unwrap();
        other.lock_shared().unwrap();
        assert_eq!(Core::replace_other_version(&data, Origin::Gui).err().unwrap().code, Code::Busy);
        drop(other);
        assert!(contents(&data) == files);

        let mut c = Core::replace_other_version(&data, Origin::Gui).unwrap();
        assert!(ids(&mut c).is_empty() && nodes(&mut c).is_empty());
        assert!(!former.exists());
        for f in backups.iter().chain([&data.join("autre.txt"), &own]) {
            assert!(std::fs::read(f).unwrap() == files[f], "{} stays", f.display());
        }
        import(&mut c, ImportRequest::in_place(l.path("photos")));
        let back = photos(&mut c, Filter { rating_min: Some(4), ..Default::default() }).remove(0);
        assert_eq!((back.name, back.marks), (photo.name, photo.marks));
        let edited = photos(&mut c, Filter { edited: Some(true), ..Default::default() });
        assert_eq!(get(&mut c, edited[0].id).0, edit(0.7));
        drop(c);
        // The old backups do not make the new catalogue look damaged.
        assert_eq!(ids(&mut l.core(Origin::Gui)).len(), 3);
        assert_eq!(Core::replace_other_version(&data, Origin::Gui).map(|mut c| ids(&mut c).len()).unwrap(), 3, "only acts on another version");
    }
}

/// After a crash, changes are still in the log beside the catalogue.
#[test]
fn the_log_of_another_version_is_left_alone_too() {
    let l = Lab::new();
    drop(l.library(2));
    let data = l.path("data");
    set_version(&data.join("catalogue.db"), 2);
    let elsewhere = l.path("autre");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let db = rusqlite::Connection::open(data.join("catalogue.db")).unwrap();
    db.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(())).unwrap();
    db.execute("UPDATE photos SET rating = 5", []).unwrap();
    for f in ["catalogue.db", "catalogue.db-wal"] {
        std::fs::copy(data.join(f), elsewhere.join(f)).unwrap();
    }
    drop(db);
    let log = std::fs::read(elsewhere.join("catalogue.db-wal")).unwrap();
    assert!(!log.is_empty());
    let main = std::fs::read(elsewhere.join("catalogue.db")).unwrap();
    assert_eq!(Core::open(&elsewhere, Origin::Mcp).err().unwrap().code, Code::OtherVersion);
    assert!(std::fs::read(elsewhere.join("catalogue.db")).unwrap() == main && std::fs::read(elsewhere.join("catalogue.db-wal")).unwrap() == log);
    let mut c = Core::replace_other_version(&elsewhere, Origin::Gui).unwrap();
    assert!(ids(&mut c).is_empty());
}

#[test]
fn photos_without_the_value_come_last_both_ways() {
    let l = Lab::new();
    let shot = |name: &str, seed, model, lens, iso, date| l.write(&format!("p/{name}.ARW"), &raw(&Shot { model, lens, iso, date, seed, ..Default::default() }));
    let mut c = l.core(Origin::Gui);
    // Added one after the other, in another order than their names.
    for (name, model, lens, iso, date) in [
        ("c", "ILCE-7M4", "FE 35mm", 800, "2025:01:03 08:00:00"),
        ("a", "ILCE-7M5", "", 0, "0000:00:00 00:00:00"),
        ("b", "ilce-1", "FE 24mm", 100, "2025:01:01 08:00:00"),
    ] {
        let p = shot(name, iso as u32, model, lens, iso, date);
        c.execute(Request::AddFiles { paths: vec![p] }).unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
    let p = photos_by(&mut c, everything(), Sort { key: SortKey::Name, descending: false });
    changed(&mut c, rate(vec![p[1].id], 2));
    changed(&mut c, rate(vec![p[2].id], 5));
    let mut order = |key, descending| -> String {
        photos_by(&mut c, everything(), Sort { key, descending }).iter().map(|p| p.name[..1].to_owned()).collect()
    };
    for (key, up, down) in [
        (SortKey::Date, "bca", "cba"),
        (SortKey::Added, "cab", "bac"),
        (SortKey::Name, "abc", "cba"),
        (SortKey::Rating, "bca", "cba"),
        (SortKey::Lens, "bca", "cba"),
        (SortKey::Iso, "bca", "cba"),
    ] {
        assert_eq!((order(key, false).as_str(), order(key, true).as_str()), (up, down), "{key:?}");
    }
    let Response::Facets(f) = c.execute(Request::Facets).unwrap() else { panic!() };
    assert_eq!((f.isos, f.lenses.len()), (vec![(100, 1), (800, 1)], 2));
    // Taken out then brought back: the date it was added is part of what undo restores.
    let first = p[2].id;
    let r = Request::RemoveFromLibrary { photos: vec![first].into(), confirm: true };
    changed(&mut c, r);
    undo(&mut c, None).unwrap();
    assert_eq!(photos_by(&mut c, everything(), Sort { key: SortKey::Added, descending: false })[0].id, first);
}

/// Runs `helper_process` in another process.
fn helper(job: &str, l: &Lab) -> std::process::Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "helper_process", "--ignored", "--nocapture"])
        .env("CN_TEST_JOB", job)
        .env("CN_TEST_DIR", l.path(""))
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

#[test]
#[ignore = "started by other tests"]
fn helper_process() {
    let Ok(job) = std::env::var("CN_TEST_JOB") else { return };
    let dir = PathBuf::from(std::env::var("CN_TEST_DIR").unwrap());
    let mut c = Core::open(&dir.join("data"), Origin::Mcp).unwrap();
    match job.as_str() {
        "import" => eprintln!("{:#?}", import(&mut c, ImportRequest::copy(dir.join("card"), dir.join("dest")))),
        "keywords" => {
            let p = ids(&mut c);
            for i in 0..50 {
                let mut r = mark(p.clone());
                if let Request::Mark { add_keywords, .. } = &mut r {
                    add_keywords.push(format!("{}-{i}", std::process::id()));
                }
                assert!(changed(&mut c, r).failed.is_empty());
            }
        }
        _ => panic!("{job}"),
    }
}

#[test]
fn processes_write_at_once_and_notice_each_other() {
    let l = Lab::new();
    let mut c = l.library(5);
    assert!(!c.changed_elsewhere());
    let p = ids(&mut c);
    let mut children = [helper("keywords", &l), helper("keywords", &l), helper("keywords", &l)];
    for i in 0..50 {
        let r = changed(&mut c, rate(p.clone(), 1 + i % 5));
        assert!(r.failed.is_empty());
    }
    for child in &mut children {
        assert!(child.wait().unwrap().success());
    }
    assert!(c.changed_elsewhere());
    assert!(!c.changed_elsewhere());
    changed(&mut c, rate(p, 2));
    assert!(!c.changed_elsewhere(), "own changes are not news");
    let mut other = l.core(Origin::Cli);
    let all = ids(&mut other);
    c.changed_elsewhere();
    refresh(&mut other);
    changed(&mut other, rate(all, 2));
    assert!(!c.changed_elsewhere(), "commands that change nothing stay silent");
    for photo in photos(&mut c, everything()) {
        assert_eq!((photo.marks.keywords.len(), photo.marks.rating), (150, 2), "no lost update");
        assert_eq!(Sidecar::load(Path::new(&photo.path)).unwrap().unwrap().marks, photo.marks);
    }
    let Response::Journal { entries } = c.execute(Request::Journal { after: 1, limit: None }).unwrap() else { panic!() };
    assert_eq!(entries.iter().filter(|e| e.origin == Origin::Mcp).count(), 150);
}

#[test]
fn many_can_open_a_new_catalogue_at_once() {
    let l = Lab::new();
    let data = l.path("data");
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| Core::open(&data, Origin::Cli).unwrap());
        }
    });
}

// ---------------------------------------------------------------- commands as data

#[test]
fn requests_and_responses_are_plain_json() {
    let l = Lab::new();
    let mut c = l.library(2);
    let mut run = |json: &str| -> serde_json::Value {
        let r: Request = serde_json::from_str(json).unwrap_or_else(|e| panic!("{json}: {e}"));
        assert_eq!(serde_json::from_str::<Request>(&serde_json::to_string(&r).unwrap()).unwrap(), r);
        let out = c.execute(r).unwrap();
        let text = serde_json::to_string(&out).unwrap();
        assert_eq!(serde_json::from_str::<Response>(&text).unwrap(), out, "{text}");
        serde_json::from_str(&text).unwrap()
    };
    let v = run(r#"{"command": "photos", "filter": {"iso_min": 100}, "sort": {"key": "name"}, "limit": 1}"#);
    assert_eq!((&v["result"], &v["total"], &v["photos"][0]["camera"]), (&"photos".into(), &2.into(), &"Sony ILCE-7M4".into()));
    let id = &v["photos"][0]["id"];
    run(&format!(r#"{{"command": "mark", "photos": {{"photos": [{id}]}}, "rating": 3, "label": "red"}}"#));
    run(&format!(r#"{{"command": "set_edits", "edits": [{{"photo": {id}, "edit": {{"tone": {{"exposure": 0.4}}}}}}]}}"#));
    let v = run(&format!(r#"{{"command": "get_edit", "photo": {id}}}"#));
    assert_eq!(v["edit"]["tone"]["exposure"].as_f64().map(|x| (x * 10.0).round()), Some(4.0));
    let g = run(r#"{"command": "create_group", "name": "Couleurs"}"#)["id"].clone();
    let n = run(&format!(r#"{{"command": "create_collection", "name": "Rouges", "parent": {g}, "photos": {{"filter": {{"labels": ["red"]}}}}}}"#))["id"].clone();
    run(&format!(r#"{{"command": "move_node", "node": {n}, "to": "top", "before": {g}}}"#));
    run(&format!(r#"{{"command": "move_node", "node": {n}, "to": {{"group": {g}}}}}"#));
    assert_eq!(run(&format!(r#"{{"command": "collections_of", "photo": {id}}}"#))["collections"], serde_json::json!([n]));
    assert_eq!(run(&format!(r#"{{"command": "delete_node", "node": {g}}}"#))["collections"], 1);
    for simple in ["facets", "collections", "history", "journal", "refresh", "undo", "backup", "storage"] {
        run(&format!(r#"{{"command": "{simple}"}}"#));
    }
    for to in ["library", "sidecars"] {
        assert_eq!(run(&format!(r#"{{"command": "change_storage", "to": "{to}"}}"#))["storage"], to);
    }
    run(&format!(r#"{{"command": "import", "sources": [{}], "collection": {{"new": "Tout"}}}}"#, serde_json::to_string(&l.path("photos")).unwrap()));
    assert!(serde_json::from_str::<Request>(r#"{"command": "photos", "filter": {"typo": 1}}"#).is_err());
    let e = c.execute(Request::GetEdit { photo: 999 }).unwrap_err();
    assert_eq!(serde_json::to_value(&e).unwrap()["code"], "not_found");
}

/// Runs every command that takes photos, then checks the RAW files byte for byte.
#[test]
fn originals_never_change() {
    let l = Lab::new();
    l.photos("card", 6);
    let card = originals(&l.path("card"));
    let mut c = l.library(6);
    let before = originals(&l.path("photos"));
    let p = ids(&mut c);
    import(&mut c, ImportRequest { skip_duplicates: false, ..ImportRequest::copy(l.path("card"), l.path("dest")) });
    changed(&mut c, rate(p.clone(), 5));
    changed(&mut c, set(p[0], Some(edit(1.0)), None));
    let g = group(&mut c, None, "G");
    let a = collection(&mut c, Some(g), "A", p.clone());
    c.execute(Request::Thumbnails { photos: p.clone().into() }).unwrap();
    c.execute(Request::Analyze { photos: p.clone().into() }).unwrap();
    c.execute(Request::Relink { folder: l.path("card") }).unwrap();
    changed(&mut c, Request::DeleteNode { node: a, confirm: false });
    changed(&mut c, Request::DeleteNode { node: g, confirm: false });
    c.execute(Request::RemoveFromLibrary { photos: p.into(), confirm: true }).unwrap();
    refresh(&mut c);
    while undo(&mut c, None).is_ok() {}
    assert!(ids(&mut c).is_empty());
    assert_eq!((before, card), (originals(&l.path("photos")), originals(&l.path("card"))));
    assert_eq!(originals(&l.path("dest")).len(), 6);
}

// ---------------------------------------------------------------- scale

#[test]
fn ten_thousand_photos() {
    let l = Lab::new();
    for i in 0..10_000u32 {
        let date = format!("{}:{:02}:{:02} {:02}:{:02}:00", 2015 + i / 1000, 1 + i / 28 % 12, 1 + i % 28, i % 24, i % 60);
        let s = Shot {
            seed: i,
            date: &date,
            iso: 100 << (i % 8),
            model: ["ILCE-7M4", "ILCE-7M5"][i as usize % 2],
            lens: ["FE 35mm F1.4 GM", "FE 200-600mm F5.6-6.3 G OSS", "FE 24-70mm F2.8 GM II"][i as usize % 3],
            ..Default::default()
        };
        l.write(&format!("photos/{:02}/DSC{i:05}.ARW", i / 200), &raw(&s));
    }
    let mut times = vec![];
    let mut time = |what: &str, limit: f64, f: &mut dyn FnMut()| {
        let t = Instant::now();
        f();
        let s = t.elapsed().as_secs_f64();
        times.push(format!("{what:<32} {:8.1} ms", s * 1000.0));
        // Generous: guards against a change of order of magnitude, not against a busy machine.
        assert!(s < limit, "{what}: {s:.2} s");
    };
    let mut c = l.core(Origin::Gui);
    time("import in place", 60.0, &mut || assert_eq!(import(&mut c, ImportRequest::in_place(l.path("photos"))).added.len(), 10_000));
    time("same import again", 60.0, &mut || assert_eq!(import(&mut c, ImportRequest::in_place(l.path("photos"))).already.len(), 10_000));
    let all = ids(&mut c);
    time("rate 1", 5.0, &mut || drop(changed(&mut c, rate(vec![all[5]], 4))));
    time("rate 10000", 60.0, &mut || assert_eq!(changed(&mut c, rate(all.clone(), 3)).photos.len(), 10_000));
    let preset = Preset { name: "Lot".into(), include_wb: false, include_masks: false, only: None, edit: edit(0.3) };
    let batch = Request::ApplyPreset { photos: all.clone().into(), preset, automatic: false, approvals: vec![] };
    time("preset on 10000", 60.0, &mut || assert_eq!(changed(&mut c, batch.clone()).photos.len(), 10_000));
    time("undo it", 60.0, &mut || drop(undo(&mut c, None).unwrap()));
    time("redo it", 60.0, &mut || {
        let Response::Journal { entries } = c.execute(Request::Journal { after: 0, limit: Some(1) }).unwrap() else { panic!() };
        undo(&mut c, Some(entries[0].id)).unwrap();
    });
    time("list 10000", 2.0, &mut || assert_eq!(photos(&mut c, Filter::default()).len(), 10_000));
    time("page of 200", 5.0, &mut || {
        drop(c.execute(Request::Photos { filter: Filter::default(), sort: Sort::default(), offset: 5000, limit: Some(200) }).unwrap())
    });
    let f = Filter { text: Some("dsc012".into()), iso_min: Some(400), edited: Some(true), ..Default::default() };
    time("text, ISO and edited", 5.0, &mut || assert!(!photos(&mut c, f.clone()).is_empty()));
    time("facets", 5.0, &mut || drop(c.execute(Request::Facets).unwrap()));
    time("edits to the library only", 120.0, &mut || assert_eq!(keep_in(&mut c, Storage::Library).photos, 10_000));
    changed(&mut c, rate(vec![all[5]], 5));
    time("backup on closing", 10.0, &mut || c.backup_before_closing());
    time("edits back beside the photos", 120.0, &mut || assert_eq!(keep_in(&mut c, Storage::Sidecars).photos, 10_000));
    time("collection of 10000", 10.0, &mut || assert!(collection(&mut c, None, "Tout", all.clone()) > 0));
    let a = nodes(&mut c)[0].id;
    time("list it in manual order", 2.0, &mut || assert_eq!(within(&mut c, a).len(), 10_000));
    time("move last photo first", 5.0, &mut || {
        drop(changed(&mut c, Request::ArrangePhotos { collection: a, photos: vec![all[9999]], before: Some(all[0]) }))
    });
    // 1000 nodes: 10 groups of 9 groups of 10 collections, 100 photos in each collection.
    {
        let mut db = rusqlite::Connection::open(l.path("data/catalogue.db")).unwrap();
        let tx = db.transaction().unwrap();
        let add = |kind: &str, parent: Option<i64>, i: usize| {
            tx.execute("INSERT INTO nodes(kind, parent, name, position) VALUES (?1, ?2, ?1 || ?3, ?3)", rusqlite::params![kind, parent, i as i64]).unwrap();
            tx.last_insert_rowid()
        };
        let mut k = 0;
        for i in 0..10 {
            let top = add("group", None, i);
            for j in 0..9 {
                let g = add("group", Some(top), j);
                for n in 0..10 {
                    let node = add("collection", Some(g), n);
                    for x in 0..100 {
                        tx.execute("INSERT INTO collection_photos(collection, photo, position) VALUES (?, ?, ?)", [node, all[(k * 37 + x) % 10_000], x as i64]).unwrap();
                    }
                    k += 1;
                }
            }
        }
        tx.commit().unwrap();
    }
    time("tree of 1001 nodes, counted", 5.0, &mut || assert_eq!(nodes(&mut c).len(), 1001));
    let top = nodes(&mut c)[1].clone();
    time("photos of a large group", 5.0, &mut || assert_eq!(within(&mut c, top.id).len(), top.photos));
    let made = std::cell::Cell::new(0);
    time("new collection among them", 5.0, &mut || made.set(collection(&mut c, Some(top.id), "Une", vec![all[0]])));
    time("move it", 5.0, &mut || drop(changed(&mut c, move_to(made.get(), Destination::Top, Some(top.id)))));
    time("delete a group of 100 nodes", 2.0, &mut || drop(changed(&mut c, Request::DeleteNode { node: top.id, confirm: true })));
    time("undo it (tree)", 5.0, &mut || drop(undo(&mut c, None).unwrap()));
    assert_eq!(within(&mut c, top.id).len(), top.photos);
    time("history of 10000", 5.0, &mut || drop(c.execute(Request::History { filter: Filter::default(), automatic: None, offset: 0, limit: None }).unwrap()));
    time("refresh from disk", 60.0, &mut || assert!(refresh(&mut c).missing.is_empty()));
    time("backup", 20.0, &mut || drop(c.execute(Request::Backup).unwrap()));
    drop(c);
    time("open", 5.0, &mut || drop(l.core(Origin::Gui)));
    let size = std::fs::metadata(l.path("data/catalogue.db")).unwrap().len();
    println!("{}\ncatalogue: {:.1} MB", times.join("\n"), size as f64 / 1e6);
}

/// `CN_TEST_RAW=/folder/with/raw cargo test real_photos -- --nocapture`
#[test]
fn real_photos() {
    let Some(dir) = std::env::var_os("CN_TEST_RAW") else { return };
    let l = Lab::new();
    for e in std::fs::read_dir(dir).unwrap().flatten().filter(|e| chambre_noire::raw::is_raw(&e.path())) {
        std::fs::create_dir_all(l.path("card")).unwrap();
        std::fs::copy(e.path(), l.path("card").join(e.file_name())).unwrap();
    }
    let before = originals(&l.path("card"));
    let mut c = l.core(Origin::Gui);
    let t = Instant::now();
    let r = import(&mut c, ImportRequest::copy(l.path("card"), l.path("dest")));
    println!("copy and verify: {:?}\n{r:#?}", t.elapsed());
    assert_eq!((r.added.len(), r.warnings.len(), r.errors.len()), (before.len(), 0, 0));
    let p = ids(&mut c);
    for photo in photos(&mut c, everything()) {
        println!("{photo:?}");
        assert!(photo.shot.iso.is_some() && !photo.shot.lens.is_empty() && photo.shot.taken.is_some());
    }
    let t = Instant::now();
    let Response::Thumbnails { thumbnails } = c.execute(Request::Thumbnails { photos: p.clone().into() }).unwrap() else { panic!() };
    println!("thumbnails: {:?}", t.elapsed());
    for t in thumbnails {
        assert_eq!(image::load_from_memory(&t.jpeg.unwrap()).unwrap().width(), 512);
    }
    let t = Instant::now();
    assert_eq!(changed(&mut c, Request::Analyze { photos: p.clone().into() }).photos.len(), p.len());
    println!("analyze: {:?}", t.elapsed());
    changed(&mut c, Request::SetEdits { edits: p.iter().map(|&photo| SetEdit { photo, edit: Some(edit(0.3)), approval: None }).collect(), automatic: false });
    println!("{:#?}", c.execute(Request::History { filter: everything(), automatic: None, offset: 0, limit: None }).unwrap());
    assert_eq!(before, originals(&l.path("card")));
}

#[test]
fn single_files_are_added_in_place_and_looked_up_afterwards() {
    let lab = Lab::new();
    lab.photos("photos", 3);
    let before = originals(&lab.path("photos"));
    let mut c = lab.core(Origin::Gui);
    let mut add = |paths: Vec<PathBuf>| match c.execute(Request::AddFiles { paths }).unwrap() {
        Response::FilesAdded { entry, photos, failed } => (entry, photos, failed),
        r => panic!("{r:?}"),
    };
    let text = lab.write("photos/notes.txt", b"no photo");
    let (entry, first, failed) = add(vec![lab.path("photos/DSC1.ARW"), text.clone(), lab.path("photos/absent.ARW")]);
    assert!(entry.is_some());
    assert_eq!(first.len(), 1, "neighbours are left out");
    assert_eq!(failed.len(), 2);
    assert_eq!(failed[0].path, text);

    let (entry, again, _) = add(vec![lab.path("photos/DSC1.ARW")]);
    assert_eq!((entry, &again), (None, &first), "nothing new, nothing in the journal");

    // The file moves: the same photo follows it, with its settings.
    std::fs::rename(lab.path("photos/DSC1.ARW"), lab.path("photos/moved.ARW")).unwrap();
    let (_, moved, _) = add(vec![lab.path("photos/moved.ARW")]);
    assert_eq!(moved, first);
    std::fs::rename(lab.path("photos/moved.ARW"), lab.path("photos/DSC1.ARW")).unwrap();
    assert_eq!(originals(&lab.path("photos")), before);

    // One entry to undo.
    match c.execute(Request::Undo { entry: None, confirm: false }).unwrap() {
        Response::Undone { label, .. } => assert_eq!(label, "Ajout d'une photo"),
        r => panic!("{r:?}"),
    }
}

/// Volumes of a Mac usually ignore case and the way accents are written: paths are compared as
/// the disk holds them, see `catalog::path_key`.
#[test]
#[cfg(target_os = "macos")]
fn a_photo_has_one_identity_however_its_path_is_typed() {
    let l = Lab::new();
    l.photos("Photos d’\u{c9}t\u{e9}", 2);
    let mut c = l.core(Origin::Gui);
    assert_eq!(import(&mut c, ImportRequest::in_place(l.path("Photos d’\u{c9}t\u{e9}"))).added.len(), 2);
    let mut tried = 0;
    for name in ["photos D’\u{e9}T\u{c9}", "Photos d’E\u{301}te\u{301}"] {
        let typed = l.dir.path().join(name);
        if !typed.exists() {
            eprintln!("skipped: this volume tells {name} apart");
            continue;
        }
        tried += 1;
        let r = import(&mut c, ImportRequest { skip_duplicates: false, ..ImportRequest::in_place(&typed) });
        assert_eq!((r.added.len(), r.already.len()), (0, 2), "{r:?}");
        let file = typed.join("dsc0.arw");
        match c.execute(Request::AddFiles { paths: vec![file] }).unwrap() {
            Response::FilesAdded { photos, failed, .. } => assert!(photos.len() == 1 && failed.is_empty(), "{failed:?}"),
            r => panic!("{r:?}"),
        }
        assert_eq!(ids(&mut c).len(), 2);
    }
    eprintln!("{tried} other spellings tried");
}

/// `SAMPLE_DNG=file cargo test --test library -- --ignored a_photo_to_try_the_programs_with`
#[test]
#[ignore = "only writes a photo, for packaging/macos/smoke.sh"]
fn a_photo_to_try_the_programs_with() {
    std::fs::write(std::env::var_os("SAMPLE_DNG").unwrap(), common::dng(&Default::default())).unwrap();
}
