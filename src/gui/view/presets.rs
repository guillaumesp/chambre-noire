//! Presets, on the left.
use super::dialogs::Dialog;
use super::icons::{self, Icon};
use super::theme;
use crate::gui::app::App;
use crate::gui::work::files::Purpose;
use eframe::egui::{self, Align, Button, Frame, Layout, Margin, Panel, RichText, ScrollArea, Ui};

pub fn show(app: &mut App, ui: &mut Ui, frame: &eframe::Frame) {
    let side = Frame::new().fill(theme::PANEL).inner_margin(Margin::symmetric(10, 8));
    let (mut hovered, mut apply, mut delete) = (None, None, None);
    Panel::left("presets").resizable(false).exact_size(theme::LEFT).frame(side).show(ui, |ui| {
        let ready = app.editor.ready();
        Panel::bottom("presets-actions").frame(Frame::new().inner_margin(Margin { top: 8, ..Default::default() })).show(ui, |ui| {
            ui.with_layout(Layout::top_down_justified(Align::Center), |ui| {
                if ui.add_enabled(ready, Button::new("Enregistrer un preset…")).on_hover_text("Garder les réglages de cette photo").clicked() {
                    app.dialog(Dialog::SavePreset { name: String::new(), wb: false, masks: false });
                }
                if ui.button("Importer de Lightroom…").on_hover_text("Fichiers .xmp").clicked() {
                    app.pick(Purpose::ImportPresets, Some(frame));
                }
            });
        });
        ScrollArea::vertical().id_salt("presets").auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for own in [false, true] {
                let title = if own { "Mes presets" } else { "Presets" };
                ui.add_space(if own { 12.0 } else { 0.0 });
                ui.label(RichText::new(title).color(theme::FAINT));
                let mut any = false;
                for (i, item) in app.presets.items.iter().enumerate().filter(|i| i.1.file.is_some() == own) {
                    any = true;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let w = ui.available_width() - if own { 28.0 } else { 0.0 };
                        let b = Button::new((item.preset.name.as_str(), egui::Atom::grow())).truncate().frame_when_inactive(false);
                        let r = ui.add_enabled(ready, b.min_size(egui::vec2(w, 26.0)));
                        if r.hovered() || r.has_focus() {
                            hovered = Some(i);
                        }
                        if r.clicked() {
                            apply = Some(i);
                        }
                        if own && icons::button(ui, Icon::Trash, &format!("Supprimer {}", item.preset.name), false, "").clicked() {
                            delete = Some(i);
                        }
                    });
                }
                if own && !any {
                    ui.label("Aucun pour l’instant.");
                }
            }
        });
    });
    // The image shows the preset under the pointer; a click applies it.
    let current = app.editor.session.as_ref().map(|s| s.edit.clone());
    app.editor.hovered = hovered.zip(current).map(|(i, e)| app.presets.items[i].preset.apply(&e));
    if let Some(i) = apply {
        let p = app.presets.items[i].preset.clone();
        app.apply_preset(&p);
    }
    if let Some(i) = delete
        && let Some(file) = app.presets.items[i].file.clone()
    {
        app.dialog(Dialog::DeletePreset { name: app.presets.items[i].preset.name.clone(), file });
    }
}
