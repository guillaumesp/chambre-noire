//! Window: tabs, messages, and what replaces them when the library cannot be opened.
use super::icons::{self, Icon};
use super::widgets::primary;
use super::{adjust, dialogs, filmstrip, library, presets, theme, update, viewer};
use crate::catalog::RecoverFrom;
use crate::core::Code;
use crate::gui::app::{App, Detecting, NoticeAct, Status, Tab};
use crate::gui::model::keys::keys;
use crate::gui::work::files;
use crate::migrate::{self, Stage};
use eframe::egui::{self, Align, Align2, CentralPanel, Frame, Layout, Margin, Panel, RichText, Sense, Stroke, Ui, WidgetInfo, Role, pos2, vec2};

pub fn show(app: &mut App, ui: &mut Ui, frame: &eframe::Frame) {
    match &app.status {
        Status::Opening => {
            CentralPanel::default().show(ui, |ui| ui.centered_and_justified(|ui| ui.spinner()));
            return;
        }
        Status::Upgrading(s) => return upgrading(ui, *s),
        Status::Failed(_) => return failed(app, ui),
        Status::Ready => {}
    }
    let bar = Frame::new().fill(theme::PANEL).inner_margin(Margin::symmetric(10, 5));
    Panel::top("barre").frame(bar).show(ui, |ui| top_bar(app, ui));
    update::banner(app, ui);
    match app.tab {
        Tab::Library => library::show(app, ui, frame),
        Tab::Edition => edition(app, ui, frame),
    }
    notices(app, ui);
    dialogs::show(app, ui.ctx(), frame);
    drop_hint(ui);
}

fn tab(ui: &mut Ui, name: &str, on: bool, hint: &str) -> bool {
    let font = egui::FontId::proportional(14.5);
    let width = ui.painter().layout_no_wrap(name.into(), font.clone(), theme::TEXT).size().x + 20.0;
    let (rect, r) = ui.allocate_exact_size(vec2(width, 28.0), Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::Tab, true, on, name));
    let color = if on || r.hovered() || r.has_focus() { theme::BRIGHT } else { theme::FAINT };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, name, font, color);
    if on || r.has_focus() {
        let y = rect.bottom() - 1.0;
        let color = if on { theme::LAMP } else { theme::FAINT };
        ui.painter().line_segment([pos2(rect.left() + 10.0, y), pos2(rect.right() - 10.0, y)], Stroke::new(2.0, color));
    }
    r.on_hover_text(hint).clicked()
}

fn top_bar(app: &mut App, ui: &mut Ui) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if tab(ui, "Bibliothèque", app.tab == Tab::Library, "Bibliothèque (G)") {
            app.commit();
            app.tab = Tab::Library;
        }
        if tab(ui, "Édition", app.tab == Tab::Edition, "Édition (D)") {
            app.tab = Tab::Edition;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Préférences").on_hover_text(keys("Préférences (Ctrl+,)")).clicked() {
                app.dialog(dialogs::Dialog::Preferences);
            }
            if ui.button("Exporter…").on_hover_text(keys("Exporter (Ctrl+E)")).clicked() {
                app.ask_export();
            }
            if ui.button("Importer…").on_hover_text(keys("Ajouter des photos à la bibliothèque (Ctrl+O)")).clicked() {
                app.ask_import(vec![]);
            }
            tasks(app, ui);
            ui.add_space(8.0);
            if app.tab == Tab::Edition
                && let Some(p) = &app.editor.photo
            {
                let info = shot_line(p);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add_space(14.0);
                    let name = RichText::new(&p.name).color(theme::BRIGHT);
                    ui.add(egui::Label::new(name).truncate()).on_hover_text(&p.path);
                    ui.add(egui::Label::new(RichText::new(info).color(theme::FAINT)).truncate());
                });
            }
        });
    });
}

/// Capture data, as on a camera screen.
pub fn shot_line(p: &crate::core::Photo) -> String {
    let s = &p.shot;
    let mut v = vec![];
    v.extend(s.focal.map(|f| format!("{f:.0} mm")));
    v.extend(s.aperture.map(|a| format!("f/{}", format!("{a:.1}").trim_end_matches(".0").replace('.', ","))));
    v.extend(s.shutter.filter(|t| *t > 0.0).map(|t| match t {
        t if t < 0.4 => format!("1/{:.0} s", 1.0 / t),
        t => format!("{} s", format!("{t:.1}").trim_end_matches(".0").replace('.', ",")),
    }));
    v.extend(s.iso.map(|i| format!("ISO {i}")));
    v.join(" · ")
}

fn tasks(app: &mut App, ui: &mut Ui) {
    if let (Some(_), Detecting::Downloading { area, done }) = (&app.detection.batch, app.detection.stage.clone()) {
        let total = crate::detect::model(area).size;
        let stop = ui.small_button("Annuler").on_hover_text("Arrêter le téléchargement du modèle et le collage").clicked();
        let text = format!("Modèle {:.0}/{:.0} Mo", done as f64 / 1e6, total as f64 / 1e6);
        ui.add(egui::ProgressBar::new(done as f32 / total as f32).desired_width(150.0).desired_height(18.0).fill(egui::Color32::from_gray(96)).text(text));
        if stop {
            app.cancel_detection();
        }
    }
    for t in &app.tasks {
        // Short checks go unnoticed.
        if t.progress.is_none() && t.title.starts_with("Vérification") {
            continue;
        }
        let r = ui.small_button("Annuler").on_hover_text(format!("Arrêter : {}", t.title));
        if r.clicked() {
            t.cancel();
        }
        let text = match &t.progress {
            _ if t.is_cancelled() => format!("{} : arrêt…", t.title),
            Some(p) => format!("{} {}/{}", t.title, (p.done + 1).min(p.total), p.total),
            None => t.title.clone(),
        };
        ui.add(egui::ProgressBar::new(t.fraction()).desired_width(150.0).desired_height(18.0).fill(egui::Color32::from_gray(96)).text(text));
    }
}

fn edition(app: &mut App, ui: &mut Ui, frame: &eframe::Frame) {
    if app.film.photos.is_empty() {
        CentralPanel::default().frame(Frame::new().fill(theme::VIEWER)).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.38);
                ui.label(RichText::new("Aucune photo ouverte").heading().color(theme::BRIGHT));
                ui.label("Choisissez des photos dans la bibliothèque, ou importez-en.");
                ui.add_space(10.0);
                if ui.add(primary("Importer…")).clicked() {
                    app.ask_import(vec![]);
                }
            });
        });
        return;
    }
    app.wide = ui.available_width() > 1080.0;
    // First: it takes the whole height, the rest goes to its left.
    if app.show_panels {
        adjust::show(app, ui);
    }
    if app.film.photos.len() > 1 {
        filmstrip::show(app, ui);
    }
    if app.show_panels {
        // On a narrow window, the image comes first unless the list is asked for.
        let room = app.wide;
        if if room { app.prefs.show_presets } else { app.narrow_presets } {
            presets::show(app, ui, frame);
        }
    }
    viewer::show(app, ui, frame);
}

fn notices(app: &mut App, ui: &Ui) {
    if app.notices.is_empty() {
        return;
    }
    let (mut close, mut retry, mut act) = (None, false, None);
    // Above the filmstrip.
    let up = if app.tab == Tab::Library && app.library.large.is_none() { -18.0 } else { -130.0 };
    egui::Area::new(egui::Id::unique("messages")).order(egui::Order::Foreground).anchor(Align2::CENTER_BOTTOM, vec2(0.0, up)).show(ui.ctx(), |ui| {
        ui.set_max_width(560.0);
        for (i, n) in app.notices.iter().enumerate() {
            let line = if n.error { theme::ERROR } else { theme::LINE };
            Frame::new().fill(egui::Color32::from_gray(52)).stroke(Stroke::new(1.0, line)).corner_radius(5.0).inner_margin(Margin::symmetric(12, 7)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let r = ui.add(egui::Label::new(RichText::new(&n.text).color(theme::BRIGHT)).wrap());
                    if !n.detail.is_empty() {
                        r.on_hover_text(format!("Détail technique : {}", n.detail));
                    }
                    if n.retry_engine && ui.small_button("Réessayer la carte graphique").clicked() {
                        retry = true;
                    }
                    if let Some(a) = &n.act
                        && ui.button(if matches!(a, NoticeAct::Undo(_)) { "Annuler" } else { "Rétablir" }).clicked()
                    {
                        act = Some(a.clone());
                    }
                    if n.error && ui.small_button("Fermer").clicked() {
                        close = Some(i);
                    }
                });
            });
        }
    });
    if let Some(i) = close {
        app.notices.remove(i);
    }
    if retry {
        app.configure_renderer();
    }
    match act {
        Some(NoticeAct::Undo(entry)) => app.undo_arrangement(entry),
        Some(NoticeAct::Redo { by, entry }) => app.redo_arrangement(by, entry),
        None => {}
    }
}

fn drop_hint(ui: &Ui) {
    if ui.ctx().input(|i| i.raw.hovered_files.is_empty()) {
        return;
    }
    let area = ui.ctx().content_rect();
    let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("depot")));
    p.rect_filled(area, 0.0, egui::Color32::from_black_alpha(170));
    p.text(area.center(), Align2::CENTER_CENTER, "Déposez ici les photos ou les dossiers à importer", egui::FontId::proportional(20.0), theme::BRIGHT);
}

fn failed(app: &mut App, ui: &mut Ui) {
    let Status::Failed(e) = &app.status else { return };
    let (code, message) = (e.code, e.message.clone());
    if code == Code::OtherVersion {
        return other_version(app, ui);
    }
    if code == Code::OtherVersionWithEdits {
        return other_version_with_edits(app, ui);
    }
    if code == Code::UpgradeFailed {
        return upgrade_failed(app, ui, &message);
    }
    if code == Code::NewerVersion {
        return newer_version(app, ui);
    }
    CentralPanel::default().show(ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.set_max_width(560.0);
            ui.add_space(ui.available_height() * 0.25);
            let title = match code {
                Code::Damaged => "Le catalogue est abîmé",
                Code::Busy => "Le catalogue est occupé",
                _ => "Le catalogue n’a pas pu être ouvert",
            };
            ui.label(RichText::new(title).heading().color(theme::BRIGHT));
            ui.add_space(6.0);
            ui.label(&message);
            ui.add_space(12.0);
            if code == Code::Damaged {
                ui.label("Vos photos ne sont pas touchées, ni les réglages enregistrés à côté d’elles. Ceux que vous gardiez dans la bibliothèque seulement reviennent avec une sauvegarde. Le catalogue abîmé sera mis de côté, jamais effacé.");
                ui.add_space(12.0);
                if app.safety().backups == 0 {
                    ui.label("Aucune sauvegarde n’a été trouvée.");
                } else if ui.add(primary("Restaurer la dernière sauvegarde")).clicked() {
                    app.recover(RecoverFrom::Latest);
                }
                ui.add_space(6.0);
                if ui.button("Repartir d’un catalogue vide").on_hover_text("Il faudra ajouter à nouveau vos dossiers. Les collections seront perdues, ainsi que les retouches gardées dans la bibliothèque seulement.").clicked() {
                    app.recover(RecoverFrom::Empty);
                }
            }
            ui.add_space(6.0);
            if ui.button("Réessayer").clicked() {
                app.reopen_catalog();
            }
            update::leave_trial(app, ui);
        });
    });
}

fn upgrading(ui: &mut Ui, stage: Stage) {
    CentralPanel::default().show(ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.set_max_width(440.0);
            ui.add_space(ui.available_height() * 0.33);
            ui.label(RichText::new("Mise à niveau de votre bibliothèque").heading().color(theme::BRIGHT));
            ui.add_space(6.0);
            ui.label("L’ancienne est d’abord copiée, puis gardée. Vos photos ne sont pas touchées.");
            ui.add_space(14.0);
            ui.add(egui::ProgressBar::new(stage.fraction()).desired_height(8.0));
            ui.add_space(4.0);
            ui.label(RichText::new(stage.text()).color(theme::FAINT));
        });
    });
}

fn folder_and_quit(app: &App, ui: &mut Ui) {
    ui.add_space(6.0);
    if ui.button("Ouvrir le dossier").clicked() {
        files::reveal(files::plain(&crate::catalog::file(&app.dirs.catalog)), &app.out);
    }
    ui.add_space(6.0);
    if ui.button("Quitter").clicked() {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

fn upgrade_failed(app: &mut App, ui: &mut Ui, detail: &str) {
    CentralPanel::default().show(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.set_max_width(600.0);
                ui.add_space(ui.ctx().content_rect().height() * 0.16);
                ui.label(RichText::new("La bibliothèque n’a pas pu être mise à niveau").heading().color(theme::BRIGHT));
                ui.add_space(6.0);
                ui.label("L’ancienne bibliothèque est intacte et complète, à sa place habituelle :");
                ui.label(RichText::new(files::plain(&crate::catalog::file(&app.dirs.catalog)).display().to_string()).color(theme::BRIGHT));
                ui.add_space(6.0);
                ui.label("Vous pouvez réessayer, ou continuer à l’utiliser avec la version précédente de l’application.");
                ui.add_space(12.0);
                Frame::new().fill(theme::RAISED).corner_radius(5.0).inner_margin(Margin::symmetric(16, 12)).show(ui, |ui| {
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("Détail technique").color(theme::BRIGHT));
                        ui.add(egui::Label::new(detail).wrap());
                        ui.label(RichText::new(format!("Noté aussi dans le fichier {}, dans le même dossier.", migrate::JOURNAL)).small().color(theme::FAINT));
                    });
                });
                ui.add_space(14.0);
                if ui.add(primary("Réessayer")).clicked() {
                    app.reopen_catalog();
                }
                update::leave_trial(app, ui);
                folder_and_quit(app, ui);
            });
        });
    });
}

/// Never deleted, never changed: only a newer application can read it.
fn newer_version(app: &mut App, ui: &mut Ui) {
    CentralPanel::default().show(ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.set_max_width(600.0);
            ui.add_space(ui.available_height() * 0.25);
            ui.label(RichText::new("Cette application est trop ancienne pour votre bibliothèque").heading().color(theme::BRIGHT));
            ui.add_space(6.0);
            ui.label("Une version plus récente de Chambre noire l’a mise à niveau. Mettez l’application à jour pour l’ouvrir\u{a0}: rien n’est perdu, et rien n’a été modifié.");
            ui.add_space(4.0);
            ui.label(RichText::new(format!("Version de cette application : {}", env!("CARGO_PKG_VERSION"))).color(theme::FAINT));
            ui.add_space(12.0);
            if ui.add(primary("Réessayer")).clicked() {
                app.reopen_catalog();
            }
            update::look_for_newer(app, ui);
            folder_and_quit(app, ui);
        });
    });
}

/// Its edits are nowhere else: there is no way to delete it from here.
fn other_version_with_edits(app: &mut App, ui: &mut Ui) {
    CentralPanel::default().show(ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.set_max_width(600.0);
            ui.add_space(ui.available_height() * 0.25);
            ui.label(RichText::new("Le catalogue vient d’une autre version").heading().color(theme::BRIGHT));
            ui.add_space(6.0);
            ui.label("Cette version de Chambre noire ne peut pas le lire. Il est le seul à contenir vos retouches, notes, drapeaux, couleurs et tags : le supprimer les ferait perdre, ce n’est donc pas proposé.");
            ui.add_space(6.0);
            ui.label("Ouvrez-le avec la version qui l’a créé. Dans ses préférences, « Enregistrer les retouches : à côté de chaque photo » permet ensuite de changer de version sans rien perdre.");
            ui.add_space(12.0);
            if ui.add(primary("Ouvrir le dossier")).clicked() {
                files::reveal(files::plain(&crate::catalog::file(&app.dirs.catalog)), &app.out);
            }
            ui.add_space(6.0);
            if ui.button("Réessayer").clicked() {
                app.reopen_catalog();
            }
            ui.add_space(6.0);
            if ui.button("Quitter").clicked() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
    });
}

/// Nothing is converted: the user decides to start again from an empty catalogue.
fn other_version(app: &mut App, ui: &mut Ui) {
    CentralPanel::default().show(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.set_max_width(600.0);
                ui.add_space(ui.ctx().content_rect().height() * 0.08);
                ui.label(RichText::new("Le catalogue vient d’une autre version").heading().color(theme::BRIGHT));
                ui.label("Cette version de Chambre noire ne peut pas le lire. Vous pouvez le supprimer et repartir d’un catalogue vide.");
                ui.add_space(14.0);
                let part = |ui: &mut Ui, title: &str, lines: &[&str]| {
                    Frame::new().fill(theme::RAISED).corner_radius(5.0).inner_margin(Margin::symmetric(16, 12)).show(ui, |ui| {
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(title).color(theme::BRIGHT));
                            lines.iter().for_each(|l| drop(ui.label(format!("• {l}"))));
                        });
                    });
                    ui.add_space(8.0);
                };
                part(ui, "Ce qui sera perdu", &[
                    "la liste de vos dossiers et de vos photos : il faudra les ajouter à nouveau",
                    "les albums, sélections, collections et groupes",
                    "l’historique des actions, qui permet de les annuler",
                    "les réglages proposés par Claude qui attendent encore votre avis",
                    "les vignettes de l’ancienne version : elles seront refaites au fur et à mesure",
                ]);
                part(ui, "Ce qui ne change pas", &[
                    "vos photos",
                    "vos retouches, notes, drapeaux, couleurs et mots-clés, enregistrés dans un petit fichier à côté de chaque photo : ils reviennent quand vous ajoutez à nouveau le dossier",
                    "vos presets et vos préférences",
                    "les sauvegardes de l’ancien catalogue, dans son dossier « sauvegardes » : seule l’ancienne version sait les lire",
                ]);
                ui.add_space(8.0);
                if ui.add(primary("Supprimer l’ancien catalogue et en créer un nouveau")).clicked() {
                    app.replace_other_version();
                }
                ui.add_space(6.0);
                if ui.button("Quitter").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
                ui.add_space(20.0);
            });
        });
    });
}

/// Undo, redo and display choices, above the image.
pub fn image_bar(app: &mut App, ui: &mut Ui) {
    use crate::gui::editor::{Compare, Tool};
    use crate::gui::model::viewport::Zoom;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let ready = app.editor.ready();
        if app.show_panels {
            let on = if app.wide { &mut app.prefs.show_presets } else { &mut app.narrow_presets };
            if icons::button(ui, Icon::Panel, "Presets", *on, "Afficher ou masquer la liste").clicked() {
                *on ^= true;
            }
            ui.add_space(6.0);
        }
        let (undo, redo) = app.editor.session.as_ref().map_or((false, false), |s| (s.can_undo(), s.can_redo()));
        if ui.add_enabled_ui(ready && undo, |ui| icons::button(ui, Icon::Undo, "Annuler", false, &keys("Ctrl+Z"))).inner.clicked() {
            app.undo();
        }
        if ui.add_enabled_ui(ready && redo, |ui| icons::button(ui, Icon::Redo, "Rétablir", false, &keys("Ctrl+Maj+Z"))).inner.clicked() {
            app.redo();
        }
        ui.add_space(8.0);
        let e = &mut app.editor;
        if let Some(p) = e.placement.filter(|_| ready) {
            let fit = e.viewport.zoom == Zoom::Fit;
            if ui.selectable_label(fit, "Ajuster").on_hover_text("Toute la photo (Z)").clicked() {
                e.viewport.zoom = Zoom::Fit;
            }
            let full = !fit && (p.zoom() - 1.0).abs() < 1e-3;
            if ui.selectable_label(full, "100\u{a0}%").on_hover_text("Un pixel de la photo par pixel de l’écran (Z, ou double-clic)").clicked() {
                e.viewport.zoom_at(&p, p.area.center(), 1.0);
            }
            if !full {
                ui.label(RichText::new(format!("{:.0}\u{a0}%", p.zoom() * 100.0)).color(theme::FAINT));
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let e = &mut app.editor;
            if ui.selectable_label(e.clipping, "Écrêtage").on_hover_text("Montrer les zones brûlées en rouge et bouchées en bleu (J)").clicked() {
                e.clipping ^= true;
            }
            ui.add_enabled_ui(e.tool != Tool::Crop, |ui| {
                if icons::button(ui, Icon::Compare, "Comparer", e.compare == Compare::Split, "Avant et après, côte à côte (C)").clicked() {
                    e.compare = if e.compare == Compare::Split { Compare::Off } else { Compare::Split };
                }
                if ui.selectable_label(e.compare == Compare::Before, "Avant").on_hover_text("Photo avant les retouches (A)").clicked() {
                    e.compare = if e.compare == Compare::Before { Compare::Off } else { Compare::Before };
                }
            });
        });
    });
}
