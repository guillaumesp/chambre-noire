//! Presets offered by the interface: built-in ones, then those of the user.
use crate::params::{Edit, Preset, write_atomic};
use crate::xmp;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub preset: Preset,
    /// `None`: built in.
    pub file: Option<PathBuf>,
}

pub struct Presets {
    dir: PathBuf,
    pub items: Vec<Item>,
    /// Files that could not be read, in French.
    pub warnings: Vec<String>,
}

impl Presets {
    pub fn load(dir: &Path) -> Presets {
        let mut p = Presets { dir: dir.to_owned(), items: vec![], warnings: vec![] };
        p.reload();
        p
    }

    pub fn reload(&mut self) {
        self.items = Preset::builtin().into_iter().map(|preset| Item { preset, file: None }).collect();
        let mut own = vec![];
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let file = e.path();
            if file.extension().is_some_and(|x| x == "json") {
                match Preset::load(&file) {
                    Ok(preset) => own.push(Item { preset, file: Some(file) }),
                    Err(e) => self.warnings.push(format!("{e:#}")),
                }
            }
        }
        own.sort_by_key(|i| crate::catalog::fold(&i.preset.name));
        self.items.extend(own);
    }

    pub fn is_taken(&self, name: &str) -> bool {
        let n = crate::catalog::fold(name.trim());
        self.items.iter().any(|i| crate::catalog::fold(&i.preset.name) == n)
    }

    /// Writes a new preset, or replaces the user preset of the same name.
    pub fn save(&mut self, name: &str, edit: &Edit, include_wb: bool, include_masks: bool) -> Result<()> {
        let mut edit = xmp::portable(edit);
        edit.geometry = Default::default();
        edit.lens = Default::default();
        if !include_wb {
            edit.wb = Default::default();
        }
        if !include_masks {
            edit.masks.clear();
        }
        self.write(Preset { name: name.trim().to_owned(), include_wb, include_masks, only: None, edit })
    }

    fn write(&mut self, preset: Preset) -> Result<()> {
        let n = crate::catalog::fold(&preset.name);
        let same = self.items.iter().find(|i| i.file.is_some() && crate::catalog::fold(&i.preset.name) == n);
        let file = match same.and_then(|i| i.file.clone()) {
            Some(f) => f,
            None => self.free_file(&preset.name),
        };
        std::fs::create_dir_all(&self.dir).with_context(|| format!("création de {}", self.dir.display()))?;
        write_atomic(&file, |t| Ok(std::fs::write(t, serde_json::to_vec_pretty(&preset)?)?))?;
        self.reload();
        Ok(())
    }

    /// Two names may differ only by characters that file names cannot hold.
    fn free_file(&self, name: &str) -> PathBuf {
        let stem: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' }).collect();
        let first = self.dir.join(format!("{stem}.json"));
        std::iter::once(first).chain((2..).map(|i| self.dir.join(format!("{stem}-{i}.json")))).find(|p| !p.exists()).unwrap()
    }

    pub fn delete(&mut self, file: &Path) -> Result<()> {
        std::fs::remove_file(file).with_context(|| format!("suppression de {}", file.display()))?;
        self.reload();
        Ok(())
    }

    /// Imports a Lightroom preset; returns its name and what could not be converted, in French.
    pub fn import(&mut self, file: &Path) -> Result<(String, Vec<String>)> {
        let (mut preset, warnings) = xmp::import_preset(file)?;
        if self.is_taken(&preset.name) {
            let base = preset.name.clone();
            preset.name = (2..).map(|i| format!("{base} {i}")).find(|n| !self.is_taken(n)).unwrap();
        }
        let name = preset.name.clone();
        self.write(preset)?;
        Ok((name, warnings))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{Mask, Shape, WhiteBalance};

    #[test]
    fn user_presets_are_saved_replaced_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = Presets::load(&dir.path().join("presets"));
        let builtin = p.items.len();
        let mut e = Edit { vibrance: 12.0, wb: WhiteBalance::Custom { temp: 4000.0, tint: 0.0 }, ..Default::default() };
        e.geometry.angle = 4.0;
        e.masks.push(Mask::new("m", Shape::Brush { strokes: vec![] }));
        p.save(" Été ", &e, false, true).unwrap();
        let saved = p.items.last().unwrap().clone();
        assert_eq!((saved.preset.name.as_str(), saved.preset.edit.vibrance), ("Été", 12.0));
        assert_eq!((saved.preset.edit.wb, saved.preset.edit.masks.len()), (WhiteBalance::AsShot, 1));
        assert_eq!(saved.preset.edit.geometry, Default::default());
        assert!(p.is_taken("ete") && p.is_taken("Paysage"));

        p.save("Été", &Edit { vibrance: 20.0, ..Default::default() }, true, false).unwrap();
        assert_eq!((p.items.len(), p.items.last().unwrap().preset.edit.vibrance), (builtin + 1, 20.0));
        // Same file name once cleaned, yet another preset.
        p.save("a/b", &e, false, false).unwrap();
        p.save("a:b", &e, false, false).unwrap();
        assert_eq!(p.items.len(), builtin + 3);
        let file = saved.file.unwrap();
        p.delete(&file).unwrap();
        assert!(!p.is_taken("Été") && p.items.len() == builtin + 2);
    }

    #[test]
    fn lightroom_presets_keep_both_copies_and_their_warnings() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = Presets::load(dir.path());
        let file = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/lightroom-preset.xmp"));
        let (first, warnings) = p.import(file).unwrap();
        assert!(!warnings.is_empty());
        let (second, _) = p.import(file).unwrap();
        assert_eq!(second, format!("{first} 2"));
        std::fs::write(dir.path().join("bad.json"), "{").unwrap();
        p.reload();
        assert_eq!(p.warnings.len(), 1);
    }
}
