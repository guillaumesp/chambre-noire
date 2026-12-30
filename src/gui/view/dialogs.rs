//! Modal windows: questions, reports, preferences.
use super::adjust::LOOKS;
use super::widgets::{footer, modal, primary};
use super::{export, import, theme, update};
use crate::catalog::fold;
use crate::collections::{branch, path};
use crate::core::{Changed, Deletion, Id, Leaving, NodeKind, Photo, Request, Storage, StorageReport};
use crate::gui::app::{App, Goal};
use crate::gui::model::keys::keys;
use crate::gui::model::prefs::{ExportPrefs, connection};
use crate::gui::model::session::Step;
use crate::gui::model::tree::{Spot, refusal};
use crate::gui::work::catalog::Purpose;
use crate::gui::work::files;
use crate::gui::work::task::ExportReport;
use crate::import::ImportReport;
use crate::migrate::Kept;
use crate::params::{Area, Edit};
use crate::renderer::{Choice, Mode};
use eframe::egui::{self, Context, Grid, RichText, ScrollArea, TextEdit, Ui};
use crate::update::install::Previous;
use std::path::PathBuf;

pub enum Dialog {
    Import(import::Form),
    Export { photos: Vec<Photo>, all: Vec<Photo>, whole: bool, choice: ExportPrefs },
    Exported(ExportReport),
    /// Title, then groups of lines with their own heading.
    Report { title: String, sections: Vec<(String, Vec<String>)> },
    Confirm { title: String, lines: Vec<String>, action: String, request: Request, purpose: Purpose },
    Conflict { photo: Id, name: String, mine: Box<Step>, theirs: Box<Step> },
    External { photo: Id, digest: String, ours: Box<Edit>, theirs: Box<Edit>, warnings: Vec<String> },
    SaveFailed { message: String },
    SavePreset { name: String, wb: bool, masks: bool },
    /// `to`: group chosen, or the main list.
    MoveNode { node: Id, to: Option<Option<Id>>, search: String },
    /// Collection to choose for these photos.
    AddTo { photos: Vec<Id>, to: Option<Id>, search: String },
    DeletePreset { name: String, file: PathBuf },
    /// Before changing where edits are kept.
    Storage { to: Storage },
    /// Before going back to an older catalogue.
    TakeBack(Kept),
    /// Before going back to the previous application.
    GoBack(Previous),
    /// Before the download of the model that finds this area.
    Model { area: Area, goal: Goal },
    Quit,
    Preferences,
    Shortcuts,
}

pub fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n > 1 { many } else { one })
}

impl Dialog {
    pub fn same(&self, other: &Dialog) -> bool {
        use Dialog::*;
        match (self, other) {
            // Each of these answers a question of its own.
            (Report { .. } | Confirm { .. } | Exported(_), _) => false,
            (Conflict { photo: a, .. }, Conflict { photo: b, .. }) | (External { photo: a, .. }, External { photo: b, .. }) => a == b,
            _ => std::mem::discriminant(self) == std::mem::discriminant(other),
        }
    }

    pub fn exported(r: ExportReport) -> Dialog {
        Dialog::Exported(r)
    }

    pub fn imported(r: &ImportReport) -> Dialog {
        import::report(r)
    }

    pub fn leaving(l: &[Leaving], only_here: usize, request: Request) -> Dialog {
        let mut lines = vec![];
        if only_here > 0 {
            let n = count(only_here, "photo perdra ses retouches, notes et tags, enregistrés", "photos perdront leurs retouches, notes et tags, enregistrés");
            lines.push(format!("{n} dans la bibliothèque seulement."));
        }
        if !l.is_empty() {
            lines.push("Ces photos quitteront aussi :".to_owned());
        }
        lines.extend(l.iter().map(|l| {
            format!("la collection « {} » ({})", l.path, count(l.photos, "photo", "photos"))
        }));
        lines.push("Les fichiers restent sur le disque.".into());
        Dialog::Confirm { title: "Retirer ces photos ?".into(), lines, action: "Retirer".into(), request, purpose: Purpose::Command }
    }

    /// Photos left aside by a change of place of the edits.
    pub fn storage(r: StorageReport) -> Dialog {
        let n = r.failed.len();
        let (title, text) = match r.storage {
            Storage::Library => (
                "Retouches dans la bibliothèque",
                format!(
                    "{} dont le fichier de retouches n’a pas pu être lu. La bibliothèque garde ce qu’elle savait déjà :",
                    count(n, "photo", "photos")
                ),
            ),
            Storage::Sidecars => (
                "Retouches à côté des photos",
                format!(
                    "{} dont le fichier de retouches n’a pas pu être écrit. La bibliothèque garde les retouches et l’écrira dès que possible :",
                    count(n, "photo", "photos")
                ),
            ),
        };
        Dialog::Report { title: title.into(), sections: vec![(text, r.failed.into_iter().map(|f| f.message).collect())] }
    }

    pub fn deletion(d: &Deletion, request: Request, purpose: Purpose) -> Dialog {
        Dialog::Confirm { title: "Supprimer ce groupe ?".into(), lines: vec![d.describe()], action: "Supprimer".into(), request, purpose }
    }

    pub fn overwrite(c: &Changed, request: Request) -> Dialog {
        let mut lines = vec!["Ces photos ont déjà des réglages faits à la main, qui seraient remplacés :".to_owned()];
        lines.extend(c.conflicts.iter().take(12).map(|c| c.name.clone()));
        if c.conflicts.len() > 12 {
            lines.push(format!("et {} autres", c.conflicts.len() - 12));
        }
        Dialog::Confirm { title: "Remplacer vos réglages ?".into(), lines, action: "Remplacer".into(), request, purpose: Purpose::Command }
    }
}

/// What to do with the dialog on screen.
enum Next {
    Keep,
    Close,
}

pub fn show(app: &mut App, ctx: &Context, frame: &eframe::Frame) {
    if app.dialogs.is_empty() {
        return;
    }
    // Taken out while it is drawn, so that it can act on the whole application.
    let mut d = app.dialogs.remove(0);
    let next = draw(app, ctx, frame, &mut d);
    if let Next::Keep = next {
        app.dialogs.insert(0, d);
    } else {
        ctx.request_repaint();
    }
}

fn draw(app: &mut App, ctx: &Context, frame: &eframe::Frame, d: &mut Dialog) -> Next {
    let mut close = false;
    let escape = match d {
        Dialog::Import(form) => modal(ctx, "import", "Importer", 540.0, |ui| close = import::window(app, ui, frame, form)).1,
        Dialog::Export { photos, all, whole, choice } => modal(ctx, "export", "Exporter", 480.0, |ui| close = export::window(app, ui, frame, photos, all, whole, choice)).1,
        Dialog::Exported(r) => modal(ctx, "bilan", export::title(r), 520.0, |ui| {
            export::report(ui, r);
            footer(ui, |ui| close = ui.add(primary("Fermer")).clicked());
        })
        .1,
        Dialog::Report { title, sections } => modal(ctx, "rapport", title, 520.0, |ui| {
            ScrollArea::vertical().max_height(ui.ctx().content_rect().height() * 0.6).show(ui, |ui| groups(ui, sections));
            footer(ui, |ui| close = ui.add(primary("Fermer")).clicked());
        })
        .1,
        Dialog::Confirm { title, lines, action, request, purpose } => modal(ctx, "confirmation", title, 460.0, |ui| {
            lines.iter().for_each(|l| drop(ui.label(l)));
            footer(ui, |ui| {
                if ui.add(primary(action)).clicked() {
                    app.run(purpose.clone(), request.clone());
                    close = true;
                }
                close |= ui.button("Annuler").clicked();
            });
        })
        .1,
        Dialog::Conflict { photo, name, mine, theirs } => {
            modal(ctx, "conflit", "Réglages modifiés ailleurs", 500.0, |ui| {
                ui.label(format!("Un autre programme a changé les réglages de {name} pendant que vous la retouchiez."));
                ui.label("Lesquels garder ? Les autres resteront dans l’historique de la photo.");
                footer(ui, |ui| {
                    if ui.add(primary("Garder les miens")).clicked() {
                        app.save_photo(*photo, (**mine).clone(), true);
                        close = true;
                    }
                    if ui.button("Prendre les autres").clicked() {
                        app.take_theirs(*photo, (**theirs).clone());
                        close = true;
                    }
                });
            });
            false // an answer is needed
        }
        Dialog::External { photo, digest, ours, theirs, warnings } => {
            modal(ctx, "externe", "DNG modifié dans un autre logiciel", 520.0, |ui| {
                ui.label("Ce DNG porte des réglages faits dans un autre logiciel, comme Lightroom, après les vôtres.");
                ui.label("Lesquels voulez-vous utiliser ?");
                if !warnings.is_empty() {
                    ui.add_space(6.0);
                    ui.label(RichText::new("Des réglages de l’autre logiciel, ceci ne peut pas être repris :").color(theme::FAINT));
                    ScrollArea::vertical().max_height(140.0).show(ui, |ui| warnings.iter().for_each(|w| drop(ui.label(format!("• {w}")))));
                }
                footer(ui, |ui| {
                    let mine = ui.add(primary("Garder les réglages d’ici")).clicked();
                    let other = ui.button("Reprendre ceux de l’autre logiciel").clicked();
                    if mine || other {
                        let edit = if mine { &**ours } else { &**theirs };
                        if app.editor.photo.as_ref().is_some_and(|p| p.id == *photo) {
                            app.settle(std::mem::take(digest));
                            if other {
                                let edit = edit.clone();
                                app.change(|e| *e = edit);
                            }
                        }
                        close = true;
                    }
                });
            });
            false
        }
        Dialog::SaveFailed { message } => {
            modal(ctx, "echec", "Réglages non enregistrés", 480.0, |ui| {
                ui.label(message.as_str());
                ui.label("Vos réglages sont encore en mémoire tant que l’application reste ouverte.");
                footer(ui, |ui| {
                    if ui.add(primary("Réessayer")).clicked() {
                        app.retry_saves();
                        close = true;
                    }
                    close |= ui.button("Plus tard").clicked();
                    if ui.button("Quitter sans les enregistrer").clicked() {
                        app.quit_anyway();
                        close = true;
                    }
                });
            })
            .1
        }
        Dialog::SavePreset { name, wb, masks } => {
            modal(ctx, "preset", "Enregistrer un preset", 400.0, |ui| {
                let r = ui.add(TextEdit::singleline(name).hint_text("Nom du preset").desired_width(f32::INFINITY));
                r.clone().accessible_name("Nom du preset");
                if !r.has_focus() && !r.lost_focus() && name.is_empty() {
                    r.request_focus();
                }
                ui.add_space(6.0);
                ui.checkbox(wb, "Inclure la balance des blancs");
                ui.checkbox(masks, "Inclure les masques");
                ui.label(RichText::new("Le recadrage et l’optique ne font jamais partie d’un preset.").color(theme::FAINT));
                let taken = app.presets.is_taken(name.trim());
                if taken {
                    ui.label(RichText::new("Ce nom est déjà pris.").color(theme::ERROR));
                }
                let ok = !taken && !name.trim().is_empty();
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                footer(ui, |ui| {
                    if (ui.add_enabled(ok, primary("Enregistrer")).clicked() || (enter && ok))
                        && let Some(e) = app.editor.session.as_ref().map(|s| s.edit.clone())
                    {
                        match app.presets.save(name.trim(), &e, *wb, *masks) {
                            Ok(_) => app.notice(format!("Preset « {} » enregistré.", name.trim())),
                            Err(e) => app.error(format!("Preset non enregistré : {e:#}")),
                        }
                        close = true;
                    }
                    close |= ui.button("Annuler").clicked();
                });
            })
            .1
        }
        Dialog::MoveNode { node, to, search } => {
            let name = app.library.nodes.iter().find(|n| n.id == *node).map(|n| n.name.clone()).unwrap_or_default();
            modal(ctx, "deplacer", &format!("Déplacer « {name} » dans…"), 420.0, |ui| {
                groups_to_choose(app, ui, *node, to, search);
                footer(ui, |ui| {
                    if ui.add_enabled(to.is_some(), primary("Déplacer")).clicked()
                        && let Some(parent) = *to
                    {
                        app.move_node(*node, Spot { parent, before: None });
                        close = true;
                    }
                    close |= ui.button("Annuler").clicked();
                });
            })
            .1
        }
        Dialog::AddTo { photos, to, search } => {
            modal(ctx, "ajouter", &format!("Ajouter {} à…", count(photos.len(), "photo", "photos")), 420.0, |ui| {
                let twice = collections_to_choose(app, ui, photos, to, search);
                footer(ui, |ui| {
                    if (ui.add_enabled(to.is_some(), primary("Ajouter")).clicked() || twice)
                        && let Some(c) = *to
                    {
                        app.add_to_collection(c, photos.clone());
                        close = true;
                    }
                    close |= ui.button("Annuler").clicked();
                });
            })
            .1
        }
        Dialog::DeletePreset { name, file } => modal(ctx, "suppression", "Supprimer ce preset ?", 400.0, |ui| {
            ui.label(format!("« {name} » sera supprimé. Les photos déjà retouchées avec lui ne changent pas."));
            footer(ui, |ui| {
                if ui.add(primary("Supprimer")).clicked() {
                    if let Err(e) = app.presets.delete(file) {
                        app.error(format!("Preset non supprimé : {e:#}"));
                    }
                    close = true;
                }
                close |= ui.button("Annuler").clicked();
            });
        })
        .1,
        Dialog::Storage { to } => {
            let (title, lines) = match to {
                Storage::Library => ("Tout garder dans la bibliothèque ?", [
                    "Vos retouches, notes, drapeaux, couleurs et tags seront enregistrés dans le fichier de la bibliothèque, et plus à côté de chaque photo.",
                    "Les fichiers .cn.json déjà présents sont lus une dernière fois. Ils restent sur le disque, mais ne seront plus ni lus ni mis à jour.",
                    "Si la bibliothèque est perdue, vos retouches le sont aussi. Choisissez un second dossier de sauvegarde dans les préférences, si possible sur un autre disque.",
                ]),
                Storage::Sidecars => ("Enregistrer à côté de chaque photo ?", [
                    "Un petit fichier .cn.json sera écrit à côté de chaque photo retouchée, notée ou étiquetée.",
                    "S’il existe déjà, il est mis à jour avec ce que contient la bibliothèque.",
                    "Pour les photos introuvables, il sera écrit quand elles reviendront.",
                ]),
            };
            modal(ctx, "enregistrement", title, 480.0, |ui| {
                for l in lines {
                    ui.add(egui::Label::new(l).wrap());
                    ui.add_space(4.0);
                }
                footer(ui, |ui| {
                    if ui.add(primary("Changer")).clicked() {
                        app.change_storage(*to);
                        close = true;
                    }
                    close |= ui.button("Annuler").clicked();
                });
            })
            .1
        }
        Dialog::TakeBack(k) => modal(ctx, "ancienne", &format!("Revenir à la bibliothèque du {} ?", k.date), 500.0, |ui| {
            let older = k.version < crate::catalog::VERSION;
            let mut lines = vec!["Elle reprend sa place telle qu’elle était à cette date. Ce que vous avez fait depuis n’y est pas : imports, collections, retouches, notes et tags."];
            if app.storage == Some(Storage::Sidecars) {
                lines.push("Seule exception : les retouches, notes et tags enregistrés à côté des photos sont relus, et restent donc comme ils sont.");
            }
            lines.push("La bibliothèque actuelle n’est pas perdue : elle rejoint cette liste, et vous pourrez y revenir de la même façon.");
            for l in lines {
                ui.add(egui::Label::new(l).wrap());
                ui.add_space(4.0);
            }
            if older {
                let l = format!(
                    "L’application, elle, ne change pas : la version {} mettra de nouveau cette bibliothèque à niveau en l’ouvrant. Pour l’utiliser avec une version plus ancienne de l’application, choisissez « Revenir et quitter », puis lancez cette ancienne version.",
                    env!("CARGO_PKG_VERSION")
                );
                ui.add(egui::Label::new(l).wrap());
            }
            footer(ui, |ui| {
                let idle = app.idle();
                let wait = "Un travail est en cours : attendez qu’il soit terminé.";
                let reopen = ui.add_enabled(idle, primary("Revenir et rouvrir")).on_disabled_hover_text(wait).clicked();
                let quit = older && ui.add_enabled(idle, egui::Button::new("Revenir et quitter")).on_disabled_hover_text(wait).clicked();
                close = ui.button("Annuler").clicked();
                if reopen || quit {
                    app.take_back(ui.ctx(), k.path.clone(), reopen);
                    close = true;
                }
            });
        })
        .1,
        Dialog::GoBack(p) => modal(ctx, "precedente", &format!("Revenir à la version {} ?", p.version), 500.0, |ui| close = update::go_back(app, ui, p)).1,
        Dialog::Model { area, goal } => {
            let model = crate::detect::model(*area);
            let title = match area {
                Area::Subject => "Trouver le sujet automatiquement",
                Area::Sky => "Trouver le ciel automatiquement",
            };
            modal(ctx, "modele", title, 480.0, |ui| {
                ui.label(format!("Un modèle de {:.0} Mo est nécessaire. Il est téléchargé une seule fois.", model.size as f64 / 1e6));
                ui.label("La recherche se fait ensuite sur cet ordinateur : vos photos ne sont envoyées nulle part.");
                ui.label(RichText::new(model.about).small().color(theme::FAINT));
                footer(ui, |ui| {
                    if ui.add(primary("Télécharger")).clicked() {
                        app.download_model(*area, goal.clone());
                        close = true;
                    }
                    if ui.button("Pas maintenant").clicked() {
                        close = true;
                    }
                });
            })
            .1
        }
        Dialog::Quit => modal(ctx, "quitter", "Un travail est en cours", 440.0, |ui| {
            ui.label("Quitter maintenant l’arrêtera. Les fichiers déjà terminés sont conservés.");
            footer(ui, |ui| {
                if ui.add(primary("Continuer")).clicked() {
                    close = true;
                }
                if ui.button("Quitter").clicked() {
                    app.quit_anyway();
                    close = true;
                }
            });
        })
        .1,
        Dialog::Preferences => modal(ctx, "preferences", "Préférences", 540.0, |ui| {
            let height = ui.ctx().content_rect().height() - 150.0;
            let stage = app.updates.stage.clone();
            let question = ScrollArea::vertical().max_height(height).min_scrolled_height(height).show(ui, |ui| preferences(app, ui, frame)).inner;
            footer(ui, |ui| {
                close = ui.add(primary("Fermer")).clicked();
                ui.label(RichText::new(format!("Chambre noire {}", env!("CARGO_PKG_VERSION"))).color(theme::FAINT));
            });
            if let Some(q) = question {
                // The question first, then back to the preferences.
                app.dialogs.splice(0..0, [q, Dialog::Preferences]);
                close = true;
            }
            // Installing: the rest is said under the tabs.
            close |= app.updates.stage != stage;
        })
        .1,
        Dialog::Shortcuts => modal(ctx, "raccourcis", "Raccourcis", 560.0, |ui| {
            shortcuts(ui);
            footer(ui, |ui| close = ui.add(primary("Fermer")).clicked());
        })
        .1,
    };
    if close || escape { Next::Close } else { Next::Keep }
}

/// All the collections in their groups, or the results of a search. True to add at once.
fn collections_to_choose(app: &App, ui: &mut Ui, photos: &[Id], to: &mut Option<Id>, search: &mut String) -> bool {
    let nodes = &app.library.nodes;
    // Known for the photo described in the panel.
    let inside = match (&app.library.inside, photos) {
        (Some((id, Some(all))), [one]) if id == one => all.as_slice(),
        _ => &[],
    };
    if nodes.iter().filter(|n| n.kind == NodeKind::Collection).count() > 12 {
        ui.add(TextEdit::singleline(search).hint_text("Chercher une collection").desired_width(f32::INFINITY)).accessible_name("Chercher une collection");
        ui.add_space(4.0);
    }
    let words = fold(search.trim());
    let mut around: Vec<Id> = vec![];
    let mut all: Vec<(&crate::core::Node, usize, String)> = vec![];
    for n in nodes {
        while around.last().is_some_and(|g| n.parent != Some(*g)) {
            around.pop();
        }
        if words.is_empty() {
            all.push((n, around.len(), n.name.clone()));
        } else if n.kind == NodeKind::Collection && fold(&n.name).contains(&words) {
            all.push((n, 0, path(nodes, n.id)));
        }
        if n.kind == NodeKind::Group {
            around.push(n.id);
        }
    }
    let mut twice = false;
    egui::Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(4.0).inner_margin(5.0).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 1.0;
        let height = (ui.ctx().content_rect().height() * 0.5).min(330.0);
        if all.is_empty() {
            ui.label(if nodes.is_empty() { "Créez d’abord une collection dans la liste de gauche." } else { "Aucune collection de ce nom." });
        }
        ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show_rows(ui, 26.0, all.len(), |ui, range| {
            for (n, depth, name) in &all[range] {
                ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 26.0), egui::Layout::left_to_right(egui::Align::Center).with_main_align(egui::Align::Min), |ui| {
                    ui.add_space((*depth as f32 * 16.0).min(130.0));
                    if n.kind == NodeKind::Group {
                        ui.add_space(9.0);
                        ui.add(egui::Label::new(RichText::new(name).color(theme::FAINT)).truncate());
                        return;
                    }
                    let already = inside.contains(&n.id);
                    let text = if already { format!("{name} (déjà dedans)") } else { name.clone() };
                    let b = egui::Button::selectable(*to == Some(n.id), text).truncate().min_size(egui::vec2(ui.available_width(), 26.0));
                    let r = ui.add_enabled(!already, b);
                    if r.clicked() {
                        *to = Some(n.id);
                    }
                    twice |= r.double_clicked();
                });
            }
        });
    });
    twice
}

/// The groups a node can move to, as a tree or as the results of a search.
fn groups_to_choose(app: &App, ui: &mut Ui, node: Id, to: &mut Option<Option<Id>>, search: &mut String) {
    let nodes = &app.library.nodes;
    let parent = nodes.iter().find(|n| n.id == node).and_then(|n| n.parent);
    let mut all: Vec<(Option<Id>, usize, String)> = vec![(None, 0, "Aucun groupe (liste principale)".into())];
    let mut around: Vec<Id> = vec![];
    let itself = branch(nodes, node);
    for n in nodes.iter().filter(|n| n.kind == NodeKind::Group) {
        while around.last().is_some_and(|g| n.parent != Some(*g)) {
            around.pop();
        }
        if !itself.iter().any(|x| x.id == n.id) {
            all.push((Some(n.id), around.len(), n.name.clone()));
        }
        around.push(n.id);
    }
    if all.len() > 12 {
        ui.add(TextEdit::singleline(search).hint_text("Chercher un groupe").desired_width(f32::INFINITY)).accessible_name("Chercher un groupe");
        ui.add_space(4.0);
    }
    let words = fold(search.trim());
    if !words.is_empty() {
        all.retain(|g| fold(&g.2).contains(&words));
        for g in &mut all {
            (g.1, g.2) = (0, g.0.map_or(g.2.clone(), |id| path(nodes, id)));
        }
    }
    egui::Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(4.0).inner_margin(5.0).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 1.0;
        let height = (ui.ctx().content_rect().height() * 0.5).min(330.0);
        if all.is_empty() {
            ui.label("Aucun groupe de ce nom.");
        }
        ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show_rows(ui, 26.0, all.len(), |ui, range| {
            for (id, depth, name) in &all[range] {
                ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 26.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add_space((*depth as f32 * 16.0).min(130.0));
                    let refused = if *id == parent { Some("Déjà à cet endroit.".to_owned()) } else { refusal(nodes, node, *id) };
                    let b = egui::Button::selectable(*to == Some(*id), name.as_str()).truncate().min_size(egui::vec2(ui.available_width(), 26.0));
                    let r = ui.add_enabled(refused.is_none(), b);
                    if r.clicked() {
                        *to = Some(*id);
                    }
                    if let Some(why) = refused {
                        r.on_disabled_hover_text(why);
                    }
                });
            }
        });
    });
}

pub fn groups(ui: &mut Ui, sections: &[(String, Vec<String>)]) {
    // With many lists, all their headings stay within sight.
    let fold = if sections.len() > 3 { 4 } else { 12 };
    for (i, (title, lines)) in sections.iter().enumerate() {
        ui.push_id(i, |ui| {
            let heading = RichText::new(title).color(theme::BRIGHT);
            let list = |ui: &mut Ui| {
                for l in lines.iter().take(500) {
                    ui.label(format!("• {l}"));
                }
                if lines.len() > 500 {
                    ui.label(format!("… et {} autres", lines.len() - 500));
                }
            };
            if lines.len() > fold {
                egui::CollapsingHeader::new(heading).show(ui, list);
            } else {
                ui.label(heading);
                list(ui);
            }
            ui.add_space(4.0);
        });
    }
}

/// Returns the new place of the edits, to confirm.
/// Returns a question to ask.
fn preferences(app: &mut App, ui: &mut Ui, frame: &eframe::Frame) -> Option<Dialog> {
    let mut question = None;
    app.list_adapters();
    let mut zoom = app.prefs.zoom;
    let before = app.prefs.renderer.preview.clone();
    Grid::new("preferences").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
        ui.label("Rendu de départ");
        ui.horizontal(|ui| {
            for (l, name) in LOOKS {
                ui.selectable_value(&mut app.prefs.look, l, name);
            }
        });
        ui.end_row();

        ui.label("Taille de l’interface");
        ui.horizontal(|ui| {
            for z in [0.85, 1.0, 1.15, 1.3, 1.5] {
                ui.selectable_value(&mut zoom, z, format!("{:.0}\u{a0}%", z * 100.0));
            }
        });
        ui.end_row();

        let adapters = app.adapters.clone().unwrap_or_default();
        ui.label("Calcul de l’aperçu");
        engine(ui, "Calcul de l’aperçu", &mut app.prefs.renderer.preview, &adapters);
        ui.end_row();
        ui.label("Calcul des exports");
        engine(ui, "Calcul des exports", &mut app.prefs.renderer.export, &adapters);
        ui.end_row();

        ui.label("Utilisé pour l’aperçu");
        ui.horizontal(|ui| {
            ui.label(if app.engine.is_empty() { "Préparation…" } else { &app.engine });
            let cpu = app.engine == "Processeur" && app.prefs.renderer.preview.mode != Mode::Cpu;
            if cpu && ui.button("Réessayer la carte graphique").clicked() {
                app.configure_renderer();
            }
        });
        ui.end_row();

        ui.vertical(|ui| {
            ui.add_space(3.0);
            ui.label("Enregistrer les retouches")
        });
        question = storage(app, ui).map(|to| Dialog::Storage { to });
        ui.end_row();

        ui.vertical(|ui| ui.label("Bibliothèque")); // level with the path
        library_place(app, ui);
        ui.end_row();

        ui.vertical(|ui| ui.label("Sauvegardes"));
        second_folder(app, ui, frame);
        ui.end_row();

        if !app.safety().kept.is_empty() {
            ui.vertical(|ui| ui.label("Anciennes versions"));
            question = older(app, ui).map(Dialog::TakeBack).or(question.take());
            ui.end_row();
        }

        ui.vertical(|ui| {
            ui.add_space(3.0);
            ui.label("Mises à jour")
        });
        question = update::preferences(app, ui).map(Dialog::GoBack).or(question.take());
        ui.end_row();

        ui.vertical(|ui| ui.label("Claude (MCP)"));
        claude(app, ui, frame);
        ui.end_row();
    });
    ui.add_space(4.0);
    ui.label(RichText::new("Le rendu de départ s’applique aux photos sans retouche, dès la prochaine ouverture.").small().color(theme::FAINT));
    if app.prefs.renderer.preview != before {
        app.configure_renderer();
    }
    if zoom != app.prefs.zoom {
        app.prefs.zoom = zoom;
        ui.ctx().set_zoom_factor(zoom);
    }
    question
}

/// Where backups are also copied.
fn second_folder(app: &mut App, ui: &mut Ui, frame: &eframe::Frame) {
    let folder = app.safety().second_folder.clone();
    ui.vertical(|ui| {
        ui.set_width(350.0);
        let more = match &folder {
            Some(f) => {
                let text = files::plain(f).display().to_string();
                ui.add(egui::Label::new(middle(&text, 120)).wrap()).on_hover_text(&text);
                match app.safety().second_found {
                    true => "Chaque sauvegarde de la bibliothèque est aussi copiée ici.",
                    false => "Ce dossier est introuvable pour l’instant : les sauvegardes restent faites dans le dossier de la bibliothèque.",
                }
            }
            None => "Chaque jour, une sauvegarde est faite dans le dossier de la bibliothèque. Un second dossier, sur un autre disque, vous protège aussi d’une panne de celui-ci.",
        };
        ui.horizontal(|ui| {
            if ui.button("Second dossier…").clicked() {
                app.files.pick(files::Purpose::BackupFolder, folder.clone(), Some(frame), &app.out);
            }
            if folder.is_some() && ui.button("Ne plus l’utiliser").clicked() {
                app.set_second_folder(None);
            }
        });
        ui.add(egui::Label::new(RichText::new(more).small().color(theme::FAINT)).wrap());
    });
}

/// What Claude may do, and how to connect it.
fn claude(app: &mut App, ui: &mut Ui, frame: &eframe::Frame) {
    let now = app.safety().assistant.clone();
    let mut a = now.clone();
    let faint = |ui: &mut Ui, text: &str| drop(ui.add(egui::Label::new(RichText::new(text).small().color(theme::FAINT)).wrap()));
    ui.vertical(|ui| {
        ui.set_width(350.0);
        ui.checkbox(&mut a.enabled, "Autoriser Claude à utiliser Chambre noire");
        faint(ui, match now.enabled {
            true => "Claude peut chercher, classer et retoucher vos photos. Ce qu’il change dans la bibliothèque peut être annulé. Décocher l’arrête aussitôt, même s’il est déjà connecté.",
            false => "Désactivé : tout est refusé à Claude, lecture comprise, même s’il est déjà connecté.",
        });
        ui.add_space(4.0);
        ui.add_enabled_ui(now.enabled, |ui| {
            ui.checkbox(&mut a.previews, "Lui montrer les photos");
            faint(ui, match now.previews {
                true => "Les images qu’il demande quittent cet ordinateur : elles sont envoyées à Claude, chez Anthropic.",
                false => "Aucune image ne quitte cet ordinateur : Claude ne reçoit que des noms, réglages, dates et mesures. Si vous cochez, les images qu’il demande lui seront envoyées, chez Anthropic.",
            });
            ui.add_space(4.0);
            match &now.export_folder {
                Some(f) => {
                    let text = files::plain(f).display().to_string();
                    ui.add(egui::Label::new(format!("Il peut exporter dans {}", middle(&text, 100))).wrap()).on_hover_text(&text);
                }
                None => drop(ui.label("Il ne peut rien exporter")),
            }
            ui.horizontal(|ui| {
                if ui.button("Dossier d’export de Claude…").clicked() {
                    app.files.pick(files::Purpose::AssistantFolder, now.export_folder.clone(), Some(frame), &app.out);
                }
                if now.export_folder.is_some() && ui.button("Interdire l’export").clicked() {
                    a.export_folder = None;
                }
            });
            ui.add_space(4.0);
            // Written once the slider is released.
            let id = ui.scope_id().with("seuil");
            let mut percent = ui.data(|d| d.get_temp(id)).unwrap_or(now.threshold * 100.0).round();
            let l = ui.label("Vous demander en dessous de cette confiance");
            let r = ui.add(egui::Slider::new(&mut percent, 0.0..=100.0).step_by(5.0).suffix("\u{a0}%")).labelled_by(l.id);
            if r.dragged() {
                ui.data_mut(|d| d.insert_temp(id, percent));
            } else {
                ui.data_mut(|d| d.remove::<f32>(id));
                if r.changed() || r.drag_stopped() {
                    a.threshold = percent / 100.0;
                }
            }
        });
        ui.add_space(6.0);
        let safety = app.safety();
        let program = files::plain(&safety.server);
        if program.to_string_lossy().contains("/AppTranslocation/") {
            // macOS runs it from a place that changes each time, until the user moves it.
            ui.add(egui::Label::new("Pour connecter Claude, placez d’abord Chambre noire dans le dossier Applications, puis ouvrez-la depuis là.").wrap());
        } else if safety.server_found {
            let dirs = crate::gui::model::prefs::Dirs { catalog: files::plain(&app.dirs.catalog), ..app.dirs.clone() };
            let command = connection(&program, &dirs);
            ui.label("Pour connecter Claude Code, lancez une fois dans un terminal\u{a0}:");
            egui::Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(4.0).inner_margin(6.0).show(ui, |ui| {
                ui.set_width(326.0);
                ui.add(egui::Label::new(RichText::new(&command).monospace().small()).wrap());
            });
            if ui.button("Copier la commande").clicked() {
                ui.ctx().copy_text(command);
                app.notice("Commande copiée.");
            }
            faint(ui, "Chambre noire ne change jamais elle-même la configuration de Claude.");
        } else {
            ui.add(egui::Label::new(RichText::new(format!("Pour connecter Claude, il manque ce programme : {}", program.display())).color(theme::ERROR)).wrap());
        }
    });
    if a != now {
        app.allow(|x| {
            // Only what was changed here.
            if a.enabled != now.enabled { x.enabled = a.enabled }
            if a.previews != now.previews { x.previews = a.previews }
            if a.export_folder != now.export_folder { x.export_folder = a.export_folder }
            if a.threshold != now.threshold { x.threshold = a.threshold }
        });
    }
}

/// Older catalogues kept, the latest first. Returns the one to go back to.
fn older(app: &mut App, ui: &mut Ui) -> Option<Kept> {
    let mut chosen = None;
    let kept = app.safety().kept.clone();
    ui.vertical(|ui| {
        ui.set_width(350.0);
        for (i, k) in kept.iter().enumerate() {
            let program = k.program.as_ref().map(|p| format!(" (application {p})")).unwrap_or_default();
            ui.label(format!("Version {}{program}", k.version));
            let size = (k.bytes as f64 / 1e6).max(0.1);
            ui.label(RichText::new(format!("Gardée le {}, {} Mo", k.date, format!("{size:.1}").replace('.', ","))).small().color(theme::FAINT));
            ui.push_id(i, |ui| {
                if ui.button("Revenir à cette version…").clicked() {
                    chosen = Some(k.clone());
                }
            });
            ui.add_space(4.0);
        }
        if ui.button("Ouvrir le dossier des versions").clicked() {
            files::reveal(files::plain(&kept[0].path), &app.out);
        }
        ui.add(egui::Label::new(RichText::new("Bibliothèques gardées avant une mise à niveau ou un retour en arrière. Elles ne sont jamais effacées : supprimez vous-même celles qui ne servent plus.").small().color(theme::FAINT)).wrap());
    });
    chosen
}

/// Where the edits are kept. Returns the other place when it is asked for.
fn storage(app: &App, ui: &mut Ui) -> Option<Storage> {
    let now = app.storage?;
    let mut to = now;
    ui.vertical(|ui| {
        ui.set_width(350.0);
        ui.add_enabled_ui(!app.changing_storage(), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut to, Storage::Sidecars, "À côté de chaque photo");
                ui.selectable_value(&mut to, Storage::Library, "Dans la bibliothèque seulement");
            });
        });
        let more = match now {
            _ if app.changing_storage() => "Changement en cours…",
            Storage::Sidecars => "Dans la bibliothèque seulement : aucun fichier à côté des photos, mais perdre la bibliothèque ferait perdre les retouches.",
            Storage::Library => "Perdre la bibliothèque et ses sauvegardes ferait perdre vos retouches.",
        };
        ui.add(egui::Label::new(RichText::new(more).small().color(theme::FAINT)).wrap());
    });
    (to != now).then_some(to)
}

/// Where the catalogue is.
fn library_place(app: &mut App, ui: &mut Ui) {
    let file = files::plain(&crate::catalog::file(&app.dirs.catalog));
    let text = file.display().to_string();
    ui.vertical(|ui| {
        ui.set_width(350.0);
        let short = middle(&text, 120);
        let r = ui.add(egui::Label::new(&short).wrap());
        if short != text {
            r.on_hover_text(&text);
        }
        ui.horizontal(|ui| {
            if ui.button("Ouvrir le dossier").clicked() {
                files::reveal(file, &app.out);
            }
            if ui.button("Copier le chemin").clicked() {
                ui.ctx().copy_text(text.clone());
                app.notice("Chemin copié.");
            }
        });
        let more = match app.storage {
            Some(Storage::Library) => "Ce fichier contient aussi vos retouches, notes et tags. Les vignettes et les sauvegardes sont dans le même dossier.",
            _ => "Les vignettes et les sauvegardes sont dans le même dossier. Les retouches, notes et tags sont enregistrés à côté de chaque photo.",
        };
        ui.add(egui::Label::new(RichText::new(more).small().color(theme::FAINT)).wrap());
    });
}

/// At most `n` characters: the middle goes first, as both ends of a path matter.
fn middle(text: &str, n: usize) -> String {
    let c: Vec<char> = text.chars().collect();
    if c.len() <= n {
        return text.to_owned();
    }
    let end = n / 2;
    c[..n - end - 1].iter().chain(&['…']).chain(&c[c.len() - end..]).collect()
}

fn engine(ui: &mut Ui, name: &str, c: &mut Choice, adapters: &[String]) {
    let current = match (c.mode, &c.adapter) {
        (Mode::Auto, _) => "Automatique".to_owned(),
        (Mode::Cpu, _) => "Processeur".to_owned(),
        (Mode::Gpu, None) => "Carte graphique".to_owned(),
        (Mode::Gpu, Some(a)) => a.clone(),
    };
    let r = egui::ComboBox::from_id_salt(name).selected_text(current).width(330.0).truncate().show_ui(ui, |ui| {
        ui.selectable_value(c, Choice::default(), "Automatique");
        ui.selectable_value(c, Choice { mode: Mode::Cpu, adapter: None }, "Processeur");
        for a in adapters {
            ui.selectable_value(c, Choice { mode: Mode::Gpu, adapter: Some(a.clone()) }, a);
        }
    });
    r.response.accessible_name(name);
}

fn shortcuts(ui: &mut Ui) {
    const KEYS: [(&str, &str); 34] = [
        ("G", "Bibliothèque, en grille"),
        ("D", "Éditer les photos choisies"),
        ("Double-clic", "Voir en grand / revenir"),
        ("P / X / U", "Retenir / rejeter / sans drapeau"),
        ("0 à 5", "Noter les photos choisies"),
        ("Entrée", "Éditer les photos choisies"),
        ("F2", "Renommer la collection"),
        ("Ctrl+O", "Importer"),
        ("Ctrl+E", "Exporter"),
        ("Flèches", "Photo précédente / suivante"),
        ("Ctrl+Z", "Annuler"),
        ("Ctrl+Maj+Z", "Rétablir"),
        ("Ctrl+C / Ctrl+V", "Copier / coller les réglages"),
        ("Ctrl+Maj+R", "Tout remettre à zéro"),
        ("Molette", "Zoom"),
        ("Z", "Ajuster / 100\u{a0}%"),
        ("Espace + glisser", "Se déplacer dans l’image"),
        ("A", "Avant"),
        ("C", "Avant et après, côte à côte"),
        ("J", "Zones écrêtées"),
        ("F", "Masquer les panneaux"),
        ("R", "Recadrer"),
        ("M", "Photo entière / dernier masque"),
        ("O", "Zone du masque en rouge"),
        ("− / +", "Taille du pinceau"),
        ("Ctrl + molette", "Taille du pinceau"),
        ("Maj + molette", "Diffusion du pinceau"),
        ("Ctrl ou Alt", "Gomme, en peignant"),
        ("Suppr", "Supprimer le masque réglé"),
        ("W", "Pipette de balance des blancs"),
        ("Maj + glisser", "Réglage fin"),
        ("Double-clic", "Sur un réglage : le remettre à zéro"),
        ("Échap", "Revenir à la grille, à la photo entière"),
        ("F1", "Cette liste"),
    ];
    // Each half takes the width of its texts.
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 28.0;
        for (i, half) in KEYS.chunks(KEYS.len().div_ceil(2)).enumerate() {
            Grid::new(("raccourcis", i)).num_columns(2).spacing([12.0, 5.0]).show(ui, |ui| {
                for (k, what) in half {
                    ui.label(RichText::new(keys(k)).color(theme::BRIGHT));
                    ui.label(*what);
                    ui.end_row();
                }
            });
        }
    });
}
