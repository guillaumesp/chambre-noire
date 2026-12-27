//! Command-line batch processing.
use anyhow::{Context, Result, bail};
use chambre_noire::{
    catalog::{default_dir, library_only},
    core::{Core, Origin},
    export::{Format, Options, edit_for, export},
    params::Preset,
    raw,
    renderer::{Choice, Mode, Renderer, adapters},
    settings::{Assistant, config_dir},
    xmp,
};
use std::path::PathBuf;

const HELP: &str = "\
Usage : chambre-noire-cli [options] fichiers ou dossiers...
  -f, --format jpg|tif|png|dng   format de sortie (jpg)
  -o, --out DOSSIER              dossier de sortie (./export)
  -p, --preset NOM|FICHIER     preset à appliquer (.json, ou .xmp de Lightroom)
  -q, --quality N                qualité JPEG (92)
  -l, --long-side N              grand côté maximal, en pixels
      --embed                    joint le RAW d'origine au DNG
      --presets                  liste les presets
      --engine auto|gpu|cpu      moteur de calcul (auto : carte graphique s'il y en a une)
      --gpu NOM                  carte graphique à utiliser (nom entier ou partiel)
      --gpus                     liste les cartes graphiques
Les retouches enregistrées à côté des RAW (.cn.json) sont prises en compte. Si la bibliothèque
est seule à les contenir (choix des préférences), elles y sont lues.

chambre-noire-cli assistant [options]   ce que Claude peut faire (sans option : l'affiche)
      --enabled oui|non              l'autoriser à utiliser la bibliothèque (non au départ)
      --previews oui|non             lui montrer les photos, ou seulement réglages et mesures
      --export-dir DOSSIER|aucun     seul dossier où il peut exporter
      --threshold N                  confiance sous laquelle il demande votre avis, de 0 à 1 (0.5)";

/// Folder of the library of the application.
fn catalog_dir() -> Result<PathBuf> {
    match std::env::var_os("CHAMBRE_NOIRE_DIR") {
        Some(root) => Ok(PathBuf::from(root).join("catalogue")),
        None => default_dir(),
    }
}

/// Permissions of the assistant, for the library of the application.
fn assistant(mut a: impl Iterator<Item = String>) -> Result<()> {
    let config = config_dir(&catalog_dir()?);
    let mut s = Assistant::load(&config)?;
    let mut change = false;
    while let Some(o) = a.next() {
        let v = a.next().with_context(|| format!("valeur manquante après {o}"))?;
        change = true;
        match (o.as_str(), v.as_str()) {
            ("--enabled", "oui") => s.enabled = true,
            ("--enabled", "non") => s.enabled = false,
            ("--previews", "oui") => s.previews = true,
            ("--previews", "non") => s.previews = false,
            ("--export-dir", "aucun") => s.export_folder = None,
            ("--export-dir", d) => {
                let d = std::path::absolute(d)?;
                if !d.is_dir() {
                    bail!("dossier introuvable : {}", d.display());
                }
                s.export_folder = Some(d);
            }
            ("--threshold", n) => {
                s.threshold = n.parse().ok().filter(|n| (0.0..=1.0).contains(n)).context("le seuil va de 0 à 1")?
            }
            _ => bail!("option inconnue : {o} {v}\n{HELP}"),
        }
    }
    if change {
        s.save(&config)?;
    }
    println!("Claude autorisé : {}", if s.enabled { "oui" } else { "non (tout lui est refusé)" });
    println!("Aperçus transmis : {}", if s.previews { "oui" } else { "non (réglages et mesures seulement)" });
    println!("Dossier d'export : {}", s.export_folder.map_or("aucun".into(), |d| d.display().to_string()));
    println!("Seuil de confiance : {}", s.threshold);
    Ok(())
}

fn main() -> Result<()> {
    let mut o = Options {
        format: Format::Jpeg,
        quality: 92,
        long_side: None,
        dir: "export".into(),
        suffix: String::new(),
        embed_original: false,
    };
    let presets = || Preset::builtin().into_iter().chain(Preset::load_user());
    let (mut preset, mut files, mut engine) = (None, Vec::<PathBuf>::new(), Choice::default());
    let mut a = std::env::args().skip(1).peekable();
    if a.next_if(|s| s == "assistant").is_some() {
        return assistant(a);
    }
    while let Some(s) = a.next() {
        let mut val = || a.next().with_context(|| format!("valeur manquante après {s}"));
        match s.as_str() {
            "-h" | "--help" => return Ok(println!("{HELP}")),
            "--presets" => return Ok(presets().for_each(|p| println!("{}", p.name))),
            "--gpus" => return Ok(adapters().iter().for_each(|a| println!("{a}"))),
            "--gpu" => engine.adapter = Some(val()?),
            "--engine" => {
                engine.mode = match val()?.as_str() {
                    "auto" => Mode::Auto,
                    "gpu" => Mode::Gpu,
                    "cpu" => Mode::Cpu,
                    m => bail!("moteur inconnu : {m}"),
                }
            }
            "--embed" => o.embed_original = true,
            "-o" | "--out" => o.dir = val()?.into(),
            "-q" | "--quality" => o.quality = val()?.parse()?,
            "-l" | "--long-side" => o.long_side = Some(val()?.parse()?),
            "-f" | "--format" => {
                o.format = match val()?.as_str() {
                    "jpg" | "jpeg" => Format::Jpeg,
                    "tif" | "tiff" => Format::Tiff16,
                    "png" => Format::Png16,
                    "dng" => Format::Dng,
                    f => bail!("format inconnu : {f}"),
                }
            }
            "-p" | "--preset" => {
                let v = val()?;
                preset = Some(match presets().find(|p| p.name == v) {
                    Some(p) => p,
                    None if v.to_lowercase().ends_with(".xmp") => {
                        let (p, warnings) = xmp::import_preset(v.as_ref())?;
                        warnings.iter().for_each(|w| eprintln!("{} : {w}", p.name));
                        p
                    }
                    None => Preset::load(v.as_ref()).with_context(|| format!("preset « {v} » introuvable"))?,
                });
            }
            _ if s.starts_with('-') => bail!("option inconnue : {s}\n{HELP}"),
            _ => {
                let p = PathBuf::from(&s);
                if p.is_dir() {
                    let mut v: Vec<_> =
                        std::fs::read_dir(p)?.flatten().map(|e| e.path()).filter(|p| raw::is_raw(p)).collect();
                    v.sort();
                    files.extend(v);
                } else {
                    files.push(p);
                }
            }
        }
    }
    if files.is_empty() {
        bail!("aucun fichier\n{HELP}");
    }
    let mut renderer = Renderer::new(&engine);
    renderer.take_warnings().iter().for_each(|w| eprintln!("{w}"));
    match renderer.adapter() {
        Some(a) => eprintln!("Calcul : {a}"),
        None => eprintln!("Calcul : processeur"),
    }
    // Sidecars are then out of date for the photos of the library.
    let dir = catalog_dir()?;
    let mut library = if library_only(&dir) { Some(Core::open(&dir, Origin::Cli)?) } else { None };
    let mut failed = 0;
    for f in &files {
        let t = std::time::Instant::now();
        let known = match &mut library {
            Some(l) => l.edit_of_file(f).map_err(Into::into),
            None => Ok(None),
        };
        let edit = known.and_then(|known| match known {
            Some(e) => Ok((preset.as_ref().map_or(e.clone(), |p| p.apply(&e)), vec![])),
            None => edit_for(f, preset.as_ref()),
        });
        let done = edit.and_then(|(e, mut warnings)| {
            let (p, w) = export(f, None, &e, &o, &mut renderer)?;
            warnings.extend(w);
            Ok((p, warnings))
        });
        match done {
            Ok((p, warnings)) => {
                println!("{} -> {} ({:.1} s)", f.display(), p.display(), t.elapsed().as_secs_f32());
                warnings.iter().for_each(|w| eprintln!("{} : {w}", f.display()));
            }
            Err(e) => {
                failed += 1;
                eprintln!("{} : {e:#}", f.display());
            }
        }
    }
    if failed > 0 {
        bail!("{failed} fichier(s) en échec");
    }
    Ok(())
}
