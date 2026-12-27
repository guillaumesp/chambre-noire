//! The library frozen as version 4 left it: five photos, edits, ratings, tags, nested groups,
//! collections, journal, one proposal waiting.
#![allow(dead_code)]
use chambre_noire::catalog;
use rusqlite::Connection;
use std::path::Path;

pub const NAMES: [&str; 5] = ["DSC0.ARW", "DSC1.ARW", "DSC2.ARW", "DSC3.ARW", "DSC4.dng"];
pub const SIDECARS: [&str; 3] = [
    include_str!("../fixtures/v4/DSC0.ARW.cn.json"),
    include_str!("../fixtures/v4/DSC1.ARW.cn.json"),
    include_str!("../fixtures/v4/DSC2.ARW.cn.json"),
];

/// The frozen catalogue, about photos of this folder.
fn frozen(photos: &Path) -> String {
    let dir = format!("{}{}", photos.display(), std::path::MAIN_SEPARATOR);
    let key = catalog::path_key(&dir, cfg!(windows));
    let json = |s: &str| s.replace('\\', "\\\\");
    include_str!("../fixtures/v4/catalogue.sql")
        .replace("@DIR@", &dir)
        .replace("@KEY@", &key)
        .replace("@JDIR@", &json(&dir))
        .replace("@JKEY@", &json(&key))
}

pub fn write_v4(file: &Path, photos: &Path) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    Connection::open(file).unwrap().execute_batch(&frozen(photos)).unwrap();
}
