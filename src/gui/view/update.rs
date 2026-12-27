//! Updates: a line under the tabs, a part of the preferences, the question before going back.
use super::theme;
use super::widgets::primary;
use crate::gui::app::App;
use crate::gui::model::update::Stage;
use crate::update::install::{Place, Previous};
use crate::update::{Kind, RELEASES};
use eframe::egui::{self, Align, Frame, Layout, Margin, Panel, RichText, ScrollArea, Ui, vec2};

const LINE: Margin = Margin { left: 14, right: 10, top: 5, bottom: 5 };

fn megabytes(n: u64) -> String {
    format!("{:.0}", n as f64 / 1e6)
}

fn releases(ui: &mut Ui) {
    if ui.button("Page des versions").on_hover_text(RELEASES).clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(RELEASES));
    }
}

/// Only there when there is something to say.
pub fn banner(app: &mut App, ui: &mut Ui) {
    if app.updates.stage == Stage::Idle && (app.updates.news().is_none() || !app.prefs.updates) {
        return;
    }
    Panel::top("mise-a-jour").frame(Frame::new().fill(theme::RAISED).inner_margin(LINE)).show(ui, |ui| line(app, ui));
}

fn line(app: &mut App, ui: &mut Ui) {
    let offer = app.updates.memory.offer.clone();
    let version = offer.as_ref().map(|o| o.version.to_string()).unwrap_or_default();
    // Buttons on the right, the text in what is left.
    let row = |ui: &mut Ui, buttons: &mut dyn FnMut(&mut Ui), text: &mut dyn FnMut(&mut Ui)| {
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 26.0), Layout::right_to_left(Align::Center), |ui| {
            buttons(ui);
            ui.with_layout(Layout::left_to_right(Align::Center), text);
        });
    };
    let bright = |t: String| egui::Label::new(RichText::new(t).color(theme::BRIGHT)).truncate();
    match app.updates.stage.clone() {
        Stage::Idle => {
            let Some(o) = offer else { return };
            let explanation = app.updates.place().and_then(|p| p.explanation());
            let first = o.notes.lines().next().unwrap_or("").to_owned();
            let open = app.updates.notes;
            row(
                ui,
                &mut |ui| {
                    if ui.button("Plus tard").on_hover_text("Reparler de cette version demain").clicked() {
                        app.postpone_update(false);
                    }
                    if ui.button("Ignorer").on_hover_text("Ne plus proposer cette version. Elle reste dans les préférences.").clicked() {
                        app.postpone_update(true);
                    }
                    if explanation.is_some() || o.archive.is_none() {
                        releases(ui);
                    } else if ui.add(primary("Installer et redémarrer")).clicked() {
                        app.install_update();
                    }
                    if !o.notes.is_empty() && ui.selectable_label(open, "Nouveautés").clicked() {
                        app.updates.notes ^= true;
                    }
                },
                &mut |ui| {
                    ui.add(bright(format!("Chambre noire {version} est disponible.")));
                    if !open {
                        ui.add(egui::Label::new(RichText::new(&first).color(theme::FAINT)).truncate());
                    }
                },
            );
            if open {
                let height = ui.ctx().content_rect().height() * 0.3;
                ScrollArea::vertical().max_height(height).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(egui::Label::new(&o.notes).wrap());
                });
            }
            let missing = o.archive.is_none().then_some("Cette version n’est pas proposée pour cet ordinateur.");
            if let Some(why) = explanation.or(missing) {
                ui.add(egui::Label::new(RichText::new(why).small().color(theme::FAINT)).wrap());
            }
        }
        Stage::Downloading(done, total) => row(
            ui,
            &mut |ui| {
                if ui.button("Annuler").on_hover_text("Arrêter le téléchargement").clicked() {
                    app.cancel_update();
                }
                let text = match total {
                    0 => "Préparation…".to_owned(),
                    // Unpacking and checking follow.
                    t if done >= t => "Vérification…".to_owned(),
                    t => format!("{} / {} Mo", megabytes(done), megabytes(t)),
                };
                ui.add(egui::ProgressBar::new(done as f32 / total.max(1) as f32).desired_width(200.0).desired_height(18.0).fill(egui::Color32::from_gray(96)).text(text));
            },
            &mut |ui| drop(ui.add(bright(format!("Téléchargement de la version {version}. Vous pouvez continuer à travailler.")))),
        ),
        Stage::Ready => row(
            ui,
            &mut |ui| {
                if ui.button("Plus tard").clicked() {
                    app.cancel_update();
                    app.postpone_update(false);
                }
                let free = app.can_restart();
                let r = ui.add_enabled(free, primary("Redémarrer")).on_disabled_hover_text("Un travail est en cours : attendez qu’il soit terminé.");
                if r.clicked() {
                    app.restart_for_update();
                }
            },
            &mut |ui| drop(ui.add(bright(format!("La version {version} est prête. Redémarrez Chambre noire pour l’installer.")))),
        ),
        Stage::Failed(f) => {
            let color = if f.kind == Kind::Busy { theme::BRIGHT } else { theme::ERROR };
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    if ui.button("Fermer").clicked() {
                        app.cancel_update();
                    }
                    if f.kind == Kind::ByHand || f.kind == Kind::Refused {
                        releases(ui);
                    }
                    if f.kind != Kind::ByHand && ui.add(primary("Réessayer")).clicked() {
                        app.install_update();
                    }
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.add_space(3.0);
                        ui.add(egui::Label::new(RichText::new(&f.message).color(color)).wrap())
                    });
                });
            });
        }
        Stage::Restarting => row(ui, &mut |_| {}, &mut |ui| {
            ui.spinner();
            ui.add(bright("Vos dernières retouches sont enregistrées, puis Chambre noire redémarre…".into()));
        }),
    }
}

/// Part of the preferences. Returns the version to go back to, when it is asked for.
pub fn preferences(app: &mut App, ui: &mut Ui) -> Option<Previous> {
    let mut back = None;
    let faint = |ui: &mut Ui, text: &str| drop(ui.add(egui::Label::new(RichText::new(text).small().color(theme::FAINT)).wrap()));
    ui.vertical(|ui| {
        ui.set_width(350.0);
        ui.checkbox(&mut app.prefs.updates, "Chercher une nouvelle version au démarrage");
        faint(ui, "Une fois par jour au plus. GitHub voit l’adresse Internet de la demande, comme pour tout téléchargement, mais rien de vos photos ni de vos réglages. Rien n’est installé sans votre clic.");
        if let Some(p) = &app.updates.problem {
            ui.add(egui::Label::new(RichText::new(p).color(theme::ERROR)).wrap());
        }
        if app.updates.checking {
            ui.label("Vérification…");
        } else if !app.updates.memory.result.is_empty() {
            ui.add(egui::Label::new(&app.updates.memory.result).wrap());
        }
        let explanation = app.updates.place().and_then(|p| p.explanation());
        let offer = app.updates.memory.offer.clone();
        ui.horizontal(|ui| {
            let free = !app.updates.checking && app.updates.setup.is_some() && !app.updates.is_working();
            if ui.add_enabled(free, egui::Button::new("Vérifier maintenant")).clicked() {
                app.check_updates(true);
            }
            releases(ui);
        });
        if let Some(o) = &offer {
            if explanation.is_none() && o.archive.is_some() {
                if ui.add_enabled(!app.updates.is_working(), primary("Installer et redémarrer")).clicked() {
                    app.install_update();
                }
            } else if o.archive.is_none() {
                faint(ui, "Cette version n’est pas proposée pour cet ordinateur.");
            }
        }
        if let Some(why) = explanation {
            faint(ui, why);
        }
        if let Some(p) = app.updates.previous() {
            ui.add_space(4.0);
            if ui.button(format!("Revenir à la version {}…", p.version)).clicked() {
                back = Some(p);
            }
            faint(ui, "La version utilisée avant la dernière mise à jour est gardée à côté de celle-ci.");
        }
    });
    back
}

/// Before going back. True to do it, then true to close the question.
pub fn go_back(app: &mut App, ui: &mut Ui, p: &Previous) -> bool {
    let older = p.catalog_version.filter(|v| *v < crate::catalog::VERSION);
    let kept = older.and_then(|v| app.safety().kept.iter().find(|k| k.version == v).cloned());
    let mut lines = vec![format!("Chambre noire se ferme, puis la version {} s’ouvre. Vos photos ne sont pas touchées.", p.version)];
    match (&older, &kept) {
        (None, _) => lines.push("Votre bibliothèque ne change pas : retouches, notes, tags et collections restent comme ils sont.".into()),
        (_, Some(k)) => {
            lines.push(format!("Cette version ne sait pas lire votre bibliothèque actuelle : celle du {} revient avec elle. Ce que vous avez fait depuis n’y est pas : imports, collections, retouches, notes et tags.", k.date));
            lines.push("La bibliothèque actuelle n’est pas effacée : elle est mise de côté, dans le dossier des versions.".into());
        }
        _ => lines.push("Impossible : cette version ne sait pas lire votre bibliothèque actuelle, et la copie qui allait avec elle n’est plus là.".into()),
    }
    for l in lines {
        ui.add(egui::Label::new(l).wrap());
        ui.add_space(4.0);
    }
    let possible = older.is_none() || kept.is_some();
    let mut close = false;
    super::widgets::footer(ui, |ui| {
        let r = ui.add_enabled(possible && app.can_restart(), primary("Revenir et redémarrer"));
        if r.on_disabled_hover_text(if possible { "Un travail est en cours : attendez qu’il soit terminé." } else { "La copie de la bibliothèque manque." }).clicked() {
            app.go_back(p);
            close = true;
        }
        close |= ui.button("Annuler").clicked();
    });
    close
}

/// The library cannot be opened: where a newer application may be the answer.
pub fn look_for_newer(app: &mut App, ui: &mut Ui) {
    if app.updates.setup.is_none() {
        return;
    }
    ui.add_space(6.0);
    let here = matches!(app.updates.place(), Some(Place::Here(_)));
    match app.updates.stage.clone() {
        Stage::Idle if here && app.updates.memory.offer.as_ref().is_some_and(|o| o.archive.is_some()) => {
            let v = app.updates.memory.offer.as_ref().unwrap().version;
            if ui.button(format!("Installer la version {v} et redémarrer")).clicked() {
                app.install_update();
            }
        }
        Stage::Idle if app.updates.checking => drop(ui.label("Vérification…")),
        Stage::Idle => {
            if ui.button("Chercher une nouvelle version").clicked() {
                app.check_updates(true);
            }
            if !app.updates.memory.result.is_empty() {
                ui.label(RichText::new(&app.updates.memory.result).small().color(theme::FAINT));
            }
            if !here && app.updates.memory.offer.is_some() {
                releases(ui);
            }
        }
        _ => line(app, ui),
    }
}

/// The library cannot be opened by a version just installed.
pub fn leave_trial(app: &App, ui: &mut Ui) {
    if app.updates.trial.is_none() {
        return;
    }
    ui.add_space(6.0);
    if ui.button("Revenir à la version précédente").on_hover_text("Cette version vient d’être installée. La précédente reprend sa place et s’ouvre.").clicked() {
        // Closing without a word that it works is what brings it back.
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
    }
}
