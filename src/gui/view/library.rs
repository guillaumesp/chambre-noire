//! Library tab: collections on the left, thumbnails or one large photo in the middle,
//! ranking and information on the right.
use super::filmstrip::{badges, fitted, paint_tinted};
use super::icons::{self, Icon};
use super::widgets::primary;
use super::{collections, dialogs, large, marks, theme};
use crate::catalog::fold;
use crate::core::{NodeKind, Request, SortKey, Target};
use crate::gui::app::App;
use crate::gui::model::keys::keys;
use crate::gui::model::library::{Filters, FlagKind, LABELS, Mark, Place, Scroll, day, label_name};
use crate::gui::model::tree::{Dragged, Naming};
use crate::gui::work::catalog::Purpose;
use crate::sidecar::{Flag, Label};
use eframe::egui::{
    self, Align, Align2, Button, CentralPanel, Color32, FontId, Frame, Layout, Margin, Panel, PopupCloseBehavior, Rect, RichText, Role, ScrollArea,
    Sense, Stroke, StrokeKind, TextEdit, Ui, WidgetInfo, pos2, vec2,
};

const SORTS: [(SortKey, &str); 9] = [
    (SortKey::Date, "Date de prise de vue"),
    (SortKey::Added, "Date d’ajout"),
    (SortKey::Name, "Nom"),
    (SortKey::Rating, "Note"),
    (SortKey::Camera, "Boîtier"),
    (SortKey::Lens, "Objectif"),
    (SortKey::Iso, "ISO"),
    (SortKey::Edited, "Retouchées"),
    (SortKey::Manual, "Ordre manuel"),
];

pub fn show(app: &mut App, ui: &mut Ui, frame: &eframe::Frame) {
    let side = Frame::new().fill(theme::PANEL).inner_margin(Margin::symmetric(10, 8));
    if app.show_tree {
        let width = if ui.available_width() > 1100.0 { 272.0 } else { 236.0 };
        Panel::left("collections").default_size(width).size_range(200.0..=440.0).frame(side).show(ui, |ui| collections::show(app, ui));
    }
    if app.marks_shown(ui.ctx()) {
        Panel::right("classement").resizable(false).exact_size(252.0).frame(side).show(ui, |ui| marks::show(app, ui));
    }
    CentralPanel::default().frame(Frame::new().fill(theme::VIEWER)).show(ui, |ui| {
        if app.library.large.is_some() {
            return large::show(app, ui, frame);
        }
        let bar = Frame::new().fill(theme::PANEL).inner_margin(Margin::symmetric(10, 5));
        Panel::top("outils").frame(bar).show(ui, |ui| {
            toolbar(app, ui);
            filters(app, ui);
        });
        grid(app, ui);
    });
    collections::carried(app, ui.ctx());
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n > 1 { many } else { one })
}

// ---------------------------------------------------------------- toolbar

pub fn panel_toggle(app: &mut App, ui: &mut Ui) {
    let on = app.marks_shown(ui.ctx());
    if icons::button(ui, Icon::PanelRight, "Classement et informations", on, "F : masquer ou montrer les deux panneaux").clicked() {
        app.toggle_marks(ui.ctx());
    }
}

pub fn edit_button(app: &mut App, ui: &mut Ui) {
    let kind = app.library.node().map(|n| n.kind);
    let label = match (app.library.selected.len(), kind) {
        (0, Some(NodeKind::Collection)) => "Éditer la collection",
        (0, Some(NodeKind::Group)) => "Éditer le groupe",
        (0, _) => "Tout éditer",
        (1, _) => "Éditer la photo",
        _ => "Éditer ces photos",
    };
    if ui.add_enabled(!app.library.photos.is_empty(), primary(label)).on_hover_text("Ouvrir dans l’onglet Édition (D ou Entrée)").clicked() {
        edit_chosen(app);
    }
}

fn toolbar(app: &mut App, ui: &mut Ui) {
    let narrow = ui.available_width() < 800.0;
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            panel_toggle(app, ui);
            edit_button(app, ui);
            if !narrow {
                selection(app, ui);
                size(app, ui);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let l = &app.library;
                let (n, total) = (l.photos.len(), l.total());
                let text = match l.selected.len() {
                    0 if n == total => count(n, "photo", "photos"),
                    0 => format!("{} sur {total}", count(n, "affichée", "affichées")),
                    s => format!("{} sur {n}", count(s, "sélectionnée", "sélectionnées")),
                };
                let text = RichText::new(text).color(theme::FAINT);
                let count = egui::WidgetText::from(text.clone()).into_galley(ui, None, f32::INFINITY, egui::TextStyle::Body).size().x;
                ui.scope(|ui| {
                    ui.set_max_width((ui.available_width() - count - 10.0).max(40.0));
                    ui.add(egui::Label::new(RichText::new(l.title()).size(15.0).color(theme::BRIGHT)).truncate()).on_hover_text(l.title());
                });
                ui.label(text);
            });
        });
    });
    if narrow {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                selection(app, ui);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| size(app, ui));
            });
        });
    }
}

fn selection(app: &mut App, ui: &mut Ui) {
    if app.library.selected.is_empty() {
        return;
    }
    if ui.button("Ajouter à…").on_hover_text("Ajouter à une collection").clicked() {
        add_to(app);
    }
    if let Some(n) = app.library.node().filter(|n| n.kind == NodeKind::Collection).map(|n| n.id)
        && ui.button("Retirer").on_hover_text("Retirer de cette collection").clicked()
    {
        app.remove_from_collection(n, app.marked());
    }
}

fn add_to(app: &mut App) {
    let photos = app.marked();
    app.dialog(dialogs::Dialog::AddTo { photos, to: None, search: String::new() });
}

fn size(app: &mut App, ui: &mut Ui) {
    ui.spacing_mut().slider_width = 96.0;
    let s = egui::Slider::new(&mut app.prefs.thumbnails, 110.0..=340.0).step_by(10.0).show_value(false);
    let r = ui.add(s).on_hover_text("Taille des vignettes");
    r.clone().accessible_name("Taille des vignettes");
    if r.drag_stopped() || r.clicked() {
        r.surrender_focus(); // the keys belong to the photos
    }
}

// ---------------------------------------------------------------- filters

fn filters(app: &mut App, ui: &mut Ui) {
    let before = (app.library.filters.clone(), app.library.sort);
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(3.0, 5.0);
        let f = &mut app.library.filters;
        ui.add(TextEdit::singleline(&mut f.text).hint_text("Nom ou tag").desired_width(130.0)).accessible_name("Chercher un nom ou un tag");
        ui.add_space(4.0);
        for (kind, icon, name) in [
            (FlagKind::Picked, Icon::Flag, "Montrer les retenues"),
            (FlagKind::None, Icon::NoFlag, "Montrer les photos sans drapeau"),
            (FlagKind::Rejected, Icon::Cross, "Montrer les rejetées"),
        ] {
            let on = f.flags.contains(&kind);
            let icon = if on && icon == Icon::Flag { Icon::FlagOn } else { icon };
            if icons::button(ui, icon, name, on, "").clicked() && !f.flags.remove(&kind) {
                f.flags.insert(kind);
            }
        }
        ui.add_space(4.0);
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let name = |n| if n > 1 { format!("{n} étoiles ou plus") } else { "1 étoile ou plus".to_owned() };
            if let Some(n) = marks::stars(ui, f.rating, name, "La même étoile enlève ce filtre") {
                f.rating = if f.rating == n { 0 } else { n };
            }
        });
        ui.add_space(4.0);
        let n = f.extra();
        let more = if n > 0 { format!("Plus de filtres ({n})") } else { "Plus de filtres".into() };
        if ui.add(Button::selectable(app.library.more, more)).clicked() {
            app.library.more ^= true;
        }
        if f.active() > 0 && ui.button("Effacer les filtres").clicked() {
            *f = Filters::default();
        }
        ui.add_space(6.0);
        let sort = app.library.sort_for(app.library.place);
        let manual = app.library.node().is_some_and(|n| n.kind == NodeKind::Collection);
        let name = SORTS.iter().find(|s| s.0 == sort.key).map_or("", |s| s.1);
        let r = egui::ComboBox::from_id_salt("tri").selected_text(name).width(166.0).height(320.0).show_ui(ui, |ui| {
            for (k, name) in SORTS.iter().filter(|s| manual || s.0 != SortKey::Manual) {
                if ui.selectable_label(sort.key == *k, *name).clicked() {
                    app.library.sort.key = *k;
                }
            }
        });
        r.response.on_hover_text("Trier par").accessible_name("Trier par");
        let (icon, name) = if app.library.sort.descending { (Icon::Down, "Ordre décroissant") } else { (Icon::Up, "Ordre croissant") };
        if icons::button(ui, icon, name, false, "Cliquer pour l’inverser").clicked() {
            app.library.sort.descending ^= true;
        }
    });
    if app.library.more {
        ui.add_space(3.0);
        extra(app, ui);
    }
    if before.0 != app.library.filters || before.1 != app.library.sort {
        app.prefs.sort = app.library.sort;
        app.library.scroll = Some(Scroll::Top);
        app.list_library();
    }
}

fn extra(app: &mut App, ui: &mut Ui) {
    let l = &mut app.library;
    let (f, facets) = (&mut l.filters, l.facets.as_ref());
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
        let list = |v: &[(String, usize)]| v.iter().map(|x| x.0.clone()).collect::<Vec<_>>();
        choice(ui, "Boîtier", 130.0, &mut f.camera, || facets.map_or(vec![], |x| list(&x.cameras)));
        choice(ui, "Objectif", 150.0, &mut f.lens, || facets.map_or(vec![], |x| list(&x.lenses)));
        let mut iso = f.iso.map_or(String::new(), |i| i.to_string());
        choice(ui, "ISO", 76.0, &mut iso, || facets.map_or(vec![], |x| x.isos.iter().map(|i| i.0.to_string()).collect()));
        f.iso = iso.parse().ok();
        choice(ui, "Tag", 120.0, &mut f.keyword, || facets.map_or(vec![], |x| list(&x.keywords)));
        let mut color = if f.label == Label::None { String::new() } else { label_name(f.label).to_owned() };
        choice(ui, "Couleur", 84.0, &mut color, || LABELS.iter().map(|l| l.1.to_owned()).collect());
        f.label = LABELS.iter().find(|l| l.1 == color).map_or(Label::None, |l| l.0);
        for (text, name, end) in [(&mut f.from, "Prise du", false), (&mut f.to, "au", true)] {
            // One piece, so that the name never stays on the previous line.
            ui.allocate_ui_with_layout(vec2(if end { 116.0 } else { 154.0 }, 24.0), Layout::left_to_right(Align::Center), |ui| {
                ui.label(RichText::new(name).color(theme::FAINT));
                let r = ui.add(TextEdit::singleline(text).hint_text("jj/mm/aaaa").desired_width(76.0));
                let full = if end { "Prises jusqu’au" } else { "Prises à partir du" };
                if !text.trim().is_empty() && day(text, end).is_none() {
                    ui.painter().rect_stroke(r.rect, 3.0, Stroke::new(1.0, theme::ERROR), StrokeKind::Outside);
                }
                r.on_hover_text(format!("{full}\nUn jour (14/07/2025), un mois (07/2025) ou une année (2025)")).accessible_name(full);
            });
        }
    });
}

/// List of values with "Tous" first; a search field when it is long. Empty text for all.
fn choice(ui: &mut Ui, name: &str, width: f32, value: &mut String, all: impl FnOnce() -> Vec<String>) {
    let id = ui.scope_id().with(("filtre", name));
    let text = if value.is_empty() { RichText::new(name).color(theme::FAINT) } else { RichText::new(value.as_str()).color(theme::BRIGHT) };
    let combo = egui::ComboBox::from_id_salt(id).selected_text(text).width(width).height(360.0).truncate();
    let r = combo.close_behavior(PopupCloseBehavior::CloseOnClickOutside).show_ui(ui, |ui| {
        let mut all = all();
        let mut search: String = ui.data(|d| d.get_temp(id)).unwrap_or_default();
        ui.set_min_width(if all.len() > 12 { 240.0 } else { width.max(140.0) });
        if all.len() > 12 {
            let r = ui.add(TextEdit::singleline(&mut search).hint_text("Chercher").desired_width(f32::INFINITY));
            if search.is_empty() && !r.has_focus() && !r.lost_focus() {
                r.request_focus();
            }
            r.accessible_name(format!("Chercher : {name}"));
            ui.data_mut(|d| d.insert_temp(id, search.clone()));
            let words = fold(search.trim());
            all.retain(|v| fold(v).contains(&words));
        }
        let none = search.trim().is_empty() as usize;
        ScrollArea::vertical().max_height(300.0).show_rows(ui, 24.0, all.len() + none, |ui, range| {
            for i in range {
                let (text, v) = if i < none { ("Tous", "") } else { (all[i - none].as_str(), all[i - none].as_str()) };
                let b = Button::selectable(value == v, text).truncate().min_size(vec2(ui.available_width(), 24.0));
                if ui.add(b).clicked() {
                    *value = v.to_owned();
                    ui.data_mut(|d| d.remove::<String>(id));
                    ui.close();
                }
            }
        });
    });
    r.response.on_hover_text(name).accessible_name(name);
}

// ---------------------------------------------------------------- grid

/// Opens the selected photos, or all those listed.
pub fn edit_chosen(app: &mut App) {
    let photos = app.library.chosen();
    // A single selected photo keeps its neighbours in the filmstrip.
    match photos.as_slice() {
        [] => {}
        [one] => {
            let id = one.id;
            app.edit(app.library.title(), app.library.photos.clone(), Some(id));
        }
        _ => {
            let title = if app.library.selected.is_empty() { app.library.title() } else { format!("{} photos", photos.len()) };
            app.edit(title, photos, None);
        }
    }
}

const GAP: f32 = 8.0;
/// Below the image: colour, name, rating, flags.
const FOOT: f32 = 26.0;

fn nothing(app: &mut App, ui: &mut Ui) {
    ui.vertical_centered(|ui| {
        ui.add_space(ui.available_height() * 0.34);
        let title = |ui: &mut Ui, text: &str| ui.label(RichText::new(text).heading().color(theme::BRIGHT));
        let here = app.library.node().map(|n| (n.id, n.kind));
        if app.library.total() > 0 {
            if app.library.place == Place::Import && app.library.filters.active() == 0 {
                title(ui, "Les photos de cet import sont toutes rejetées");
                ui.label("Les photos rejetées sont masquées.");
            } else {
                title(ui, "Aucune photo ne correspond aux filtres");
                ui.label("Élargissez ou effacez les filtres pour revoir les photos.");
            }
            ui.add_space(10.0);
            if app.library.filters.active() > 0 {
                if ui.add(primary("Revoir toutes les photos")).clicked() {
                    app.library.filters = Filters::default();
                    app.list_library();
                }
            } else if ui.add(primary("Montrer aussi les rejetées")).clicked() {
                app.library.filters.flags.insert(FlagKind::Rejected);
                app.list_library();
            }
            return;
        }
        match here {
            None => {
                title(ui, "La bibliothèque est vide");
                ui.label("Importez un dossier ou des photos. Les fichiers d’origine ne sont jamais modifiés.");
                ui.add_space(10.0);
                if ui.add(primary("Importer…")).clicked() {
                    app.ask_import(vec![]);
                }
            }
            Some((id, NodeKind::Group)) => {
                title(ui, "Ce groupe est vide");
                ui.label("Un groupe contient des collections ou d’autres groupes.");
                ui.add_space(10.0);
                if ui.add(primary("Créer une collection ici…")).clicked() {
                    app.name_node(Naming::New { kind: NodeKind::Collection, parent: Some(id) });
                }
            }
            Some(_) => {
                title(ui, "Aucune photo ici");
                ui.label("Glissez des photos sur cette collection depuis « Toutes les photos ».");
            }
        }
    });
}

fn grid(app: &mut App, ui: &mut Ui) {
    if app.library.photos.is_empty() {
        if app.library.loaded && app.library.facets.is_some() {
            nothing(app, ui);
        }
        return;
    }
    if let Some(n) = app.library.node().filter(|n| n.kind == NodeKind::Group) {
        let inside = crate::collections::branch(&app.library.nodes, n.id).iter().filter(|x| x.kind == NodeKind::Collection).count();
        let text = match inside {
            1 => "Groupe : toutes les photos de sa collection.".to_owned(),
            n => format!("Groupe : toutes les photos de ses {n} collections, chacune affichée une seule fois."),
        };
        ui.horizontal(|ui| {
            ui.add_space(GAP);
            ui.add(egui::Label::new(RichText::new(text).small().color(theme::FAINT)).truncate());
        });
    }
    if app.library.place == Place::Import {
        batch(app, ui);
    }
    let n = app.library.photos.len();
    let side = app.prefs.thumbnails.clamp(110.0, 340.0).min(ui.available_width() - 2.0 * GAP);
    let columns = ((ui.available_width() - GAP) / (side + GAP)).floor().max(1.0) as usize;
    let gap = ((ui.available_width() - columns as f32 * side) / (columns + 1) as f32).min(28.0);
    let size = vec2(side, side * 0.72 + FOOT);
    let (rows, line) = (n.div_ceil(columns), size.y + GAP);
    let height = ui.available_height();
    let offset_id = ui.scope_id().with("position");
    let now: f32 = ui.data(|d| d.get_temp(offset_id)).unwrap_or(0.0);

    let last = (rows as f32 * line + GAP - height).max(0.0);
    let wanted = match app.library.scroll.take() {
        Some(Scroll::Top) => Some(0.0),
        Some(Scroll::To(id)) => app.library.at(id).map(|i| {
            let top = (i / columns) as f32 * line;
            now.clamp((top + line + GAP - height).max(0.0), top.max(0.0))
        }),
        // Other columns: the same photos stay in view.
        None if app.library.top.1 != columns => Some((app.library.top.0 / columns) as f32 * line),
        None => None,
    };
    let mut area = ScrollArea::vertical().id_salt("grille").auto_shrink(false);
    if let Some(y) = wanted {
        area = area.vertical_scroll_offset(y.min(last));
    }
    let mut open = None;
    let out = area.show_viewport(ui, |ui, view| {
        ui.set_height(rows as f32 * line + GAP);
        let origin = ui.min_rect().min;
        let left = ((ui.available_width() - columns as f32 * side - (columns - 1) as f32 * gap) * 0.5).max(0.0);
        let first = (view.top() / line).floor().max(0.0) as usize;
        let end = ((view.bottom() / line).ceil().max(0.0) as usize).min(rows);
        for i in first * columns..(end * columns).min(n) {
            let at = vec2(left + (i % columns) as f32 * (side + gap), GAP + (i / columns) as f32 * line);
            if cell(app, ui, i, Rect::from_min_size(origin + at, size)) {
                open = Some(app.library.photos[i].id);
            }
            if app.library.photos.len() != n {
                break; // a photo was just hidden: the next frame shows the others
            }
        }
    });
    let y = out.state.clamped_offset().y;
    ui.data_mut(|d| d.insert_temp(offset_id, y));
    if app.library.top.1 != columns || (y - now).abs() > 0.5 {
        let kept = app.library.top;
        app.library.top = (((y + line * 0.5) / line) as usize * columns, columns);
        // While the size changes, always the same photo.
        if kept.1 != columns && kept.1 != 0 {
            app.library.top.0 = kept.0;
        }
    }
    if let Some(id) = open {
        app.library.open(id);
    }
}

/// Line above the photos of the last import.
fn batch(app: &mut App, ui: &mut Ui) {
    let hidden = app.library.import.as_ref().map_or(0, |b| b.rejected);
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(GAP);
        if ui.small_button("Revenir à toutes les photos").clicked() {
            app.go(Place::All);
        }
        if hidden > 0 && !app.library.filters.flags.contains(&FlagKind::Rejected) {
            ui.label(RichText::new(count(hidden, "photo rejetée est masquée.", "photos rejetées sont masquées.")).small().color(theme::FAINT));
            if ui.small_button("Montrer aussi les rejetées").clicked() {
                app.library.filters.flags.insert(FlagKind::Rejected);
                app.list_library();
            }
        }
    });
}

/// Returns true to show the photo large.
fn cell(app: &mut App, ui: &mut Ui, i: usize, rect: Rect) -> bool {
    let p = app.library.photos[i].clone();
    let r = ui.interact(rect, ui.scope_id().with(("photo", p.id)), Sense::click_and_drag());
    let selected = app.library.selected.contains(&p.id);
    r.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &p.name));
    let painter = ui.painter();
    let fill = if selected { Color32::from_gray(82) } else if r.contains_pointer() { theme::RAISED } else { theme::PANEL };
    painter.rect_filled(rect, 4.0, fill);
    let image = Rect::from_min_max(rect.min + vec2(6.0, 6.0), rect.max - vec2(6.0, FOOT));
    let rejected = p.marks.flag == Flag::Rejected;
    match app.gallery.get(p.id, image.width() * ui.pixels_per_point()) {
        Some(t) => paint_tinted(painter, &t, fitted(&t, image), if rejected { Color32::from_white_alpha(102) } else { Color32::WHITE }),
        None => drop(painter.rect_filled(image, 2.0, theme::VIEWER)),
    }
    badges(painter, &p, rect);
    if r.has_focus() {
        painter.rect_stroke(rect, 4.0, Stroke::new(1.0, theme::LAMP), StrokeKind::Inside);
    }

    let foot = Rect::from_min_max(pos2(image.left(), image.bottom()), pos2(image.right(), rect.bottom()));
    let mut left = foot.left();
    if p.marks.label != Label::None {
        painter.rect_filled(Rect::from_center_size(pos2(left + 5.0, foot.center().y), vec2(9.0, 9.0)), 2.0, marks::color(p.marks.label));
        left += 15.0;
    }
    let mut right = foot.right();
    let mut asked = None;
    for (flag, on, off, verb, key) in [(Flag::Rejected, Icon::Cross, Icon::Cross, "Rejeter", "X"), (Flag::Picked, Icon::FlagOn, Icon::Flag, "Retenir", "P")] {
        let set = p.marks.flag == flag;
        let at = Rect::from_center_size(pos2(right - 9.0, foot.center().y), vec2(20.0, 22.0));
        right -= 21.0;
        let b = ui.interact(at, r.id.with(verb), Sense::click());
        let name = if set { format!("Enlever le drapeau de {}", p.name) } else { format!("{verb} {}", p.name) };
        b.widget_info(|| WidgetInfo::selected(Role::Button, true, set, name.as_str()));
        let near = b.hovered() || b.has_focus();
        if near {
            ui.painter().rect_filled(at, 3.0, Color32::from_gray(96));
        }
        let color = if set || near { theme::BRIGHT } else { theme::FAINT };
        icons::paint(ui.painter(), Rect::from_center_size(at.center(), vec2(13.0, 13.0)), if set { on } else { off }, color);
        if b.on_hover_text(if set { "Enlever le drapeau (U)".to_owned() } else { format!("{verb} ({key})") }).clicked() {
            asked = Some(Mark::flag(if set { Flag::None } else { flag }));
        }
    }
    let painter = ui.painter();
    if p.marks.rating > 0 {
        let star = Rect::from_center_size(pos2(right - 9.0, foot.center().y), vec2(11.0, 11.0));
        icons::paint(painter, star, Icon::StarOn, theme::TEXT);
        painter.text(pos2(right - 17.0, foot.center().y), Align2::RIGHT_CENTER, p.marks.rating.to_string(), FontId::proportional(12.0), theme::TEXT);
        right -= 28.0;
    }
    if rect.width() >= 150.0 {
        let color = if selected { theme::BRIGHT } else { theme::TEXT };
        let g = collections::elided(painter, &p.name, 12.0, color, right - left - 4.0);
        painter.galley(pos2(left, foot.center().y - g.size().y * 0.5), g, color);
    }

    let m = ui.input(|i| i.modifiers);
    if r.clicked() || r.secondary_clicked() && !selected {
        app.library.click(p.id, m.command, m.shift);
    }
    if r.drag_started() {
        // The whole selection, or this photo if it is not part of it.
        let l = &app.library;
        let ids = l.photos.iter().map(|x| x.id).filter(|x| if selected { l.selected.contains(x) } else { *x == p.id });
        r.dnd_set_drag_payload(Dragged::Photos(ids.collect()));
    }
    let double = r.double_clicked() && !m.command && !m.shift;
    let r = r.on_hover_text_at_pointer(format!("{}\n{}", p.path, super::top::shot_line(&p)));
    r.context_menu(|ui| menu(app, ui));
    if let Some(a) = asked {
        app.mark(vec![p.id], a);
    }
    double
}

/// Menu of the selected photos.
pub fn menu(app: &mut App, ui: &mut Ui) {
    ui.set_min_width(200.0);
    let ids = app.marked();
    if ui.button("Éditer").clicked() {
        edit_chosen(app);
    }
    if let ([one], None) = (ids.as_slice(), app.library.large)
        && ui.button("Voir en grand").clicked()
    {
        app.library.open(*one);
    }
    if ui.button("Exporter…").clicked() {
        app.ask_export();
    }
    ui.separator();
    if ids.len() == 1 && ui.button("Copier les réglages").on_hover_text(keys("Ctrl+C")).clicked() {
        app.copy_chosen(ui.ctx());
    }
    let paste = ui.add_enabled(app.clipboard.is_some(), Button::new("Coller les réglages"));
    if paste.on_hover_text(keys("Sur toutes les photos choisies (Ctrl+V)")).on_disabled_hover_text("Copiez d’abord des réglages").clicked() {
        app.paste_chosen();
    }
    ui.menu_button("Options de collage", |ui| super::adjust::paste_options(ui, &mut app.paste));
    ui.separator();
    let flags = [(Flag::Picked, Icon::Flag, "Retenir"), (Flag::Rejected, Icon::Cross, "Rejeter"), (Flag::None, Icon::NoFlag, "Enlever le drapeau")];
    for (flag, icon, text) in flags {
        if ui.button((icons::atom(icon), text)).clicked() {
            app.mark(ids.clone(), Mark::flag(flag));
        }
    }
    ui.separator();
    if ui.button("Ajouter à une collection…").clicked() {
        add_to(app);
    }
    if let Some(n) = app.library.node().filter(|n| n.kind == NodeKind::Collection).map(|n| n.id)
        && ui.button("Retirer de cette collection").clicked()
    {
        app.remove_from_collection(n, ids.clone());
    }
    if ui.button("Retirer de la bibliothèque").on_hover_text("Les fichiers et leurs réglages restent en place.").clicked() {
        app.run(Purpose::Command, Request::RemoveFromLibrary { photos: Target::Photos(ids), confirm: false });
    }
}
