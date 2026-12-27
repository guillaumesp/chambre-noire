//! `.cn.json` file kept beside each photo: settings, rating, label and keywords.
//!
//! The first releases wrote a bare [`Edit`]; such files still load, as a manual edit.
//! The current format holds a list of versions. This release only shows and changes the
//! active one; the other versions and any unknown field are written back untouched.
use crate::params::{Edit, sidecar_path, write_atomic};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::Path;

const FORMAT: u32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema), schemars(crate = "rmcp::schemars"))]
#[serde(rename_all = "snake_case")]
pub enum Flag {
    #[default]
    None,
    Picked,
    Rejected,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema), schemars(crate = "rmcp::schemars"))]
#[serde(rename_all = "snake_case")]
pub enum Label {
    #[default]
    None,
    Red,
    Yellow,
    Green,
    Blue,
    Purple,
}

/// What the user decided about a photo, besides its settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Marks {
    pub rating: u8,
    pub flag: Flag,
    pub label: Label,
    pub keywords: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Version {
    id: String,
    #[serde(default)]
    automatic: bool,
    /// Kept as JSON so that settings added by a later release survive.
    #[serde(default)]
    edit: Option<Value>,
    #[serde(flatten)]
    other: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sidecar {
    #[serde(rename = "chambre_noire")]
    format: u32,
    #[serde(flatten)]
    pub marks: Marks,
    /// Version in use; the first one if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active: Option<String>,
    #[serde(default)]
    versions: Vec<Version>,
    #[serde(flatten)]
    other: Map<String, Value>,
}

impl Default for Sidecar {
    fn default() -> Self {
        Sidecar { format: FORMAT, marks: Marks::default(), active: None, versions: vec![], other: Map::new() }
    }
}

impl Sidecar {
    /// `Ok(None)` if the file does not exist, or is blank after a power cut. A damaged file is an error, so that nothing
    /// ever overwrites it.
    pub fn load(raw: &Path) -> Result<Option<Sidecar>> {
        let p = sidecar_path(raw);
        match std::fs::read(&p) {
            Ok(b) if b.iter().all(|&b| b == 0) => Ok(None),
            Ok(b) => Self::parse(&b).with_context(|| format!("{} illisible", p.display())).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("lecture de {}", p.display())),
        }
    }

    fn parse(bytes: &[u8]) -> Result<Sidecar> {
        let v: Value = serde_json::from_slice(bytes)?;
        let s = match v.get("chambre_noire").map(Value::as_u64) {
            None => {
                let mut s = Sidecar::default();
                serde_json::from_value::<Edit>(v.clone())?;
                s.versions.push(Version { id: "1".into(), automatic: false, edit: Some(v), other: Map::new() });
                s
            }
            Some(Some(n)) if n <= FORMAT as u64 => serde_json::from_value(v)?,
            _ => bail!("fichier écrit par une version plus récente de Chambre noire"),
        };
        s.edit()?;
        Ok(s)
    }

    fn active(&self) -> Option<usize> {
        match &self.active {
            Some(a) => self.versions.iter().position(|v| v.id == *a),
            None => (!self.versions.is_empty()).then_some(0),
        }
    }

    /// Settings of the active version, and whether they were chosen automatically.
    pub fn edit(&self) -> Result<Option<(Edit, bool)>> {
        let Some(v) = self.active().map(|i| &self.versions[i]) else { return Ok(None) };
        v.edit.as_ref().map(|e| Ok((serde_json::from_value(e.clone())?, v.automatic))).transpose()
    }

    /// Replaces the settings of the active version; `None` goes back to an unedited photo.
    pub fn set_edit(&mut self, edit: Option<(&Edit, bool)>) -> Result<()> {
        // Through text: keeps 0.3 as 0.3 rather than its widened f32 value.
        let value = edit.map(|(e, _)| serde_json::from_str(&serde_json::to_string(e)?)).transpose()?;
        let automatic = edit.is_some_and(|e| e.1);
        match self.active() {
            Some(i) => {
                self.versions[i].edit = value;
                self.versions[i].automatic = automatic;
            }
            None if value.is_some() => {
                let id = self.active.clone().unwrap_or_else(|| "1".into());
                self.versions.push(Version { id, automatic, edit: value, other: Map::new() });
            }
            None => {}
        }
        Ok(())
    }

    /// Atomic, and on disk when it returns.
    pub fn save(&self, raw: &Path) -> Result<()> {
        self.write(raw, true)
    }

    pub(crate) fn write(&self, raw: &Path, flush: bool) -> Result<()> {
        let json = serde_json::to_vec_pretty(self)?;
        if flush {
            return write_bytes(&sidecar_path(raw), &json);
        }
        write_atomic(&sidecar_path(raw), |t| Ok(std::fs::write(t, &json)?))
    }
}

pub(crate) fn write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    write_atomic(path, |t| {
        let mut f = std::fs::File::create(t)?;
        std::io::Write::write_all(&mut f, bytes)?;
        Ok(crate::catalog::sync(&f)?)
    })
}
