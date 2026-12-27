//! Commands that decode and render photos: preview, statistics, export.
use crate::color::WORK_LUMA;
use crate::core::{Code, Core, Error, Failure, Id, OnProgress, Origin, Progress, Response, Target, invalid, resolve};
use crate::engine::View;
use crate::export::{self, Options, to_8_bits};
use crate::media::{self, Context, Stat};
use crate::params::Edit;
use crate::raw;
use crate::renderer::Renderer;
use anyhow::{Context as _, Result, bail};
use image::{ExtendedColorType, ImageEncoder};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Which settings to show a photo with.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Version {
    #[default]
    Saved,
    /// Unedited, but framed as saved, so that both compare.
    Original,
    /// Those waiting in the review queue.
    Proposed,
    /// Changes to the saved settings, see [`crate::assist::merge`]. Nothing is saved.
    With(serde_json::Value),
}

/// Measures of the rendered image, as displayed: 0 is black, 1 is white.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Statistics {
    pub photo: Id,
    /// Shares of the pixels, from black to white: luminance, red, green, blue.
    pub histogram: [Vec<f32>; 4],
    /// Luminance at 1, 5, 25, 50, 75, 95 and 99 %.
    pub percentiles: [f32; 7],
    pub mean: [f32; 3],
    /// Share of pixels with a channel at its maximum.
    pub clipped: f32,
    /// Share of pixels entirely black.
    pub crushed: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExportedFile {
    pub photo: Id,
    pub path: PathBuf,
    pub warnings: Vec<String>,
}

/// Last photo decoded: comparing several settings does not decode it again.
pub(crate) type Decoded = Option<(PathBuf, Option<Stat>, Arc<raw::Source>)>;

const BINS: usize = 64;

fn statistics(photo: Id, px: &[[u16; 3]]) -> Statistics {
    let n = px.len().max(1) as f32;
    let mut histogram: [Vec<f32>; 4] = std::array::from_fn(|_| vec![0.0; BINS]);
    let (mut lum, mut mean, mut clipped, mut crushed) = (Vec::with_capacity(px.len()), [0f64; 3], 0.0, 0.0);
    for p in px {
        let c = p.map(|v| v as f32 / 65535.0);
        let y = (0..3).map(|i| c[i] * WORK_LUMA[i]).sum::<f32>().clamp(0.0, 1.0);
        lum.push(y);
        for (h, v) in histogram.iter_mut().zip([y, c[0], c[1], c[2]]) {
            h[((v * BINS as f32) as usize).min(BINS - 1)] += 1.0 / n;
        }
        for i in 0..3 {
            mean[i] += c[i] as f64 / n as f64;
        }
        clipped += f32::from(p.iter().any(|&v| to_8_bits(v) == 255)) / n;
        crushed += f32::from(p.iter().all(|&v| to_8_bits(v) == 0)) / n;
    }
    lum.sort_unstable_by(f32::total_cmp);
    let at = |q: f32| lum.get(((n - 1.0) * q) as usize).copied().unwrap_or(0.0);
    Statistics {
        photo,
        histogram,
        percentiles: [0.01, 0.05, 0.25, 0.5, 0.75, 0.95, 0.99].map(at),
        mean: mean.map(|v| v as f32),
        clipped,
        crushed,
    }
}

/// A folder name accepted by every system.
fn plain_name(s: &str) -> bool {
    let stem = s.split('.').next().unwrap_or("").trim_end().to_uppercase();
    let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|n| n.chars().count() == 1);
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || numbered("COM") || numbered("LPT");
    plain_text(s) && !s.is_empty() && !s.ends_with(['.', ' ']) && !reserved
}

fn plain_text(s: &str) -> bool {
    !s.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) && !s.contains(char::is_control) && s.len() <= 150
}

/// `dir` below `root`, created if needed. Links leading elsewhere are refused.
fn confined(root: &Path, dir: &Path) -> Result<PathBuf> {
    let refused = || Error::new(Code::NotAllowed, "L'assistant ne peut exporter que dans le dossier autorisé.");
    let root = root.canonicalize().map_err(|_| Error::new(Code::NotFound, "Le dossier d'export autorisé est introuvable."))?;
    let mut names = vec![];
    for c in dir.components() {
        match c {
            Component::CurDir => {}
            Component::Normal(n) if n.to_str().is_some_and(plain_name) => names.push(n),
            _ => bail!(refused()),
        }
    }
    let mut at = root.clone();
    for n in names {
        at.push(n);
        match std::fs::create_dir(&at) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e).context("création du dossier d'export"),
            _ => at = at.canonicalize()?,
        }
        if !at.starts_with(&root) {
            bail!(refused());
        }
    }
    Ok(at)
}

impl Core {
    /// Lets go of the last decoded photo, a few hundred megabytes.
    pub fn release_memory(&mut self) {
        self.decoded = None;
    }

    pub(crate) fn decode(&mut self, path: &Path) -> Result<Arc<raw::Source>> {
        let stat = media::stat(path);
        if let Some((p, s, src)) = &self.decoded
            && (p.as_path(), *s) == (path, stat)
        {
            return Ok(src.clone());
        }
        self.decoded = None; // before loading: two photos would double the memory
        let src = Arc::new(raw::load(path)?);
        self.decoded = Some((path.to_owned(), stat, src.clone()));
        Ok(src)
    }

    /// Measures of the unedited photo, taken now if they were not yet.
    pub(crate) fn context(&mut self, photo: Id, path: &Path) -> Result<Context> {
        use rusqlite::OptionalExtension;
        let known = self.catalog.conn.query_row(
            "SELECT json FROM contexts WHERE id = ? AND version = ?",
            [photo, Context::VERSION as i64],
            |r| r.get::<_, String>(0),
        );
        if let Some(j) = known.optional()? {
            return Ok(serde_json::from_str(&j)?);
        }
        let src = self.decode(path)?;
        self.record_context(photo, &src)?;
        Context::measure(&src)
    }

    fn render_photo(&mut self, photo: Id, version: &Version, side: usize, r: &mut Renderer) -> Result<(View, Vec<[u16; 3]>)> {
        let l = self.look_up(photo)?;
        if let Some(e) = &l.error {
            bail!("{} : {e}", l.name);
        }
        let saved = l.edit();
        let edit = match version {
            Version::Saved => saved,
            Version::Original => Edit { geometry: saved.geometry, ..Default::default() },
            Version::Proposed => self.review(photo)?.proposed,
            Version::With(changes) => crate::assist::merge(&saved, changes)?,
        };
        let src = self.decode(&l.path)?;
        let v = View::full(&src, &edit, side);
        Ok((v, r.render(&src, &edit, v, None)))
    }

    pub(crate) fn preview(&mut self, photo: Id, version: &Version, side: Option<u32>, r: &mut Renderer) -> Result<Response> {
        if self.origin == Origin::Mcp && !self.assistant()?.previews {
            bail!(Error::new(
                Code::NotAllowed,
                "Les aperçus ne sont pas transmis à l'assistant : ce choix se change dans les réglages de Chambre noire."
            ));
        }
        let (v, px) = self.render_photo(photo, version, side.unwrap_or(1024).clamp(64, 2048) as usize, r)?;
        let px: Vec<u8> = px.as_flattened().iter().map(|&v| to_8_bits(v)).collect();
        let (width, height) = (v.out_w as u32, v.out_h as u32);
        let mut jpeg = vec![];
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85).write_image(&px, width, height, ExtendedColorType::Rgb8)?;
        Ok(Response::Preview { photo, width, height, jpeg })
    }

    pub(crate) fn statistics(&mut self, photo: Id, version: &Version, r: &mut Renderer) -> Result<Response> {
        let (_, px) = self.render_photo(photo, version, 1024, r)?;
        Ok(Response::Statistics(statistics(photo, &px)))
    }

    /// The assistant only exports to the folder it was given; `options.dir` is then
    /// relative to it.
    pub(crate) fn export(&mut self, photos: &Target, mut options: Options, r: &mut Renderer, progress: OnProgress) -> Result<Response> {
        if !plain_text(&options.suffix) {
            return invalid("Le suffixe contient un caractère interdit dans un nom de fichier.");
        }
        let ids = resolve(&self.catalog.conn, photos)?;
        if self.origin == Origin::Mcp {
            let Some(root) = self.assistant()?.export_folder else {
                bail!(Error::new(
                    Code::NotAllowed,
                    "Aucun dossier d'export n'est autorisé pour l'assistant : il se choisit dans les réglages de Chambre noire."
                ));
            };
            options.dir = confined(&root, &options.dir)?;
        }
        let (mut files, mut failed, mut remaining) = (vec![], vec![], vec![]);
        for (done, &photo) in ids.iter().enumerate() {
            let l = self.look_up(photo)?;
            if !progress(&Progress { done, total: ids.len(), current: l.path.clone() }) {
                remaining = ids[done..].to_vec();
                break;
            }
            let written = match &l.error {
                Some(e) => Err(anyhow::anyhow!("{e}")),
                None => export::export(&l.path, None, &l.edit(), &options, r),
            };
            match written {
                Ok((path, warnings)) => files.push(ExportedFile { photo, path, warnings }),
                Err(e) => {
                    let full = crate::import::disk_full(&e);
                    failed.push(Failure { photo, message: format!("{} : {e:#}", l.name) });
                    if full {
                        remaining = ids[done + 1..].to_vec();
                        break;
                    }
                }
            }
        }
        Ok(Response::Exported { files, failed, remaining })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_stay_in_their_folder() {
        let t = tempfile::tempdir().unwrap();
        let (root, out) = (t.path().join("allowed"), t.path().join("elsewhere"));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&out).unwrap();
        assert!(confined(&root, Path::new("a/b")).unwrap().ends_with("a/b"));
        assert_eq!(confined(&root, Path::new("")).unwrap(), root.canonicalize().unwrap());
        for bad in ["..", "a/../..", "/etc", "a/NUL", "com1.x", "x:y", "a.", " /../x"] {
            let e = confined(&root, Path::new(bad)).unwrap_err();
            assert_eq!(e.downcast_ref::<Error>().unwrap().code, Code::NotAllowed, "{bad}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&out, root.join("link")).unwrap();
            assert!(confined(&root, Path::new("link")).is_err());
            assert!(confined(&root, Path::new("link/new")).is_err());
            assert!(!out.join("new").exists());
        }
        #[cfg(windows)]
        for bad in [r"C:\Windows", r"C:x", r"\\server\share", r"a\..\.."] {
            assert!(confined(&root, Path::new(bad)).is_err(), "{bad}");
        }
        assert!(confined(&t.path().join("absent"), Path::new("")).is_err());
    }
}
