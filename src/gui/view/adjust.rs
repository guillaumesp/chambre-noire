//! Adjustment panel, on the right.
use super::icons::{self, Icon};
use super::widgets::{Param, Rail, choices, group, mark, number, oklch, wheel};
use super::{crop, curve, histogram, masks, theme};
use crate::color::{TEMP_MAX, TEMP_MIN};
use crate::core::Id;
use crate::gui::app::App;
use crate::gui::editor::Tool;
use crate::gui::model::keys::keys;
use crate::gui::model::session::{Page, Paste, Section, cropped};
use crate::params::{BAND_HUES, BAND_NAMES, Edit, Look, Tone, WhiteBalance};
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Frame, Layout, Margin, Panel, Rect, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2,
};

pub const LOOKS: [(Look, &str); 3] = [(Look::Camera, "Proche du JPEG"), (Look::Neutral, "Neutre"), (Look::Linear, "Linéaire")];

const LIGHTS: [(&str, f32); 6] =
    [("Lumière du jour", 5500.0), ("Nuageux", 6500.0), ("Ombre", 7500.0), ("Tungstène", 2850.0), ("Fluorescent", 3800.0), ("Flash", 5900.0)];

pub fn show(app: &mut App, ui: &mut Ui) {
    let frame = Frame::new().fill(theme::PANEL).inner_margin(Margin { left: 10, right: 10, top: 8, bottom: 0 });
    Panel::right("reglages").resizable(false).exact_size(theme::RIGHT).frame(frame).show(ui, |ui| {
        histogram::show(app, ui);
        ui.add_space(2.0);
        tools(app, ui);
        let bottom = Frame::new().inner_margin(Margin::symmetric(0, 7));
        Panel::bottom("actions").frame(bottom).show(ui, |ui| actions(app, ui));
        let ready = app.editor.ready();
        ui.add_enabled_ui(ready, |ui| {
            if app.editor.session.is_none() {
                return;
            }
            let photo = app.editor.photo.as_ref().map(|p| p.id);
            if app.editor.tool == Tool::Crop {
                return scrolled(ui, "recadrage", photo, |ui| crop::panel(app, ui));
            }
            masks::zones(app, ui);
            tabs(app, ui);
            if app.editor.automatic {
                Frame::new().fill(theme::RAISED).corner_radius(4.0).inner_margin(8.0).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label("Réglages posés automatiquement. Votre première modification les fera vôtres.");
                });
            }
            let zone = app.editor.zone();
            // Each tab keeps its own scroll position.
            scrolled(ui, (zone.is_some(), app.editor.page), photo, |ui| match zone {
                Some(i) => masks::settings(app, ui, i),
                None => sections(app, ui),
            });
        });
    });
}

/// The scroll position is kept from a photo to another, but the controls are others: a slider
/// still held when the photo changes must not go on with the settings of the next one.
fn scrolled(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, photo: Option<Id>, body: impl FnOnce(&mut Ui)) {
    ScrollArea::vertical().id_salt(("reglages", id)).auto_shrink(false).show(ui, |ui| {
        // A sliver on the right for the scroll bar, which would cover the numbers.
        Frame::new().inner_margin(Margin { right: 8, ..Default::default() }).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.push_id(photo, body);
        });
    });
}

fn tools(app: &mut App, ui: &mut Ui) {
    let is_cropped = app.editor.session.as_ref().is_some_and(|s| cropped(&s.edit.geometry));
    let cropping = app.editor.tool == Tool::Crop;
    ui.add_enabled_ui(app.editor.ready(), |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let w = (ui.available_width() - 4.0) / 2.0;
            for (crop, icon, name, hint, used) in [
                (false, Icon::Adjust, "Régler", "Lumière, couleur et détail de la photo ou d’un masque", false),
                (true, Icon::Crop, "Recadrer", "Cadre, proportions, redressement (R)", is_cropped),
            ] {
                let on = crop == cropping;
                let (rect, r) = ui.allocate_exact_size(vec2(w, 30.0), Sense::click());
                r.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), on, name));
                let v = ui.style().interact_selectable(&r, on);
                let color = v.text_color();
                ui.painter().rect(rect, 4.0, v.weak_bg_fill, if r.has_focus() { v.bg_stroke } else { Stroke::NONE }, StrokeKind::Inside);
                let text = ui.painter().layout_no_wrap(name.into(), FontId::proportional(13.5), color);
                let c = rect.center();
                let left = c.x - (text.size().x + 24.0) * 0.5;
                icons::paint(ui.painter(), Rect::from_center_size(pos2(left + 8.0, c.y), vec2(16.0, 16.0)), icon, color);
                ui.painter().galley(pos2(left + 24.0, c.y - text.size().y * 0.5), text, color);
                if on {
                    ui.painter().hline(rect.left() + 6.0..=rect.right() - 6.0, rect.bottom() - 1.0, Stroke::new(2.0, theme::LAMP));
                }
                if used {
                    mark(ui, pos2(rect.right() - 12.0, c.y));
                }
                if r.on_hover_text(hint).clicked() && !on {
                    app.editor.set_tool(if crop { Tool::Crop } else { Tool::None });
                }
            }
        });
    });
}

/// Families of settings, for the photo as for the masks.
fn tabs(app: &mut App, ui: &mut Ui) {
    let start = app.editor.start();
    let Some(s) = &app.editor.session else { return };
    let mask = app.editor.zone().and_then(|i| s.edit.masks.get(i));
    let changed = Page::ALL.map(|p| mask.map_or_else(|| p.modified(&s.edit, &start), |m| p.modified_mask(m)));
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
    ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, theme::LINE));
    let w = rect.width() / 3.0;
    for (i, (page, name)) in Page::ALL.into_iter().zip(["Lumière", "Couleur", "Détail"]).enumerate() {
        let on = app.editor.page == page;
        let r = Rect::from_min_size(pos2(rect.left() + w * i as f32, rect.top()), vec2(w, rect.height()));
        let r = ui.interact(r, ui.scope_id().with(("onglet", i)), Sense::click());
        r.widget_info(|| WidgetInfo::selected(Role::Tab, ui.is_enabled(), on, name));
        let color = if on || r.hovered() || r.has_focus() { theme::BRIGHT } else { theme::FAINT };
        let text = ui.painter().text(r.rect.center(), Align2::CENTER_CENTER, name, FontId::proportional(14.5), color);
        if changed[i] {
            mark(ui, pos2(text.right() + 9.0, text.center().y));
        }
        if on || r.has_focus() {
            let line = if on { theme::LAMP } else { theme::FAINT };
            ui.painter().hline(r.rect.x_range(), rect.bottom() - 1.0, Stroke::new(2.0, line));
        }
        if r.clicked() {
            app.editor.page = page;
        }
    }
}

/// What a paste brings along.
pub fn paste_options(ui: &mut Ui, p: &mut Paste) {
    ui.label(RichText::new("Coller aussi").color(theme::FAINT));
    ui.checkbox(&mut p.white_balance, "Balance des blancs");
    ui.checkbox(&mut p.geometry, "Recadrage");
    ui.checkbox(&mut p.lens, "Corrections optiques");
    ui.checkbox(&mut p.masks, "Masques");
}

fn actions(app: &mut App, ui: &mut Ui) {
    ui.horizontal(|ui| {
        // Four buttons on one line.
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.spacing_mut().button_padding.x = 7.0;
        let ready = app.editor.ready();
        ui.add_enabled_ui(ready, |ui| {
            if ui.button("Copier").on_hover_text(keys("Copier les réglages (Ctrl+C)")).clicked() {
                app.copy(ui.ctx());
            }
            let can = app.clipboard.is_some();
            ui.add_enabled_ui(can, |ui| {
                if ui.button("Coller").on_hover_text(keys("Coller les réglages (Ctrl+V)")).on_disabled_hover_text("Copiez d’abord des réglages").clicked() {
                    app.paste();
                }
            });
            let options = ui.menu_button("…", |ui| paste_options(ui, &mut app.paste));
            options.response.accessible_name("Options").on_hover_text("Options : ce que « Coller » emporte");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let Some(s) = &app.editor.session else { return };
                let button = |ui: &mut Ui, on: bool, name: &str, hint: &str| ui.add_enabled(on, egui::Button::new(name)).on_hover_text(hint).clicked();
                if app.editor.tool == Tool::Crop {
                    if button(ui, cropped(&s.edit.geometry), "Annuler le cadre", "Revenir au cadre d’origine, sans rotation ni redressement") {
                        app.reset_crop();
                    }
                } else if let Some((i, m)) = app.editor.zone().and_then(|i| Some((i, s.edit.masks.get(i)?))) {
                    let changed = Page::ALL.iter().any(|p| p.modified_mask(m));
                    if button(ui, changed, "Remettre à zéro", "Tous les réglages de ce masque ; sa forme est gardée") {
                        app.reset_mask(i, &Page::ALL);
                    }
                } else {
                    let edited = s.recorded().saved || s.pending();
                    if button(ui, edited, "Tout remettre à zéro", &keys("Revenir à la photo sans retouche, masques et cadre compris (Ctrl+Maj+R)")) {
                        app.reset();
                    }
                }
            });
        });
    });
}

fn sections(app: &mut App, ui: &mut Ui) {
    let (start, page) = (app.editor.start(), app.editor.page);
    let Some(session) = &app.editor.session else { return };
    let mut e = session.edit.clone();
    let mut reset = None;
    let mut section = |ui: &mut Ui, s: Section, e: &mut Edit| {
        let name = match s {
            Section::Look => "Rendu de départ",
            Section::Light => "Lumière",
            Section::Curves => "Courbe",
            Section::WhiteBalance => "Balance des blancs",
            Section::Intensity => "Intensité",
            Section::Colors => "Par couleur",
            Section::Grading => "Virage",
            Section::Relief => "Relief",
            Section::Detail => "Netteté",
            Section::Noise => "Bruit",
            Section::Lens => "Optique",
        };
        let changed = s.modified(e, &start);
        let body = |ui: &mut Ui| match s {
            Section::Look => drop(choices(ui, &mut e.look, &LOOKS)),
            Section::Light => light(ui, &mut e.tone, ""),
            Section::Curves => curve::show(app, ui, e),
            Section::WhiteBalance => white_balance(app, ui, e),
            Section::Intensity => {
                Param::new("Vibrance").hint("Renforce surtout les couleurs ternes").show(ui, &mut e.vibrance);
                Param::new("Saturation").show(ui, &mut e.tone.saturation);
            }
            Section::Colors => bands(app, ui, e),
            Section::Grading => grading(app, ui, e),
            Section::Relief => texture(ui, &mut e.tone, ""),
            Section::Detail => drop(Param::new("Netteté").range(0.0..=100.0).hint("À juger à 100 %").show(ui, &mut e.sharpen)),
            Section::Noise => {
                Param::new("Luminance").full_name("Bruit de luminance").range(0.0..=100.0).hint("Lisse le grain. À juger à 100 %").show(ui, &mut e.noise_luma);
                Param::new("Couleur").full_name("Bruit de couleur").range(0.0..=100.0).hint("Retire les taches de couleur").show(ui, &mut e.noise_color);
            }
            Section::Lens => lens(app, ui, e),
        };
        if group(ui, name, changed, body) {
            reset = Some(s);
        }
    };
    page.sections().iter().for_each(|s| section(ui, *s, &mut e));

    if let Some(s) = &mut app.editor.session {
        s.edit = e;
    }
    if let Some(s) = reset {
        app.reset_section(s);
    }
}

/// Also used by the masks; `of` completes the names of the controls.
pub fn light(ui: &mut Ui, t: &mut Tone, of: &str) {
    let p = |name| Param::new(name).full_name(format!("{name}{of}"));
    p("Exposition").range(-5.0..=5.0).decimals(2).hint("En IL").show(ui, &mut t.exposure);
    p("Contraste").show(ui, &mut t.contrast);
    p("Hautes lum.").full_name(format!("Hautes lumières{of}")).hint("Hautes lumières : récupère ou éclaircit les zones claires").show(ui, &mut t.highlights);
    p("Ombres").show(ui, &mut t.shadows);
    p("Blancs").show(ui, &mut t.whites);
    p("Noirs").show(ui, &mut t.blacks);
}

pub fn texture(ui: &mut Ui, t: &mut Tone, of: &str) {
    let p = |name| Param::new(name).full_name(format!("{name}{of}"));
    p("Texture").hint("Détails fins : pelage, plumes, peau").show(ui, &mut t.texture);
    p("Clarté").hint("Contraste local").show(ui, &mut t.clarity);
}

pub const COLD_WARM: [Color32; 3] = [Color32::from_rgb(72, 110, 190), Color32::from_gray(150), Color32::from_rgb(214, 168, 70)];
pub const GREEN_MAGENTA: [Color32; 3] = [Color32::from_rgb(84, 150, 84), Color32::from_gray(150), Color32::from_rgb(180, 84, 170)];

fn white_balance(app: &mut App, ui: &mut Ui, e: &mut Edit) {
    let Some(src) = &app.editor.src else { return };
    let shot = src.color.as_shot();
    let shot = ((shot.0 / 10.0).round() * 10.0, shot.1.round());
    ui.horizontal(|ui| {
        let on = app.editor.tool == Tool::Eyedropper;
        if icons::button(ui, Icon::Eyedropper, "Pipette", on, "Cliquez sur une zone qui devrait être grise (W)").clicked() {
            app.editor.set_tool(Tool::Eyedropper);
        }
        let name = match e.wb {
            WhiteBalance::AsShot => "Telle que prise",
            WhiteBalance::Custom { temp, tint: 0.0 } => LIGHTS.iter().find(|l| l.1 == temp).map_or("Personnalisée", |l| l.0),
            _ => "Personnalisée",
        };
        let c = egui::ComboBox::from_id_salt("blancs").selected_text(name).width(ui.available_width() - 8.0).show_ui(ui, |ui| {
            ui.selectable_value(&mut e.wb, WhiteBalance::AsShot, "Telle que prise");
            for (name, temp) in LIGHTS {
                ui.selectable_value(&mut e.wb, WhiteBalance::Custom { temp, tint: 0.0 }, name);
            }
        });
        c.response.accessible_name("Type d’éclairage");
    });
    let (mut temp, mut tint) = match e.wb {
        WhiteBalance::AsShot => shot,
        WhiteBalance::Custom { temp, tint } => (temp, tint),
    };
    let a = Param::new("Température").range(TEMP_MIN..=TEMP_MAX).log().default(shot.0).suffix(" K").rail(Rail::Colors(&COLD_WARM)).show(ui, &mut temp);
    let b = Param::new("Teinte").full_name("Teinte des blancs").range(-150.0..=150.0).default(shot.1).rail(Rail::Colors(&GREEN_MAGENTA)).show(ui, &mut tint);
    if a || b {
        e.wb = if (temp, tint) == shot { WhiteBalance::AsShot } else { WhiteBalance::Custom { temp, tint } };
    }
}

/// Three wheels, and the sliders of the one used last.
fn grading(app: &mut App, ui: &mut Ui, e: &mut Edit) {
    let names = ["Ombres", "Tons moyens", "Hautes lumières"];
    let current = &mut app.editor.wheel;
    let w = (ui.available_width() - 16.0) / 3.0;
    ui.horizontal_top(|ui| {
        for (i, (g, name)) in e.grading.iter_mut().zip(names).enumerate() {
            ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Center), |ui| {
                ui.set_width(w);
                ui.spacing_mut().button_padding.x = 3.0;
                let r = ui.selectable_label(*current == i, RichText::new(name).small());
                if r.clicked() | wheel(ui, name, g, w.min(80.0)) {
                    *current = i;
                }
            });
        }
    });
    let (g, name) = (&mut e.grading[*current], names[*current]);
    let hues: Vec<Color32> = (0..=24).map(|i| oklch(0.65, 0.11, i as f32 * 15.0)).collect();
    Param::new("Teinte").full_name(format!("Teinte {name}")).range(0.0..=360.0).suffix("°").rail(Rail::Colors(&hues)).show(ui, &mut g.hue);
    Param::new("Intensité").full_name(format!("Intensité {name}")).range(0.0..=100.0).show(ui, &mut g.amount);
}

fn bands(app: &mut App, ui: &mut Ui, e: &mut Edit) {
    let i = &mut app.editor.band;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let w = (ui.available_width() - 7.0 * 4.0) / 8.0;
        for (k, name) in BAND_NAMES.iter().enumerate() {
            let (rect, r) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
            r.widget_info(|| WidgetInfo::selected(Role::Button, true, *i == k, *name));
            let swatch = rect.shrink2(vec2(2.0, 4.0));
            ui.painter().rect_filled(swatch, 3.0, oklch(0.62, 0.12, BAND_HUES[k]));
            let stroke = match () {
                _ if *i == k => Stroke::new(2.0, theme::BRIGHT),
                _ if r.has_focus() => Stroke::new(1.0, theme::LAMP),
                _ if r.hovered() => Stroke::new(1.0, theme::TEXT),
                _ => Stroke::NONE,
            };
            ui.painter().rect_stroke(swatch.expand(2.0), 4.0, stroke, StrokeKind::Inside);
            if e.bands[k] != Default::default() {
                ui.painter().circle_filled(egui::pos2(rect.center().x, rect.bottom() + 2.0), 2.5, theme::LAMP);
            }
            if r.on_hover_text(*name).clicked() {
                *i = k;
            }
        }
    });
    ui.add_space(6.0);
    let (k, name) = (*i, BAND_NAMES[*i]);
    ui.label(RichText::new(name).color(theme::BRIGHT));
    let b = &mut e.bands[k];
    let h = BAND_HUES[k];
    let hues: Vec<Color32> = (-3..=3).map(|d| oklch(0.65, 0.12, h + d as f32 * 12.0)).collect();
    let sats: Vec<Color32> = (0..=4).map(|d| oklch(0.62, d as f32 * 0.04, h)).collect();
    let lums: Vec<Color32> = (0..=4).map(|d| oklch(0.32 + d as f32 * 0.13, 0.1, h)).collect();
    Param::new("Teinte").full_name(format!("Teinte {name}")).rail(Rail::Colors(&hues)).show(ui, &mut b.hue);
    Param::new("Saturation").full_name(format!("Saturation {name}")).rail(Rail::Colors(&sats)).show(ui, &mut b.sat);
    Param::new("Luminance").full_name(format!("Luminance {name}")).rail(Rail::Colors(&lums)).show(ui, &mut b.lum);
}

fn lens(app: &mut App, ui: &mut Ui, e: &mut Edit) {
    let Some(src) = &app.editor.src else { return };
    if !src.info.lens.is_empty() {
        ui.label(RichText::new(&src.info.lens).color(theme::FAINT));
    }
    let profile = src.lens.as_ref();
    let mut check = |on: &mut bool, name: &str, there: bool| {
        let r = ui.add_enabled(there, egui::Checkbox::new(on, name));
        r.on_disabled_hover_text("Le fichier ne contient pas cette correction");
    };
    check(&mut e.lens.distortion, "Distorsion", profile.is_some_and(|p| p.distortion.is_some()));
    check(&mut e.lens.vignetting, "Vignettage", profile.is_some_and(|p| p.vignetting.is_some()));
    check(&mut e.lens.chromatic, "Aberration chromatique", profile.is_some_and(|p| p.chromatic.is_some()));
    if profile.is_none() {
        ui.label(RichText::new("Aucune correction d’objectif dans ce fichier.").color(theme::FAINT));
    }
}

/// Value and unit for the crop panel.
pub fn degrees(v: f32) -> String {
    format!("{}°", number(v as f64, 1, true))
}
