//! Import window and its final report.
use super::dialogs::{Dialog, count};
use super::icons::{self, Icon};
use super::theme;
use super::widgets::{footer, primary};
use crate::catalog::fold;
use crate::collections::path;
use crate::core::{Id, Node, NodeKind, Storage};
use crate::gui::app::App;
use crate::gui::model::prefs::ImportMode;
use crate::gui::work::files::{Purpose, plain};
use crate::import::{Gathering, ImportReport, ImportRequest, Problem, Stopped};
use eframe::egui::{self, Align, Button, Layout, PopupCloseBehavior, RichText, ScrollArea, TextEdit, Ui, vec2};
use std::path::{Path, PathBuf};

const LINE: f32 = 26.0;

/// What the window shows.
pub struct Form {
    pub sources: Vec<Source>,
    pub copy: bool,
    pub to: Option<PathBuf>,
    pub skip: bool,
    pub collection: Option<Gathering>,
    search: String,
    /// The name of a new collection is about to be typed.
    naming: bool,
}

pub struct Source {
    pub path: PathBuf,
    folder: bool,
}

impl Form {
    pub fn new(copy: bool, to: Option<PathBuf>, skip: bool) -> Form {
        Form { sources: vec![], copy, to, skip, collection: None, search: String::new(), naming: false }
    }

    pub fn add(&mut self, paths: Vec<PathBuf>) {
        for p in paths {
            if !self.sources.iter().any(|s| s.path == p) {
                self.sources.push(Source { folder: p.is_dir(), path: p });
            }
        }
    }

    /// Why the import cannot start.
    fn problem(&self, nodes: &[Node]) -> Option<&'static str> {
        if self.sources.is_empty() {
            return Some("Choisissez un dossier ou des photos.");
        }
        if self.copy && self.to.is_none() {
            return Some("Choisissez le dossier où copier les photos.");
        }
        match &self.collection {
            Some(Gathering::New(n)) if n.trim().is_empty() => Some("Donnez un nom à la nouvelle collection."),
            Some(Gathering::New(n)) if nodes.iter().any(|x| x.parent.is_none() && fold(&x.name) == fold(n.trim())) => {
                Some("Ce nom est déjà pris dans la liste des collections.")
            }
            Some(Gathering::Existing(id)) if !nodes.iter().any(|x| x.id == *id) => Some("Cette collection n’existe plus."),
            _ => None,
        }
    }
}

fn shown(p: &Path) -> String {
    plain(p).display().to_string()
}

/// Returns true to close.
pub fn window(app: &mut App, ui: &mut Ui, frame: &eframe::Frame, form: &mut Form) -> bool {
    let mut close = false;
    ui.horizontal(|ui| {
        if ui.button("Choisir un dossier…").clicked() {
            app.pick(Purpose::ImportFolder, Some(frame));
        }
        if ui.button("Choisir des photos…").clicked() {
            app.pick(Purpose::ImportPhotos, Some(frame));
        }
        if form.sources.len() > 1 && ui.button("Tout enlever").clicked() {
            form.sources.clear();
        }
    });
    ui.add_space(4.0);
    sources(ui, form);
    ui.add_space(8.0);

    ui.radio_value(&mut form.copy, false, "Laisser sur place");
    ui.horizontal(|ui| {
        ui.radio_value(&mut form.copy, true, "Copier vers");
        if ui.button("Choisir…").on_hover_text("Choisir le dossier où copier les photos").clicked() {
            app.pick(Purpose::CopyFolder, Some(frame));
        }
        let text = form.to.as_ref().map_or("Aucun dossier choisi".into(), |t| shown(t));
        let r = ui.add(egui::Label::new(RichText::new(&text).color(theme::FAINT)).truncate());
        r.on_hover_text(&text);
    });
    ui.add_enabled_ui(form.copy, |ui| {
        ui.horizontal(|ui| {
            ui.add_space(22.0);
            ui.vertical(|ui| {
                ui.checkbox(&mut form.skip, "Ne pas copier les doublons").on_hover_text("Les photos dont la bibliothèque a déjà une copie identique");
                ui.label(RichText::new("Les copies sont rangées dans un dossier par date de prise de vue.").small().color(theme::FAINT));
            });
        });
    });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label("Ajouter à la collection");
        collection(ui, &app.library.nodes, form);
    });
    if let Some(Gathering::New(name)) = &mut form.collection {
        let r = ui.add(TextEdit::singleline(name).hint_text("Nom de la nouvelle collection").desired_width(f32::INFINITY));
        if std::mem::take(&mut form.naming) {
            r.request_focus();
        }
        r.accessible_name("Nom de la nouvelle collection");
    }
    ui.add_space(6.0);
    let edits = match app.storage {
        Some(Storage::Sidecars) => " Vos retouches sont écrites dans un petit fichier à côté de chaque photo.",
        _ => "",
    };
    ui.label(RichText::new(format!("Les fichiers d’origine ne sont jamais modifiés, déplacés ni effacés.{edits}")).small().color(theme::FAINT));
    let problem = form.problem(&app.library.nodes);
    let busy = app.importing();
    if let Some(p) = problem.filter(|_| !form.sources.is_empty() && !matches!(&form.collection, Some(Gathering::New(n)) if n.is_empty())) {
        ui.label(RichText::new(p).color(theme::ERROR));
    }
    footer(ui, |ui| {
        let why = if busy { "Un import est déjà en cours." } else { problem.unwrap_or_default() };
        if ui.add_enabled(problem.is_none() && !busy, primary("Importer")).on_disabled_hover_text(why).clicked() {
            app.prefs.import_mode = if form.copy { ImportMode::Copy } else { ImportMode::InPlace };
            app.prefs.skip_duplicates = form.skip;
            app.import(ImportRequest {
                sources: form.sources.iter().map(|s| s.path.clone()).collect(),
                copy_to: form.to.clone().filter(|_| form.copy),
                // Without copies, a second file of a photo already there would only be in the way.
                skip_duplicates: form.skip || !form.copy,
                collection: form.collection.clone(),
            });
            close = true;
        }
        close |= ui.button("Annuler").clicked();
    });
    close
}

fn sources(ui: &mut Ui, form: &mut Form) {
    egui::Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(4.0).inner_margin(6.0).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        if form.sources.is_empty() {
            ui.set_min_height(LINE * 2.0);
            ui.label(RichText::new("Rien de choisi pour l’instant. Vous pouvez aussi déposer ici des dossiers et des photos.").color(theme::FAINT));
            return;
        }
        let folders = form.sources.iter().filter(|s| s.folder).count();
        let photos = form.sources.len() - folders;
        if form.sources.len() > 1 {
            let mut text = vec![];
            if folders > 0 {
                text.push(count(folders, "dossier", "dossiers"));
            }
            if photos > 0 {
                text.push(count(photos, "photo", "photos"));
            }
            ui.label(RichText::new(text.join(" et ")).color(theme::BRIGHT));
        }
        let mut gone = None;
        ui.spacing_mut().item_spacing.y = 1.0;
        ScrollArea::vertical().max_height(LINE * 4.5).auto_shrink([false, true]).show_rows(ui, LINE, form.sources.len(), |ui, range| {
            for i in range {
                let s = &form.sources[i];
                ui.allocate_ui_with_layout(vec2(ui.available_width(), LINE), Layout::right_to_left(Align::Center), |ui| {
                    let name = s.path.file_name().unwrap_or(s.path.as_os_str()).to_string_lossy();
                    if icons::button(ui, Icon::Cross, &format!("Enlever {name}"), false, "").clicked() {
                        gone = Some(i);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        // A folder by its whole path, a photo by its name.
                        let full = shown(&s.path);
                        let text = if s.folder { full.clone() } else { name.into_owned() };
                        ui.add(egui::Label::new(text).truncate()).on_hover_text(full);
                    });
                });
            }
        });
        if let Some(i) = gone {
            form.sources.remove(i);
        }
    });
}

fn collection(ui: &mut Ui, nodes: &[Node], form: &mut Form) {
    let name = "Collection de l’import";
    let text = match &form.collection {
        None => "Aucune".to_owned(),
        Some(Gathering::New(_)) => "Nouvelle collection".to_owned(),
        Some(Gathering::Existing(id)) => path(nodes, *id),
    };
    let width = ui.available_width() - 8.0;
    let combo = egui::ComboBox::from_id_salt("collection").selected_text(text).width(width).height(300.0).truncate();
    let r = combo.close_behavior(PopupCloseBehavior::CloseOnClickOutside).show_ui(ui, |ui| {
        let mut all: Vec<(Id, String)> = nodes.iter().filter(|n| n.kind == NodeKind::Collection).map(|n| (n.id, path(nodes, n.id))).collect();
        if all.len() > 12 {
            let r = ui.add(TextEdit::singleline(&mut form.search).hint_text("Chercher une collection").desired_width(f32::INFINITY));
            r.accessible_name("Chercher une collection");
            let words = fold(form.search.trim());
            all.retain(|c| fold(&c.1).contains(&words));
        }
        let line = |ui: &mut Ui, on: bool, text: &str| ui.add(Button::selectable(on, text).truncate().min_size(vec2(ui.available_width(), LINE))).clicked();
        let mut chosen = None;
        if line(ui, form.collection.is_none(), "Aucune") {
            chosen = Some(None);
        }
        if line(ui, matches!(form.collection, Some(Gathering::New(_))), "Nouvelle collection…") {
            chosen = Some(Some(Gathering::New(String::new())));
        }
        ScrollArea::vertical().max_height(200.0).show_rows(ui, LINE, all.len(), |ui, range| {
            for (id, path) in &all[range] {
                if line(ui, form.collection == Some(Gathering::Existing(*id)), path) {
                    chosen = Some(Some(Gathering::Existing(*id)));
                }
            }
        });
        if let Some(c) = chosen {
            form.naming = matches!(c, Some(Gathering::New(_)));
            form.collection = c;
            form.search.clear();
            ui.close();
        }
    });
    r.response.accessible_name(name);
}

/// Folder that holds all these files.
fn common<'a>(mut files: impl Iterator<Item = &'a Path>) -> PathBuf {
    let Some(mut dir) = files.next().and_then(Path::parent) else { return PathBuf::new() };
    for f in files {
        while !f.starts_with(dir) {
            let Some(up) = dir.parent() else { return PathBuf::new() };
            dir = up;
        }
    }
    dir.to_owned()
}

/// What was done, and all that was not.
pub fn report(r: &ImportReport) -> Dialog {
    let added = [&r.relinked, &r.duplicates, &r.already].into_iter().flatten().map(|a| a.source.as_path());
    let problem = r.errors.iter().map(|p| p.path.as_path());
    let base = common(added.chain(problem).chain(r.remaining.iter().chain(&r.unsupported).map(PathBuf::as_path)));
    // The part that differs is enough.
    let short = |p: &Path| p.strip_prefix(&base).map_or_else(|_| shown(p), |s| s.display().to_string());
    let names = |v: &[crate::import::Added]| v.iter().map(|a| short(&a.source)).collect::<Vec<_>>();
    let paths = |v: &[PathBuf]| v.iter().map(|p| short(p)).collect::<Vec<_>>();
    let problems = |v: &[Problem]| v.iter().map(|p| format!("{} : {}", short(&p.path), p.message)).collect::<Vec<_>>();
    let mut s = vec![(if r.added.is_empty() { "Aucune photo ajoutée".into() } else { count(r.added.len(), "photo ajoutée", "photos ajoutées") }, vec![])];
    let mut add = |n: usize, one: &str, many: &str, lines: Vec<String>| {
        if n > 0 {
            s.push((count(n, one, many), lines));
        }
    };
    add(r.errors.len(), "fichier en erreur, non importé", "fichiers en erreur, non importés", problems(&r.errors));
    add(r.remaining.len(), "fichier non traité, l’import s’étant arrêté avant", "fichiers non traités, l’import s’étant arrêté avant", paths(&r.remaining));
    add(r.relinked.len(), "photo déjà connue, rattachée à ce fichier", "photos déjà connues, rattachées à ces fichiers", names(&r.relinked));
    let twins = r.duplicates.iter().map(|a| format!("{} : identique à {}", short(&a.source), shown(&a.path))).collect();
    add(r.duplicates.len(), "doublon laissé de côté", "doublons laissés de côté", twins);
    add(r.already.len(), "photo déjà dans la bibliothèque", "photos déjà dans la bibliothèque", names(&r.already));
    add(r.unsupported.len(), "fichier d’un autre type ignoré", "fichiers d’un autre type ignorés", paths(&r.unsupported));
    add(r.warnings.len(), "avertissement", "avertissements", problems(&r.warnings));
    if let Some(e) = &r.collection_error {
        s.push(("Les photos n’ont pas été mises dans la collection".into(), vec![e.clone()]));
    } else if r.collection.is_some() {
        let n = r.photos().len();
        s.push((count(n, "photo de cet import dans la collection choisie", "photos de cet import dans la collection choisie"), vec![]));
    }
    if r.stopped.is_some() || !r.errors.is_empty() {
        s.insert(1, ("Tout n’a pas été importé : gardez les fichiers d’origine. Vous pouvez relancer le même import, il reprendra ce qui manque.".into(), vec![]));
    }
    let title = match r.stopped {
        None if r.errors.is_empty() => "Import terminé",
        None => "Import terminé, avec des erreurs",
        Some(Stopped::Cancelled) => "Import annulé",
        Some(Stopped::DiskFull) => "Import arrêté : le disque est plein",
    };
    Dialog::Report { title: title.into(), sections: s }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_named_from_their_common_folder() {
        let at = |v: &[&str]| common(v.iter().map(|p| Path::new(*p)));
        assert_eq!(at(&["/carte/a/1.dng"]), Path::new("/carte/a"));
        assert_eq!(at(&["/carte/a/1.dng", "/carte/ab/2.dng", "/carte/3.dng"]), Path::new("/carte"));
        assert_eq!(at(&[]), Path::new(""));
    }
}
