//! Desktop application.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use chambre_noire::gui::app::{App, Launch, graphics};
use chambre_noire::gui::model::prefs::{DIR_VARIABLE, Dirs};
use eframe::egui::{ViewportBuilder, vec2};
use std::path::PathBuf;

const HELP: &str = "Chambre noire, éditeur de photos RAW et DNG

Utilisation : chambre-noire [--data-dir DOSSIER] [PHOTO|DOSSIER]...

  --data-dir DOSSIER  range le catalogue et les préférences dans ce dossier
  --help              affiche cette aide";

fn launch() -> anyhow::Result<Option<Launch>> {
    let mut root = std::env::var_os(DIR_VARIABLE).map(PathBuf::from);
    let mut paths = vec![];
    let mut args = std::env::args_os().skip(1);
    while let Some(a) = args.next() {
        match a.to_str() {
            Some("--help" | "-h") => return Ok(None),
            Some("--data-dir") => root = Some(args.next().ok_or_else(|| anyhow::anyhow!("--data-dir attend un dossier"))?.into()),
            Some(o) if o.starts_with("--") => anyhow::bail!("option inconnue : {o}"),
            _ => paths.push(std::path::absolute(a)?),
        }
    }
    let dirs = match root {
        Some(r) => Dirs::below(&std::path::absolute(r)?),
        None => Dirs::user()?,
    };
    Ok(Some(Launch { dirs, paths, picker: None }))
}

fn main() -> std::process::ExitCode {
    let launch = match launch() {
        Ok(Some(l)) => l,
        Ok(None) => {
            println!("{HELP}");
            return Default::default();
        }
        Err(e) => {
            eprintln!("{e:#}\n\n{HELP}");
            return 2.into();
        }
    };
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("Chambre noire")
            .with_app_id("chambre-noire")
            .with_inner_size(vec2(1440.0, 900.0))
            .with_min_inner_size(vec2(940.0, 600.0)),
        wgpu_options: graphics(),
        ..Default::default()
    };
    let run = eframe::run_native(
        "chambre-noire",
        options,
        Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx, cc.wgpu_render_state.clone(), launch)))),
    );
    match run {
        Ok(()) => Default::default(),
        Err(e) => {
            let message = format!("La fenêtre n’a pas pu s’ouvrir.\n\nDétail technique : {e}");
            eprintln!("{message}");
            #[cfg(windows)]
            rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("Chambre noire").set_description(message).show();
            1.into()
        }
    }
}
