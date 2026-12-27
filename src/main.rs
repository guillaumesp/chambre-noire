//! Desktop application.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use chambre_noire::gui::app::{App, Launch, graphics};
use chambre_noire::gui::model::prefs::{DIR_VARIABLE, Dirs};
use chambre_noire::gui::model::update::Updating;
use chambre_noire::update::install::{self, Actor, Folder, Message, Pending, Start};
use chambre_noire::update::{Failure, Kind, Setup};
use eframe::egui::{ViewportBuilder, vec2};
use std::path::PathBuf;
use std::time::Duration;

const HELP: &str = "Chambre noire, éditeur de photos RAW et DNG

Utilisation : chambre-noire [--data-dir DOSSIER] [PHOTO|DOSSIER]...

  --data-dir DOSSIER  range le catalogue et les préférences dans ce dossier
  --help              affiche cette aide";

/// Also returns the arguments that open the same library again; `None` if they cannot be
/// written down.
fn launch() -> anyhow::Result<Option<(Launch, Option<Vec<String>>)>> {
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
    let root = root.map(std::path::absolute).transpose()?;
    let dirs = match &root {
        Some(r) => Dirs::below(r),
        None => Dirs::user()?,
    };
    let again = match root {
        Some(r) => r.to_str().map(|r| vec!["--data-dir".to_owned(), r.to_owned()]),
        None => Some(vec![]),
    };
    Ok(Some((Launch { dirs, paths, picker: None, update: None }, again)))
}

fn dialog(level: rfd::MessageLevel, text: &str) -> rfd::MessageDialog {
    eprintln!("{text}");
    rfd::MessageDialog::new().set_level(level).set_title("Chambre noire").set_description(text)
}

/// The previous application goes on with an update, without a window.
fn act(folder: Folder) -> std::process::ExitCode {
    let mut actor = Actor {
        folder,
        closing: Duration::from_secs(90),
        patience: Duration::from_secs(180),
        ask: &mut |text| dialog(rfd::MessageLevel::Warning, text).set_buttons(rfd::MessageButtons::YesNo).show() == rfd::MessageDialogResult::Yes,
        launch: &mut |program, args| Ok(Box::new(install::start(program, args)?)),
        on: &mut |_| Ok(()),
    };
    match actor.act() {
        Ok(()) => Default::default(),
        Err(e) => {
            dialog(rfd::MessageLevel::Error, &format!("La mise à jour de Chambre noire n’est pas terminée. Relancez Chambre noire pour la reprendre.\n\nDétail technique : {e:#}")).show();
            1.into()
        }
    }
}

fn main() -> std::process::ExitCode {
    let (mut launch, again) = match launch() {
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
    let program = std::env::current_exe().unwrap_or_default();
    let window = install::window_lock(&program);
    let (trial, message) = match install::at_start(&program) {
        Start::Run { trial, message } => (trial, message),
        Start::Act(folder) => {
            drop(window);
            return act(folder);
        }
        Start::Leave => return Default::default(),
    };
    let pending = Pending::default();
    let setup = match again {
        Some(_) => Setup::here(&program),
        None => Err(Failure::new(Kind::ByHand, "Le nom du dossier de données ne permet pas les mises à jour automatiques.")),
    };
    let again = again.unwrap_or_default();
    launch.update = Some(Updating { setup, trial, message, window, pending: pending.clone() });
    let viewport = ViewportBuilder::default()
        .with_title("Chambre noire")
        .with_app_id("chambre-noire")
        .with_inner_size(vec2(1440.0, 900.0))
        .with_min_inner_size(vec2(940.0, 600.0));
    // An empty one keeps that of the bundle, instead of the logo of egui in the Dock.
    #[cfg(target_os = "macos")]
    let viewport = viewport.with_icon(eframe::egui::IconData::default());
    let options = eframe::NativeOptions {
        viewport,
        wgpu_options: graphics(),
        ..Default::default()
    };
    let run = eframe::run_native(
        "chambre-noire",
        options,
        Box::new(|cc| {
            #[cfg(target_os = "macos")]
            chambre_noire::gui::work::quit::like_the_window_button(&cc.egui_ctx);
            Ok(Box::new(App::new(&cc.egui_ctx, cc.wgpu_render_state.clone(), launch)))
        }),
    );
    // The window is closed and everything is saved: now the programs can be replaced.
    let order = pending.lock().unwrap().take();
    if let Some(o) = order
        && let Err(e) = install::hand_over(&o, again.clone())
    {
        o.folder.message(&Message { text: format!("{} {e}", if o.back { "Le retour à la version précédente n’a pas été fait." } else { "La mise à jour n’a pas été faite." }), error: true, refused: None });
        if let Err(e) = install::start(&program, &again) {
            eprintln!("{e:#}");
        }
    }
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
