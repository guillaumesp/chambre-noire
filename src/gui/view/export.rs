//! Export window and its final report.
use super::dialogs::groups;
use super::theme;
use super::widgets::{footer, primary};
use crate::core::Photo;
use crate::gui::app::App;
use crate::gui::model::prefs::{ExportPrefs, FileFormat};
use crate::gui::work::files::Purpose;
use crate::gui::work::task::ExportReport;
use eframe::egui::{self, DragValue, Grid, RichText, ScrollArea, Slider, TextEdit, Ui};

/// Returns true to close.
pub fn window(app: &mut App, ui: &mut Ui, frame: &eframe::Frame, photos: &[Photo], all: &[Photo], whole: &mut bool, c: &mut ExportPrefs) -> bool {
    let mut close = false;
    if all.len() > 1 {
        ui.horizontal(|ui| {
            ui.selectable_value(whole, false, "Cette photo");
            ui.selectable_value(whole, true, format!("Les {} photos de la bande", all.len()));
        });
    } else if let [one] = photos {
        ui.label(&one.name);
    } else {
        ui.label(format!("{} photos", photos.len()));
    }
    ui.add_space(8.0);
    Grid::new("export").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
        ui.label("Format");
        ui.horizontal(|ui| {
            for (f, name) in FileFormat::ALL {
                ui.selectable_value(&mut c.format, f, name);
            }
        });
        ui.end_row();
        if c.format == FileFormat::Jpeg {
            let l = ui.label("Qualité");
            ui.add(Slider::new(&mut c.quality, 50..=100)).labelled_by(l.id);
            ui.end_row();
        }
        if c.format == FileFormat::Dng {
            ui.label("Original");
            ui.checkbox(&mut c.embed_original, "Inclure le fichier d’origine").on_hover_text("Fichier environ deux fois plus lourd, mais l’original peut en être extrait");
            ui.end_row();
        } else {
            ui.label("Taille");
            ui.horizontal(|ui| {
                ui.checkbox(&mut c.resize, "Réduire le grand côté à");
                let r = ui.add_enabled(c.resize, DragValue::new(&mut c.long_side).range(200..=20000).suffix(" px").speed(10));
                r.accessible_name("Grand côté");
            });
            ui.end_row();
        }
        ui.label("Suffixe");
        let r = ui.add(TextEdit::singleline(&mut c.suffix).hint_text("par exemple _web").desired_width(180.0));
        r.accessible_name("Suffixe");
        ui.end_row();
        ui.label("Dossier");
        ui.horizontal(|ui| {
            if ui.button("Choisir…").clicked() {
                app.pick(Purpose::ExportFolder, Some(frame));
            }
            let text = c.dir.as_ref().map_or("Aucun dossier choisi".into(), |d| d.display().to_string());
            ui.add(egui::Label::new(text).truncate());
        });
        ui.end_row();
    });
    ui.add_space(4.0);
    let note = match c.format {
        FileFormat::Dng => "Les données RAW restent intactes ; vos réglages sont écrits dedans et relisibles par Lightroom.",
        _ => "Un fichier existant n’est jamais remplacé : un numéro est ajouté au nom.",
    };
    ui.label(RichText::new(note).color(theme::FAINT));
    let problem = c.problem();
    if let Some(p) = problem.filter(|_| c.dir.is_some()) {
        ui.label(RichText::new(p).color(theme::ERROR));
    }
    footer(ui, |ui| {
        let busy = app.exporting();
        let r = ui.add_enabled(problem.is_none() && !busy, primary("Exporter"));
        let why = if busy { "Un export est déjà en cours." } else { problem.unwrap_or_default() };
        if r.on_disabled_hover_text(why).clicked() {
            let photos = if *whole { all } else { photos };
            app.export(photos.to_vec(), c.clone());
            close = true;
        }
        if ui.button("Annuler").clicked() {
            close = true;
        }
    });
    close
}

pub fn title(r: &ExportReport) -> &'static str {
    match (r.remaining > 0, r.failed.is_empty(), r.written.is_empty()) {
        (true, ..) => "Export annulé",
        (_, true, _) => "Export terminé",
        (_, _, true) => "Export impossible",
        _ => "Export terminé, avec des erreurs",
    }
}

pub fn report(ui: &mut Ui, r: &ExportReport) {
    let named = |v: &[(std::path::PathBuf, String)]| -> Vec<String> {
        v.iter().map(|(p, m)| format!("{} : {m}", p.file_name().unwrap_or(p.as_os_str()).to_string_lossy())).collect()
    };
    let plural = |n: usize| if n > 1 { "s" } else { "" };
    let n = r.written.len();
    let mut s = vec![];
    if n > 0 {
        let took = super::widgets::number(r.took.as_secs_f64(), 1, false);
        s.push((format!("{n} photo{0} exportée{0} en {took} s", plural(n)), r.written.iter().map(|p| p.display().to_string()).collect()));
    }
    if !r.failed.is_empty() {
        s.push((format!("{0} photo{1} en erreur", r.failed.len(), plural(r.failed.len())), named(&r.failed)));
    }
    if r.remaining > 0 {
        s.push((format!("{0} photo{1} non traitée{1}", r.remaining, plural(r.remaining)), vec![]));
    }
    if !r.warnings.is_empty() {
        s.push(("À savoir".into(), named(&r.warnings)));
    }
    ScrollArea::vertical().max_height(ui.ctx().content_rect().height() * 0.5).show(ui, |ui| groups(ui, &s));
    if !r.engine.is_empty() {
        ui.label(RichText::new(format!("Calcul : {}", r.engine)).small().color(theme::FAINT));
    }
}
