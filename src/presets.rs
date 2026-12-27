//! Commands on user presets. Each one is a JSON file of the preferences folder, which
//! prevails; the catalogue indexes them so that changes are recorded and undoable.
use crate::catalog::{Recorder, fold};
use crate::core::{Code, Core, Error, Id, Response, invalid};
use crate::params::{Edit, Preset};
use crate::sidecar::write_bytes;
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredPreset {
    /// `None`: built in, cannot be changed.
    pub id: Option<Id>,
    #[serde(flatten)]
    pub preset: Preset,
}

/// File name and content of each preset.
pub(crate) type Rows = BTreeMap<Id, (String, String)>;

pub(crate) fn rows(conn: &Connection) -> Result<Rows> {
    let mut s = conn.prepare("SELECT id, file, json FROM presets")?;
    Ok(s.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?.collect::<rusqlite::Result<_>>()?)
}

/// Content of each file; `None` for those that hold no preset.
fn files(dir: &Path) -> Result<BTreeMap<String, Option<String>>> {
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        r => r.with_context(|| format!("lecture de {}", dir.display()))?,
    };
    let mut out = BTreeMap::new();
    for e in entries {
        let e = e?;
        if e.path().extension().is_some_and(|x| x == "json")
            && let Ok(name) = e.file_name().into_string()
        {
            let json = std::fs::read_to_string(e.path()).ok().filter(|j| serde_json::from_str::<Preset>(j).is_ok());
            out.insert(name, json);
        }
    }
    Ok(out)
}

/// Brings the index up to date with the files; the journal must be paused. A file that
/// became unreadable keeps its last known content.
pub(crate) fn sync(conn: &Connection, dir: &Path) -> Result<()> {
    let mut files = files(dir)?;
    for (id, (file, json)) in rows(conn)? {
        match files.remove(&file) {
            None => drop(conn.execute("DELETE FROM presets WHERE id = ?", [id])?),
            Some(Some(j)) if j != json => drop(conn.execute("UPDATE presets SET json = ? WHERE id = ?", params![j, id])?),
            _ => {}
        }
    }
    for (file, json) in files {
        if let Some(j) = json {
            conn.execute("INSERT INTO presets(file, json) VALUES (?, ?)", params![file, j])?;
        }
    }
    Ok(())
}

/// Carries to the files what changed in the index since `before`.
pub(crate) fn write(rec: &mut Recorder, dir: &Path, before: &Rows) -> Result<()> {
    let now = rows(rec)?;
    let ids: Vec<Id> = before.keys().chain(now.keys()).copied().collect::<HashSet<_>>().into_iter().collect();
    for id in ids {
        let (old, new) = (before.get(&id), now.get(&id));
        if old == new {
            continue;
        }
        let Some((file, _)) = new.or(old) else { continue };
        let path = dir.join(file);
        let previous = std::fs::read(&path).ok();
        match new {
            Some((_, json)) => {
                std::fs::create_dir_all(dir).with_context(|| format!("création de {}", dir.display()))?;
                write_bytes(&path, json.as_bytes())?;
            }
            None if previous.is_some() => {
                std::fs::remove_file(&path).with_context(|| format!("suppression de {}", path.display()))?
            }
            None => {}
        }
        rec.files.push((path, previous));
    }
    Ok(())
}

impl Core {
    pub(crate) fn presets(&mut self) -> Result<Response> {
        let dir = self.config.join("presets");
        let (known, files) = (rows(&self.catalog.conn)?, files(&dir)?);
        let same = known.len() == files.len() && known.values().all(|(f, j)| files.get(f).is_some_and(|x| x.as_ref() == Some(j)));
        if !same {
            let rec = self.catalog.record(self.origin, "sync", "", None)?;
            rec.pause(true)?;
            sync(&rec, &dir)?;
            rec.commit()?;
        }
        let mut own = rows(&self.catalog.conn)?
            .into_iter()
            .map(|(id, (_, j))| Ok(StoredPreset { id: Some(id), preset: serde_json::from_str(&j)? }))
            .collect::<Result<Vec<_>>>()?;
        own.sort_by_key(|p| fold(&p.preset.name));
        let mut presets: Vec<_> = Preset::builtin().into_iter().map(|preset| StoredPreset { id: None, preset }).collect();
        presets.append(&mut own);
        Ok(Response::Presets { presets })
    }

    /// Changes the index with `f`, then the files.
    fn change_presets(&mut self, command: &str, label: &str, f: impl FnOnce(&Recorder, &Rows) -> Result<Id>) -> Result<Response> {
        let dir = self.config.join("presets");
        let mut rec = self.catalog.record(self.origin, command, label, None)?;
        rec.pause(true)?;
        sync(&rec, &dir)?;
        rec.pause(false)?;
        let before = rows(&rec)?;
        let id = f(&rec, &before)?;
        write(&mut rec, &dir, &before)?;
        Ok(Response::Created { entry: rec.commit()?, id })
    }

    pub(crate) fn save_preset(&mut self, id: Option<Id>, mut preset: Preset) -> Result<Response> {
        preset.name = preset.name.trim().to_owned();
        if preset.name.is_empty() || preset.name.chars().count() > 100 || preset.name.chars().any(char::is_control) {
            return invalid("Le nom du preset est vide, trop long ou contient des caractères interdits.");
        }
        crate::assist::check(&preset.edit, &Edit::default())?;
        // They belong to a photo, not to a preset.
        preset.edit.geometry = Default::default();
        preset.edit.lens = Default::default();
        preset.edit.camera_profile = None;
        if !preset.include_wb {
            preset.edit.wb = Default::default();
        }
        if !preset.include_masks {
            preset.edit.masks.clear();
        }
        let verb = if id.is_some() { "modifié" } else { "créé" };
        let label = format!("Preset « {} » {verb}", preset.name);
        let dir = self.config.join("presets");
        self.change_presets("save_preset", &label, |rec, known| {
            let taken = |n: &str| fold(n) == fold(&preset.name);
            let own = known.iter().filter(|(i, _)| Some(**i) != id).filter_map(|(_, r)| serde_json::from_str::<Preset>(&r.1).ok());
            if Preset::builtin().iter().any(|p| taken(&p.name)) || own.into_iter().any(|p| taken(&p.name)) {
                return invalid(format!("Le preset « {} » existe déjà.", preset.name));
            }
            let json = serde_json::to_string_pretty(&preset)?;
            if let Some(id) = id {
                if rec.execute("UPDATE presets SET json = ? WHERE id = ?", params![json, id])? == 0 {
                    bail!(Error::new(Code::NotFound, "Preset introuvable, ou fourni avec le logiciel."));
                }
                return Ok(id);
            }
            let stem: String = preset.name.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' }).collect();
            let file = std::iter::once(format!("{stem}.json"))
                .chain((2..).map(|i| format!("{stem}-{i}.json")))
                .find(|f| !dir.join(f).exists())
                .unwrap();
            rec.execute("INSERT INTO presets(file, json) VALUES (?, ?)", params![file, json])?;
            Ok(rec.last_insert_rowid())
        })
    }

    pub(crate) fn delete_preset(&mut self, id: Id) -> Result<Response> {
        let label = match rows(&self.catalog.conn)?.get(&id).and_then(|r| serde_json::from_str::<Preset>(&r.1).ok()) {
            Some(p) => format!("Suppression du preset « {} »", p.name),
            None => bail!(Error::new(Code::NotFound, "Preset introuvable, ou fourni avec le logiciel.")),
        };
        self.change_presets("delete_preset", &label, |rec, _| {
            rec.execute("DELETE FROM presets WHERE id = ?", [id])?;
            Ok(id)
        })
    }
}
