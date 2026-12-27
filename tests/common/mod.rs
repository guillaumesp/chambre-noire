//! Small DNG files that really decode, and a library made of them.
#![allow(dead_code)]
use chambre_noire::core::*;
use chambre_noire::import::ImportRequest;
use chambre_noire::media::full_hash;
use chambre_noire::params::{Edit, Tone};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct Scene<'a> {
    /// Mean level of the sensor, up to 6000.
    pub level: u16,
    pub iso: u16,
    pub lens: &'a str,
    pub date: &'a str,
    pub seed: u16,
}

impl Default for Scene<'_> {
    fn default() -> Self {
        Scene { level: 1500, iso: 400, lens: "FE 35mm F1.4 GM", date: "2025:06:01 10:00:00", seed: 0 }
    }
}

/// Uncompressed big-endian DNG of 64 by 48 pixels, with a GPS position (12.3456, 65.4321).
pub fn dng(scene: &Scene) -> Vec<u8> {
    const W: u16 = 64;
    const H: u16 = 48;
    let mut b = b"MM\0\x2a\0\0\0\0".to_vec();
    let pixels = b.len() as u32;
    for i in 0..W as u32 * H as u32 {
        let x = i % W as u32;
        let v = scene.level as u32 * (32 + x) / 64 + (i * 31 + scene.seed as u32 * 7) % 50;
        b.extend((v.min(6000) as u16).to_be_bytes());
    }
    fn ifd(b: &mut Vec<u8>, tags: &[(u16, u16, Vec<u8>)]) -> u32 {
        let size = |t: u16| [1, 1, 1, 2, 4, 8, 1, 1, 2, 4, 8][t as usize];
        let mut table = (tags.len() as u16).to_be_bytes().to_vec();
        for (tag, ty, d) in tags {
            table.extend(tag.to_be_bytes());
            table.extend(ty.to_be_bytes());
            table.extend((d.len() as u32 / size(*ty)).to_be_bytes());
            if d.len() <= 4 {
                let mut d = d.clone();
                d.resize(4, 0);
                table.extend(d);
            } else {
                table.extend((b.len() as u32).to_be_bytes());
                b.extend(d);
                b.resize(b.len().next_multiple_of(2), 0);
            }
        }
        table.extend([0; 4]);
        let at = b.len() as u32;
        b.extend(table);
        at
    }
    let s = |v: &[u16]| v.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();
    let l = |v: &[u32]| v.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();
    let z = |s: &str| [s.as_bytes(), b"\0"].concat();
    let exif = ifd(&mut b, &[
        (0x829a, 5, l(&[1, 800])),
        (0x829d, 5, l(&[28, 10])),
        (0x8827, 3, s(&[scene.iso])),
        (0x9003, 2, z(scene.date)),
        (0x920a, 5, l(&[35, 1])),
        (0xa434, 2, z(scene.lens)),
    ]);
    let coordinate = |v: u32| l(&[v / 10000, 1, 0, 1, v % 10000, 10000]);
    let gps = ifd(&mut b, &[(1, 2, z("N")), (2, 5, coordinate(123456)), (3, 2, z("E")), (4, 5, coordinate(654321))]);
    let root = ifd(&mut b, &[
        (0x00fe, 4, l(&[0])),
        (0x0100, 3, s(&[W])),
        (0x0101, 3, s(&[H])),
        (0x0102, 3, s(&[16])),
        (0x0103, 3, s(&[1])),
        (0x0106, 3, s(&[32803])),
        (0x010f, 2, z("Test")),
        (0x0110, 2, z("Camera")),
        (0x0111, 4, l(&[pixels])),
        (0x0112, 3, s(&[1])),
        (0x0115, 3, s(&[1])),
        (0x0116, 3, s(&[H])),
        (0x0117, 4, l(&[W as u32 * H as u32 * 2])),
        (0x011c, 3, s(&[1])),
        (0x828d, 3, s(&[2, 2])),
        (0x828e, 1, vec![0, 1, 1, 2]),
        (0x8769, 4, l(&[exif])),
        (0x8825, 4, l(&[gps])),
        (0xc612, 1, vec![1, 4, 0, 0]),
        (0xc614, 2, z("Test Camera")),
        (0xc61a, 3, s(&[10])),
        (0xc61d, 3, s(&[6000])),
        (0xc61f, 4, l(&[0, 0])),
        (0xc620, 4, l(&[W as u32, H as u32])),
        (0xc621, 10, l(&[1, 1, 0, 1, 0, 1, 0, 1, 1, 1, 0, 1, 0, 1, 0, 1, 1, 1])),
        (0xc628, 5, l(&[1, 2, 1, 1, 2, 3])),
        (0xc65a, 3, s(&[21])),
    ]);
    b[4..8].copy_from_slice(&root.to_be_bytes());
    b
}

pub struct Lab {
    pub dir: tempfile::TempDir,
}

impl Lab {
    /// Photos `P0.DNG`... in `photos`, one per level, taken on different days.
    pub fn new(levels: &[u16]) -> Lab {
        let l = Lab { dir: tempfile::tempdir().unwrap() };
        l.add("photos", levels);
        l
    }

    /// Named like the interface does below `CHAMBRE_NOIRE_DIR`.
    pub fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    pub fn path(&self, p: &str) -> PathBuf {
        self.root().join(p)
    }

    pub fn add(&self, folder: &str, levels: &[u16]) {
        std::fs::create_dir_all(self.path(folder)).unwrap();
        for (i, &level) in levels.iter().enumerate() {
            let date = format!("2025:{:02}:{:02} 10:00:00", 1 + i / 28 % 12, 1 + i % 28);
            let photo = dng(&Scene { level, seed: i as u16, date: &date, ..Default::default() });
            std::fs::write(self.path(folder).join(format!("P{i}.DNG")), photo).unwrap();
        }
    }

    pub fn core(&self, origin: Origin) -> Core {
        open_beside_photos(&self.path("catalogue"), origin)
    }

    /// The application, with the photos in its library.
    pub fn app(&self) -> Core {
        let mut c = self.core(Origin::Gui);
        c.execute(Request::Import(ImportRequest::in_place(self.path("photos")))).unwrap();
        c
    }

    pub fn originals(&self) -> BTreeMap<PathBuf, String> {
        let files = std::fs::read_dir(self.path("photos")).unwrap().flatten().map(|e| e.path());
        files.filter(|p| chambre_noire::raw::is_raw(p)).map(|p| (p.clone(), full_hash(&p).unwrap())).collect()
    }
}

/// Opens the catalogue; a new one keeps the edits beside the photos, which is not the choice
/// made for new catalogues but the one most rules about sidecars are about.
pub fn open_beside_photos(dir: &Path, origin: Origin) -> Core {
    let file = dir.join("catalogue.db");
    if !file.exists() {
        drop(Core::open(dir, origin).unwrap());
        let db = rusqlite::Connection::open(file).unwrap();
        db.execute("UPDATE settings SET value = 'sidecars' WHERE name = 'storage'", []).unwrap();
    }
    Core::open(dir, origin).unwrap()
}

/// Every file below a folder, with its content.
pub fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.path().is_dir() {
            out.extend(tree(&e.path()));
        } else {
            out.insert(e.path(), std::fs::read(e.path()).unwrap());
        }
    }
    out
}

pub fn ids(c: &mut Core) -> Vec<Id> {
    match c.execute(Request::Photos { filter: Filter::default(), sort: Sort::default(), offset: 0, limit: None }).unwrap() {
        Response::Photos { photos, .. } => photos.iter().map(|p| p.id).collect(),
        r => panic!("{r:?}"),
    }
}

pub fn exposure(v: f32) -> Edit {
    Edit { tone: Tone { exposure: v, ..Default::default() }, ..Default::default() }
}

/// Edits by hand.
pub fn set(c: &mut Core, photo: Id, edit: Edit) {
    let edits = vec![SetEdit { photo, edit: Some(edit), approval: None }];
    match c.execute(Request::SetEdits { edits, automatic: false }).unwrap() {
        Response::Changed(c) => assert_eq!(c.photos, [photo], "{c:?}"),
        r => panic!("{r:?}"),
    }
}

pub fn get(c: &mut Core, photo: Id) -> (Edit, bool, bool) {
    match c.execute(Request::GetEdit { photo }).unwrap() {
        Response::Edit { edit, saved, automatic, .. } => (edit, saved, automatic),
        r => panic!("{r:?}"),
    }
}
