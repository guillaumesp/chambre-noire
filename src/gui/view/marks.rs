//! Right side of the library tab: flag, rating, colour, tags and information of the
//! selected photos.
use super::icons::{self, Icon};
use super::theme;
use crate::catalog::fold;
use crate::collections::path;
use crate::core::{Id, Photo, Request};
use crate::gui::app::App;
use crate::gui::model::library::{FlagKind, LABELS, Mark, Summary};
use crate::gui::view::top::shot_line;
use crate::gui::work::catalog::Purpose;
use crate::sidecar::Label;
use eframe::egui::{self, Button, Color32, Grid, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, WidgetInfo, vec2};

pub fn color(l: Label) -> Color32 {
    match l {
        Label::None => theme::FAINT,
        Label::Red => Color32::from_rgb(0xc8, 0x58, 0x4e),
        Label::Yellow => Color32::from_rgb(0xc9, 0xa9, 0x3a),
        Label::Green => Color32::from_rgb(0x5f, 0x9e, 0x57),
        Label::Blue => Color32::from_rgb(0x54, 0x83, 0xc4),
        Label::Purple => Color32::from_rgb(0x92, 0x70, 0xc0),
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let s = app.library.summary().clone();
    // Its own place: under the pointer, it covered the end of the buttons.
    ui.spacing_mut().scroll.floating_allocated_width = 12.0;
    ScrollArea::vertical().id_salt("classement").auto_shrink(false).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let one = (s.photos.len() == 1).then(|| app.library.photo(s.photos[0]).cloned()).flatten();
        let title = match (&one, s.photos.len()) {
            (_, 0) => {
                ui.label("Sélectionnez une ou plusieurs photos pour les classer et voir leurs informations.");
                return;
            }
            (Some(p), _) => p.name.clone(),
            (None, n) => format!("{n} photos"),
        };
        ui.add(egui::Label::new(RichText::new(title).size(15.0).color(theme::BRIGHT)).truncate());
        let mut asked = None;
        flags(ui, &s, &mut asked);
        rating(ui, &s, &mut asked);
        label(ui, &s, &mut asked);
        tags(app, ui, &s, &mut asked);
        if let Some(m) = asked {
            app.mark(s.photos.clone(), m);
        }
        ui.add_space(8.0);
        ui.separator();
        match &one {
            Some(p) => information(app, ui, p),
            None => common(app, ui, &s.photos),
        }
    });
}

fn heading(ui: &mut Ui, name: &str, mixed: bool) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(name).color(theme::FAINT));
        if mixed {
            ui.label(RichText::new("valeurs différentes").small().color(theme::FAINT));
        }
    });
}

fn flags(ui: &mut Ui, s: &Summary, asked: &mut Option<Mark>) {
    heading(ui, "Drapeau", s.flag.is_none());
    let all = [(FlagKind::Picked, Icon::Flag, "Retenue", "P"), (FlagKind::None, Icon::NoFlag, "Sans", "U"), (FlagKind::Rejected, Icon::Cross, "Rejetée", "X")];
    ui.horizontal(|ui| {
        const GAP: f32 = 4.0;
        let space = ui.spacing_mut();
        (space.item_spacing.x, space.icon_spacing, space.button_padding.x) = (GAP, GAP, 3.0);
        // What the contents leave is shared equally.
        let font = egui::TextStyle::Button.resolve(ui.style());
        let widths = all.map(|(_, _, name, _)| {
            icons::ATOM + GAP + ui.painter().layout_no_wrap(name.to_owned(), font.clone(), Color32::WHITE).size().x
        });
        let more = ((ui.available_width() - 2.0 * GAP - widths.iter().sum::<f32>()) / 3.0).max(6.0);
        for ((kind, icon, name, key), width) in all.into_iter().zip(widths) {
            let on = s.flag == Some(kind.flag());
            let icon = if on && icon == Icon::Flag { Icon::FlagOn } else { icon };
            let fill = if on { ui.visuals().selection.bg_fill } else { theme::RAISED };
            let r = ui.add(Button::selectable(on, (icons::atom(icon), name)).min_size(vec2(width + more, 26.0)).fill(fill));
            if r.on_hover_text(format!("Touche {key}")).clicked() {
                *asked = Some(Mark::flag(kind.flag()));
            }
        }
    });
}

/// Five stars. Returns the one clicked.
pub fn stars(ui: &mut Ui, on: u8, name: impl Fn(u8) -> String, hint: &str) -> Option<u8> {
    let mut clicked = None;
    for n in 1..=5u8 {
        let (rect, r) = ui.allocate_exact_size(vec2(21.0, 26.0), Sense::click());
        r.widget_info(|| WidgetInfo::selected(Role::Button, true, on >= n, name(n)));
        let near = r.hovered() || r.has_focus();
        let c = if near { theme::BRIGHT } else if on >= n { theme::TEXT } else { theme::FAINT };
        icons::paint(ui.painter(), egui::Rect::from_center_size(rect.center(), vec2(16.0, 16.0)), if on >= n { Icon::StarOn } else { Icon::Star }, c);
        if r.has_focus() {
            ui.painter().rect_stroke(rect, 3.0, Stroke::new(1.0, theme::LAMP), StrokeKind::Inside);
        }
        if r.on_hover_text(format!("{}\n{hint}", name(n))).clicked() {
            clicked = Some(n);
        }
    }
    clicked
}

fn rating(ui: &mut Ui, s: &Summary, asked: &mut Option<Mark>) {
    heading(ui, "Note", s.rating.is_none());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let now = s.rating.unwrap_or(0);
        let name = |n| format!("Noter {n} étoile{}", if n > 1 { "s" } else { "" });
        if let Some(n) = stars(ui, now, name, "Touches 1 à 5 ; 0 ou la même étoile enlève la note") {
            *asked = Some(Mark::rating(if now == n { 0 } else { n }));
        }
    });
}

fn label(ui: &mut Ui, s: &Summary, asked: &mut Option<Mark>) {
    heading(ui, "Couleur", s.label.is_none());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (l, name) in LABELS {
            let on = s.label == Some(l);
            let (rect, r) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
            r.widget_info(|| WidgetInfo::selected(Role::Button, true, on, name));
            ui.painter().rect_filled(rect.shrink(4.0), 3.0, color(l));
            let ring = if on { theme::BRIGHT } else if r.has_focus() { theme::LAMP } else if r.hovered() { theme::FAINT } else { Color32::TRANSPARENT };
            ui.painter().rect_stroke(rect, 5.0, Stroke::new(2.0, ring), StrokeKind::Inside);
            if r.on_hover_text(if on { format!("{name}\nCliquer pour l’enlever") } else { name.to_owned() }).clicked() {
                *asked = Some(Mark::label(if on { Label::None } else { l }));
            }
        }
    });
}

/// Tags offered at once; typing finds the others.
const OFFERED: usize = 14;

fn tags(app: &mut App, ui: &mut Ui, s: &Summary, asked: &mut Option<Mark>) {
    heading(ui, "Tags", false);
    let l = &mut app.library;
    let known = l.facets.as_ref().map_or(&[][..], |f| f.keywords.as_slice());
    let r = ui.add(TextEdit::singleline(&mut l.tag).hint_text("Ajouter, puis Entrée").desired_width(f32::INFINITY));
    r.clone().accessible_name("Ajouter un tag");
    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !l.tag.trim().is_empty() {
        *asked = Some(Mark::add(&std::mem::take(&mut l.tag), known));
        r.request_focus(); // for the next one
    }
    ui.add_space(4.0);
    let n = s.photos.len();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        for (tag, on) in &s.tags {
            let text = if *on < n { format!("{tag} ({on}) ×") } else { format!("{tag} ×") };
            let text = RichText::new(text).color(if *on < n { theme::FAINT } else { theme::BRIGHT });
            let r = ui.add(Button::new(text).truncate());
            r.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Enlever le tag {tag}")));
            let hint = if *on < n { format!("Sur {on} des {n} photos. Cliquer pour l’enlever.") } else { "Cliquer pour l’enlever.".into() };
            if r.on_hover_text(hint).clicked() {
                *asked = Some(Mark::remove(tag));
            }
        }
    });

    let typed = fold(l.tag.rsplit(',').next().unwrap_or("").trim());
    let everywhere = |k: &str| s.tags.iter().any(|t| t.1 == n && fold(&t.0) == fold(k));
    let mut others: Vec<&(String, usize)> = known.iter().filter(|k| !everywhere(&k.0) && fold(&k.0).contains(&typed)).collect();
    if others.is_empty() {
        return;
    }
    others.sort_by_key(|k| std::cmp::Reverse(k.1));
    ui.add_space(6.0);
    ui.label(RichText::new("Déjà utilisés").small().color(theme::FAINT));
    let mut chosen = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        for (tag, _) in others.iter().take(OFFERED) {
            let r = ui.add(Button::new(format!("+ {tag}")).truncate().fill(theme::RAISED));
            r.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Ajouter le tag {tag}")));
            if r.clicked() {
                chosen = Some(tag.clone());
            }
        }
    });
    if others.len() > OFFERED {
        ui.label(RichText::new(format!("et {} autres : tapez leur début pour les trouver", others.len() - OFFERED)).small().color(theme::FAINT));
    }
    if let Some(t) = chosen {
        l.tag.clear();
        *asked = Some(Mark { add: vec![t], ..Default::default() });
    }
}

fn day(taken: &str) -> String {
    // 2025-07-14T10:20:30
    let (d, t) = taken.split_once(['T', ' ']).unwrap_or((taken, ""));
    let date = match d.split('-').collect::<Vec<_>>()[..] {
        [y, m, d] => format!("{d}/{m}/{y}"),
        _ => d.to_owned(),
    };
    match t.get(..5) {
        Some(t) => format!("{date} à {t}"),
        None => date,
    }
}

fn rows(ui: &mut Ui, rows: &[(&str, String)]) {
    let width = ui.available_width();
    Grid::new("informations").num_columns(2).spacing([10.0, 5.0]).min_col_width(62.0).show(ui, |ui| {
        for (name, value) in rows {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| ui.label(RichText::new(*name).color(theme::FAINT)));
            ui.vertical(|ui| {
                ui.set_max_width((width - 76.0).max(60.0));
                ui.add(egui::Label::new(if value.is_empty() { "–" } else { value }).wrap());
            });
            ui.end_row();
        }
    });
}

fn information(app: &mut App, ui: &mut Ui, p: &Photo) {
    if app.library.inside.as_ref().is_none_or(|i| i.0 != p.id) {
        app.library.inside = Some((p.id, None));
        app.run(Purpose::Facets, Request::CollectionsOf { photo: p.id });
    }
    let inside = app.library.inside.as_ref().and_then(|i| i.1.as_ref()).map_or(String::new(), |ids| {
        if ids.is_empty() { "Aucune collection".into() } else { ids.iter().map(|c| path(&app.library.nodes, *c)).collect::<Vec<_>>().join("\n") }
    });
    let s = &p.shot;
    let settings = shot_line(&Photo { shot: crate::media::Shot { iso: None, ..s.clone() }, ..p.clone() });
    rows(
        ui,
        &[
            ("Prise le", s.taken.as_deref().map_or(String::new(), day)),
            ("Boîtier", p.shot.camera.clone()),
            ("Objectif", s.lens.clone()),
            ("Réglages", settings),
            ("ISO", s.iso.map_or(String::new(), |i| i.to_string())),
            ("Retouchée", if p.edited { "Oui" } else { "Non" }.into()),
            ("Dans", inside),
        ],
    );
    if p.missing {
        ui.add_space(4.0);
        ui.label(RichText::new("Fichier introuvable").color(theme::ERROR)).on_hover_text(&p.path);
    }
}

fn common(app: &App, ui: &mut Ui, ids: &[Id]) {
    let ids: std::collections::HashSet<Id> = ids.iter().copied().collect();
    let photos = || app.library.photos.iter().filter(|p| ids.contains(&p.id));
    let same = |f: &dyn Fn(&Photo) -> String| {
        let mut all: Vec<String> = photos().map(f).collect();
        all.sort();
        all.dedup();
        match all.as_slice() {
            [one] => one.clone(),
            many => format!("{} différents", many.len()),
        }
    };
    let taken = || photos().filter_map(|p| p.shot.taken.as_deref());
    let short = |t: Option<&str>| t.map_or(String::new(), |t| day(t.get(..10).unwrap_or(t)));
    let (from, to) = (short(taken().min()), short(taken().max()));
    rows(
        ui,
        &[
            ("Prises", if from == to { from } else { format!("du {from}\nau {to}") }),
            ("Boîtier", same(&|p| p.shot.camera.clone())),
            ("Objectif", same(&|p| p.shot.lens.clone())),
            ("ISO", same(&|p| p.shot.iso.map_or(String::new(), |i| i.to_string()))),
        ],
    );
}
