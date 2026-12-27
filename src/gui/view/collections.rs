//! Left side of the library tab: the tree of groups and collections.
use super::icons::{self, Icon};
use super::theme;
use crate::collections::{branch, path};
use crate::core::{Id, Node, NodeKind};
use crate::gui::app::App;
use crate::gui::model::library::Place;
use crate::gui::model::tree::{Dragged, Line, Naming, Reveal, Spot, Zone, lines, refusal};
use eframe::egui::{
    self, Align2, Button, Color32, Context, DragAndDrop, EventFilter, FontId, Galley, Key, Popup, Pos2, Rect, Response, Role, ScrollArea, Sense,
    Stroke, StrokeKind, TextEdit, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use std::sync::Arc;

const LINE: f32 = 28.0;
/// Room for two or three lines of advice below the tree.
const ADVICE: f32 = 54.0;
/// Time above a folded group before it opens.
const OPENING: f64 = 0.6;
const ACCEPTED: Color32 = Color32::from_rgb(61, 51, 39);
const REFUSED: Color32 = Color32::from_rgb(138, 90, 82);

/// What the user asked for in this frame.
enum Act {
    Go(Place),
    Toggle(Id),
    Name(Naming),
    Submit,
    GiveUp,
    Edit(Id),
    Delete(Id),
    ChooseGroup(Id),
    Move(Id, Spot),
    Add(Id, Vec<Id>),
    TakeOut(Id, Vec<Id>),
}

/// Effect of dropping here what is dragged.
struct Aim {
    advice: String,
    /// `None`: refused.
    act: Option<Act>,
}

pub fn show(app: &mut App, ui: &mut Ui) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut acts = vec![];
    let mut aim = None;
    if place(app, ui, Place::All, "Toutes les photos", app.library.facets.as_ref().map(|f| f.total)).clicked() {
        acts.push(Act::Go(Place::All));
    }
    if let Some(b) = &app.library.import
        && place(app, ui, Place::Import, "Dernier import", Some(b.photos)).clicked()
    {
        acts.push(Act::Go(Place::Import));
    }
    ui.add_space(10.0);
    header(app, ui, &mut acts, &mut aim);
    let area = Rect::from_min_max(ui.cursor().min, pos2(ui.max_rect().right(), (ui.max_rect().bottom() - ADVICE).max(ui.cursor().top() + LINE)));
    tree(app, &mut ui.new_child(UiBuilder::new().id_salt("arbre").max_rect(area)), area, &mut acts, &mut aim);
    advice(app, ui, area, aim.as_ref());
    if ui.input(|i| i.pointer.primary_released())
        && let Some(a) = aim.and_then(|a| a.act)
    {
        DragAndDrop::clear_payload(ui.ctx());
        acts.push(a);
    }
    // Leaving a name by a click elsewhere does both.
    for a in acts {
        run(app, a);
    }
}

/// Follows the pointer with what is dragged.
pub fn carried(app: &App, ctx: &Context) {
    let (Some(d), Some(at)) = (DragAndDrop::payload::<Dragged>(ctx), ctx.input(|i| i.pointer.latest_pos())) else { return };
    let text = match &*d {
        Dragged::Photos(p) => photos(p.len()),
        Dragged::Node(id) => app.library.nodes.iter().find(|n| n.id == *id).map(|n| n.name.clone()).unwrap_or_default(),
    };
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("transport")));
    let g = elided(&p, &text, 13.0, theme::BRIGHT, 220.0);
    let r = Rect::from_min_size(at + vec2(14.0, 10.0), g.size() + vec2(20.0, 10.0));
    p.rect(r, 4.0, theme::RAISED, Stroke::new(1.0, Color32::from_gray(92)), StrokeKind::Inside);
    p.galley(r.min + vec2(10.0, 5.0), g, theme::BRIGHT);
}

fn photos(n: usize) -> String {
    format!("{n} photo{}", if n > 1 { "s" } else { "" })
}

pub fn elided(p: &egui::Painter, text: &str, size: f32, color: Color32, width: f32) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), FontId::proportional(size), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
    p.layout_job(job)
}

fn place(app: &App, ui: &mut Ui, place: Place, name: &str, photos: Option<usize>) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), LINE), Sense::click());
    let on = app.library.place == place;
    r.widget_info(|| WidgetInfo::selected(Role::Button, true, on, name));
    ground(ui, rect, on, &r);
    let color = if on { theme::BRIGHT } else { theme::TEXT };
    ui.painter().text(rect.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, name, FontId::proportional(13.5), color);
    if let Some(n) = photos {
        ui.painter().text(rect.right_center() - vec2(28.0, 0.0), Align2::RIGHT_CENTER, n.to_string(), FontId::proportional(13.0), theme::FAINT);
    }
    r
}

fn ground(ui: &Ui, rect: Rect, on: bool, r: &Response) {
    if on || r.hovered() {
        ui.painter().rect_filled(rect, 4.0, if on { ui.visuals().selection.bg_fill } else { theme::RAISED });
    }
    if r.has_focus() {
        ui.painter().rect_stroke(rect, 4.0, Stroke::new(1.0, theme::LAMP), StrokeKind::Inside);
    }
}

fn header(app: &App, ui: &mut Ui, acts: &mut Vec<Act>, aim: &mut Option<Aim>) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), LINE), Sense::hover());
    let title = "Collections";
    ui.painter().text(rect.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, title, FontId::proportional(13.5), theme::FAINT);
    // Next to what is shown.
    let here = app.library.node();
    let parent = here.and_then(|n| if n.kind == NodeKind::Group { Some(n.id) } else { n.parent });
    let mut ui = ui.new_child(UiBuilder::new().id_salt("titre").max_rect(rect).layout(egui::Layout::right_to_left(egui::Align::Center)));
    ui.spacing_mut().item_spacing.x = 2.0;
    for (kind, icon, name) in
        [(NodeKind::Group, Icon::NewGroup, "Nouveau groupe de collections"), (NodeKind::Collection, Icon::NewCollection, "Nouvelle collection")]
    {
        let place = match parent.and_then(|p| app.library.nodes.iter().find(|n| n.id == p)) {
            Some(p) => format!("Dans « {} »", p.name),
            None => String::new(),
        };
        if icons::button(&mut ui, icon, name, false, &place).clicked() {
            acts.push(Act::Name(Naming::New { kind, parent }));
        }
    }
    if let (Some(d), Some(at)) = (DragAndDrop::payload::<Dragged>(ui.ctx()), ui.input(|i| i.pointer.latest_pos()))
        && let Dragged::Node(id) = *d
        && rect.contains(at)
    {
        *aim = to_the_top(app, &ui, id, rect);
    }
}

/// Last of the main list.
fn to_the_top(app: &App, ui: &Ui, id: Id, rect: Rect) -> Option<Aim> {
    let nodes = &app.library.nodes;
    let spot = Spot { parent: None, before: None };
    if spot.is_current(nodes, id) {
        return None;
    }
    let refused = refusal(nodes, id, None);
    ring(ui, rect, refused.is_none());
    Some(match refused {
        Some(advice) => Aim { advice, act: None },
        None => Aim { advice: "Déplacer dans la liste principale".into(), act: Some(Act::Move(id, spot)) },
    })
}

fn ring(ui: &Ui, rect: Rect, accepted: bool) {
    ui.painter().rect_stroke(rect, 4.0, Stroke::new(1.0, if accepted { theme::LAMP } else { REFUSED }), StrokeKind::Inside);
}

/// Deep levels come closer together: the names must stay readable.
fn indent(depth: usize, width: f32) -> f32 {
    (depth.min(5) as f32 * 16.0 + depth.saturating_sub(5) as f32 * 4.0).min(width * 0.4)
}

fn tree(app: &mut App, ui: &mut Ui, area: Rect, acts: &mut Vec<Act>, aim: &mut Option<Aim>) {
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.set_clip_rect(area.intersect(ui.clip_rect()));
    let all = lines(&app.library.nodes, &app.prefs.open_groups, app.library.tree.draft.as_ref().map(|d| d.what));
    let ctx = ui.ctx().clone();
    let dragged = DragAndDrop::payload::<Dragged>(&ctx);
    let pointer = ctx.input(|i| i.pointer.latest_pos()).filter(|p| area.contains(*p));
    let mut scroll = ScrollArea::vertical().id_salt("collections").auto_shrink(false);
    if let Some(y) = scrolling(app, &ctx, &all, area, dragged.is_some(), pointer) {
        scroll = scroll.vertical_scroll_offset(y);
    }
    let mut waiting = None;
    let out = scroll.show_rows(ui, LINE, all.len(), |ui, range| {
        for l in &all[range] {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), LINE), Sense::hover());
            match *l {
                Line::Draft { kind, depth } => field(app, ui, rect, depth, kind, acts),
                Line::Node { at, depth } => {
                    let n = app.library.nodes[at].clone();
                    if app.library.tree.draft.as_ref().is_some_and(|d| d.what == Naming::Rename(n.id)) {
                        field(app, ui, rect, depth, n.kind, acts);
                        continue;
                    }
                    let over = pointer.filter(|p| rect.contains(*p)).zip(dragged.as_deref());
                    if let Some((p, d)) = over {
                        *aim = target(app, ui, d, &n, rect, depth, p, &mut waiting);
                    }
                    line(app, ui, &n, rect, depth, dragged.as_deref(), acts);
                }
            }
        }
    });
    let tree = &mut app.library.tree;
    (tree.offset, tree.height) = (out.state.clamped_offset().y, area.height());
    if app.library.nodes.is_empty() && all.is_empty() && app.library.known {
        let text = "Aucune collection pour l’instant.";
        ui.painter().text(area.min + vec2(8.0, 8.0), Align2::LEFT_TOP, text, FontId::proportional(13.0), theme::TEXT);
    }

    // Below the last line: the end of the main list.
    let end = area.top() + all.len() as f32 * LINE - app.library.tree.offset;
    if let (Some(p), Some(Dragged::Node(id))) = (pointer, dragged.as_deref())
        && p.y >= end
    {
        *aim = to_the_top(app, ui, *id, Rect::from_min_max(pos2(area.left(), end), pos2(area.right(), (end + LINE).min(area.bottom()))));
    }

    // A group opens when the pointer stays on it.
    let now = ctx.input(|i| i.time);
    let tree = &mut app.library.tree;
    tree.waiting = waiting.map(|g| match tree.waiting {
        Some((id, since)) if id == g => (id, since),
        _ => (g, now),
    });
    if let Some((g, since)) = tree.waiting {
        if now - since >= OPENING {
            app.prefs.open_groups.insert(g);
            tree.waiting = None;
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64((OPENING - (now - since)).max(0.01)));
        }
    }
}

/// New position of the list: near its edges during a drag, or to show a line.
fn scrolling(app: &mut App, ctx: &Context, all: &[Line], area: Rect, dragging: bool, pointer: Option<Pos2>) -> Option<f32> {
    const EDGE: f32 = 26.0;
    let nodes = &app.library.nodes;
    let tree = &mut app.library.tree;
    let last = (all.len() as f32 * LINE - area.height()).max(0.0);
    if let Some(r) = tree.reveal {
        let shown = |l: &Line| match (r, l) {
            (Reveal::Draft, Line::Draft { .. }) => true,
            (Reveal::Draft, Line::Node { at, .. }) => tree.draft.as_ref().is_some_and(|d| d.what == Naming::Rename(nodes[*at].id)),
            (Reveal::Node(id), Line::Node { at, .. }) => nodes[*at].id == id,
            _ => false,
        };
        // A new element may not be in the list yet.
        let i = all.iter().position(shown)?;
        tree.reveal = None;
        let top = i as f32 * LINE;
        let y = tree.offset.clamp((top + LINE - area.height()).max(0.0), top);
        return (y != tree.offset).then_some(y);
    }
    let y = pointer.filter(|_| dragging)?.y;
    let speed = if y < area.top() + EDGE {
        (y - area.top() - EDGE) / EDGE
    } else if y > area.bottom() - EDGE {
        (y - area.bottom() + EDGE) / EDGE
    } else {
        return None;
    };
    let to = (tree.offset + speed * 700.0 * ctx.input(|i| i.stable_dt).min(0.05)).clamp(0.0, last);
    (to != tree.offset).then(|| {
        ctx.request_repaint();
        to
    })
}

/// What dropping on this line would do, and its mark.
#[allow(clippy::too_many_arguments)]
fn target(app: &App, ui: &Ui, d: &Dragged, n: &Node, rect: Rect, depth: usize, at: Pos2, waiting: &mut Option<Id>) -> Option<Aim> {
    let nodes = &app.library.nodes;
    let group = n.kind == NodeKind::Group;
    let filled = group && nodes.iter().any(|c| c.parent == Some(n.id));
    let unfolded = filled && app.prefs.open_groups.contains(&n.id);
    match d {
        Dragged::Photos(_) if group => {
            ring(ui, rect, false);
            if filled && !unfolded {
                *waiting = Some(n.id);
            }
            let more = match (filled, unfolded) {
                (true, false) => "Attendez qu’il s’ouvre et visez une collection.",
                (true, true) => "Visez une de ses collections.",
                _ => "Créez-y d’abord une collection.",
            };
            Some(Aim { advice: format!("Un groupe ne reçoit pas de photos. {more}"), act: None })
        }
        Dragged::Photos(p) => {
            ui.painter().rect_filled(rect, 4.0, ACCEPTED);
            ring(ui, rect, true);
            Some(Aim { advice: format!("Ajouter à « {} »", n.name), act: Some(Act::Add(n.id, p.clone())) })
        }
        Dragged::Node(id) if *id == n.id => None,
        Dragged::Node(id) => {
            let zone = Zone::at(n.kind, (at.y - rect.top()) / rect.height());
            if zone == Zone::Inside && filled && !unfolded {
                *waiting = Some(n.id);
            }
            let spot = Spot::new(nodes, *id, n, zone, unfolded);
            if spot.is_current(nodes, *id) {
                return None;
            }
            let refused = refusal(nodes, *id, spot.parent);
            if zone == Zone::Inside {
                if refused.is_none() {
                    ui.painter().rect_filled(rect, 4.0, ACCEPTED);
                }
                ring(ui, rect, refused.is_none());
            } else {
                let depth = depth + (zone == Zone::Below && unfolded) as usize;
                let x = rect.left() + indent(depth, rect.width()) + 22.0;
                let y = if zone == Zone::Above { rect.top() + 1.0 } else { rect.bottom() - 1.0 };
                let color = if refused.is_none() { theme::LAMP } else { REFUSED };
                // Above the line, whose background comes later.
                let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("insertion"))).with_clip_rect(ui.clip_rect());
                p.line_segment([pos2(x, y), pos2(rect.right() - 4.0, y)], Stroke::new(2.0, color));
                p.circle_filled(pos2(x, y), 3.0, color);
            }
            Some(match refused {
                Some(advice) => Aim { advice, act: None },
                None => {
                    let place = spot.parent.and_then(|p| nodes.iter().find(|n| n.id == p)).map(|p| format!("« {} »", p.name));
                    let advice = match (zone, place) {
                        (Zone::Inside, Some(p)) => format!("Déplacer dans {p}"),
                        (_, Some(p)) => format!("Placer ici, dans {p}"),
                        (_, None) => "Placer ici, dans la liste principale".into(),
                    };
                    Aim { advice, act: Some(Act::Move(*id, spot)) }
                }
            })
        }
    }
}

fn line(app: &mut App, ui: &mut Ui, n: &Node, rect: Rect, depth: usize, dragged: Option<&Dragged>, acts: &mut Vec<Act>) {
    let group = n.kind == NodeKind::Group;
    let open = group && app.prefs.open_groups.contains(&n.id);
    let on = app.library.place == Place::Node(n.id);
    let r = ui.interact(rect, egui::Id::unique(("noeud", n.id)), Sense::click_and_drag());
    let kind = if group { "Groupe" } else { "Collection" };
    r.widget_info(|| WidgetInfo::selected(Role::Button, true, on, format!("{kind} {}, {}", n.name, photos(n.photos))));
    if dragged.is_none() {
        ground(ui, rect, on, &r);
    } else if on {
        ui.painter().rect_filled(rect, 4.0, theme::RAISED);
    }
    let faded = match dragged {
        Some(Dragged::Photos(_)) => group,
        Some(Dragged::Node(id)) => *id == n.id,
        None => false,
    };
    let shade = |c: Color32| if faded { c.gamma_multiply(0.5) } else { c };
    let left = rect.left() + indent(depth, rect.width());
    let middle = rect.center().y;
    let p = ui.painter();
    let count = p.layout_no_wrap(n.photos.to_string(), FontId::proportional(13.0), shade(theme::FAINT));
    let right = rect.right() - 28.0 - count.size().x;
    p.galley(pos2(right, middle - count.size().y * 0.5), count, theme::FAINT);
    let picture = Rect::from_center_size(pos2(left + 29.0, middle), vec2(16.0, 16.0));
    icons::paint(p, picture, if group { Icon::Group } else { Icon::Photo }, shade(Color32::from_gray(189)));
    let name = elided(p, &n.name, 13.5, shade(if on { theme::BRIGHT } else { theme::TEXT }), right - 8.0 - (left + 43.0));
    let short = name.elided;
    p.galley(pos2(left + 43.0, middle - name.size().y * 0.5), name, theme::TEXT);

    if group {
        let area = Rect::from_min_size(pos2(left, rect.top()), vec2(20.0, LINE));
        let b = ui.interact(area, egui::Id::unique(("deplier", n.id)), Sense::click());
        b.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{} {}", if open { "Replier" } else { "Déplier" }, n.name)));
        let c = area.center();
        let tip = if open { [vec2(-3.5, -2.0), vec2(0.0, 2.0), vec2(3.5, -2.0)] } else { [vec2(-2.0, -3.5), vec2(2.0, 0.0), vec2(-2.0, 3.5)] };
        let color = if b.hovered() || b.has_focus() { theme::BRIGHT } else { shade(Color32::from_gray(189)) };
        ui.painter().add(egui::Shape::line(tip.map(|v| c + v).to_vec(), Stroke::new(1.5, color)));
        if b.has_focus() {
            ui.painter().rect_stroke(area.shrink(2.0), 3.0, Stroke::new(1.0, theme::LAMP), StrokeKind::Inside);
        }
        if b.clicked() {
            acts.push(Act::Toggle(n.id));
        }
    }

    let area = Rect::from_min_max(pos2(rect.right() - 24.0, rect.top()), rect.max);
    let b = ui.interact(area, egui::Id::unique(("actions", n.id)), Sense::click());
    b.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Actions pour {}", n.name)));
    let color = if b.hovered() || b.has_focus() { theme::BRIGHT } else { shade(theme::FAINT) };
    for x in [-4.0, 0.0, 4.0] {
        ui.painter().circle_filled(area.center() + vec2(x, 0.0), 1.2, color);
    }
    if b.has_focus() {
        ui.painter().rect_stroke(area.shrink(2.0), 3.0, Stroke::new(1.0, theme::LAMP), StrokeKind::Inside);
    }
    Popup::menu(&b).show(|ui| menu(app, ui, n, acts));
    r.context_menu(|ui| menu(app, ui, n, acts));

    if r.clicked() {
        acts.push(Act::Go(Place::Node(n.id)));
    }
    if r.drag_started() {
        r.dnd_set_drag_payload(Dragged::Node(n.id));
    }
    if r.has_focus() {
        let filter = EventFilter { horizontal_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(r.id, filter));
        let (unfold, fold) = ui.input(|i| (i.key_pressed(Key::ArrowRight), i.key_pressed(Key::ArrowLeft)));
        if group && (unfold && !open || fold && open) {
            acts.push(Act::Toggle(n.id));
        }
    }
    if dragged.is_none() && (short || depth > 5) {
        r.on_hover_text(path(&app.library.nodes, n.id));
    }
}

fn menu(app: &App, ui: &mut Ui, n: &Node, acts: &mut Vec<Act>) {
    let l = &app.library;
    ui.set_min_width(214.0);
    let mut item = |ui: &mut Ui, on: bool, text: &str, a: Act| {
        if ui.add_enabled(on, Button::new(text)).clicked() {
            acts.push(a);
        }
    };
    let group = n.kind == NodeKind::Group;
    item(ui, n.photos > 0, if group { "Éditer le groupe" } else { "Éditer la collection" }, Act::Edit(n.id));
    if group {
        for (kind, text) in [(NodeKind::Collection, "Nouvelle collection ici…"), (NodeKind::Group, "Nouveau groupe ici…")] {
            item(ui, true, text, Act::Name(Naming::New { kind, parent: Some(n.id) }));
        }
    } else {
        let chosen: Vec<Id> = l.photos.iter().map(|p| p.id).filter(|p| l.selected.contains(p)).collect();
        let (many, some) = (chosen.len() > 1, !chosen.is_empty());
        let what = if many { format!("les {} photos choisies", chosen.len()) } else { "la photo choisie".into() };
        if l.place == Place::Node(n.id) {
            item(ui, some, &format!("Retirer {what}"), Act::TakeOut(n.id, chosen));
        } else {
            item(ui, some, &format!("Ajouter {what}"), Act::Add(n.id, chosen));
        }
    }
    ui.separator();
    item(ui, true, "Renommer…", Act::Name(Naming::Rename(n.id)));
    item(ui, true, "Déplacer dans…", Act::ChooseGroup(n.id));
    for (up, text) in [(true, "Monter"), (false, "Descendre")] {
        let spot = Spot::step(&l.nodes, n.id, up);
        item(ui, spot.is_some(), text, Act::Move(n.id, spot.unwrap_or(Spot { parent: n.parent, before: None })));
    }
    ui.separator();
    let asks = branch(&l.nodes, n.id).len() > 1;
    let text = egui::RichText::new(if asks { "Supprimer…" } else { "Supprimer" }).color(theme::ERROR);
    if ui.button(text).clicked() {
        acts.push(Act::Delete(n.id));
    }
}

/// Name being typed, in place of the line.
fn field(app: &mut App, ui: &mut Ui, rect: Rect, depth: usize, kind: NodeKind, acts: &mut Vec<Act>) {
    let nodes = &app.library.nodes;
    let Some(d) = &mut app.library.tree.draft else { return };
    let left = rect.left() + indent(depth, rect.width());
    let picture = Rect::from_center_size(pos2(left + 29.0, rect.center().y), vec2(16.0, 16.0));
    icons::paint(ui.painter(), picture, if kind == NodeKind::Group { Icon::Group } else { Icon::Photo }, theme::TEXT);
    let area = Rect::from_min_max(pos2(left + 40.0, rect.top() + 2.0), rect.max - vec2(2.0, 2.0));
    let hint = if kind == NodeKind::Group { "Nom du groupe" } else { "Nom de la collection" };
    let id = egui::Id::unique("nom de collection");
    let mut child = ui.new_child(UiBuilder::new().id_salt("nom").max_rect(area));
    let r = child.add_sized(area.size(), TextEdit::singleline(&mut d.text).id(id).hint_text(hint));
    r.clone().accessible_name(hint);
    let problem = d.problem(nodes).is_some();
    if problem {
        ui.painter().rect_stroke(area, 3.0, Stroke::new(1.0, theme::ERROR), StrokeKind::Outside);
    }
    if std::mem::take(&mut d.fresh) {
        r.request_focus();
        let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        let end = egui::text::CCursor::new(d.text.chars().count());
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), end)));
        state.store(ui.ctx(), id);
    } else if r.lost_focus() {
        let (enter, escape) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        let ready = !problem && !d.text.trim().is_empty();
        if ready && !escape {
            acts.push(Act::Submit);
        } else if enter {
            r.request_focus(); // still to be corrected
        } else {
            acts.push(Act::GiveUp);
        }
    }
}

fn advice(app: &App, ui: &Ui, tree: Rect, aim: Option<&Aim>) {
    let typed = app.library.tree.draft.as_ref().and_then(|d| d.problem(&app.library.nodes));
    let (text, color) = match (aim, &typed) {
        (Some(a), _) => (a.advice.as_str(), if a.act.is_some() { theme::BRIGHT } else { theme::ERROR }),
        (None, Some(t)) => (t.as_str(), theme::ERROR),
        _ if app.library.tree.draft.is_some() => ("Entrée pour valider, Échap pour renoncer.", theme::FAINT),
        _ => ("Glissez des photos sur une collection, ou une collection dans un groupe.", theme::FAINT),
    };
    let area = Rect::from_min_max(pos2(tree.left() + 8.0, tree.bottom() + 6.0), pos2(tree.right() - 4.0, tree.bottom() + ADVICE));
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), FontId::proportional(12.5), color, area.width());
    job.wrap.max_rows = 3;
    let g = ui.painter().layout_job(job);
    ui.painter().with_clip_rect(area).galley(area.min, g, color);
    if aim.is_some_and(|a| a.act.is_none()) {
        ui.set_cursor_icon(egui::CursorIcon::NotAllowed);
    }
}

fn run(app: &mut App, act: Act) {
    match act {
        Act::Go(p) => app.go(p),
        Act::Toggle(id) => {
            let open = &mut app.prefs.open_groups;
            if !open.remove(&id) {
                open.insert(id);
            }
        }
        Act::Name(what) => app.name_node(what),
        Act::Submit => app.submit_name(),
        Act::GiveUp => app.library.tree.draft = None,
        Act::Edit(id) => app.edit_node(id),
        Act::Delete(id) => app.delete_node(id),
        Act::ChooseGroup(id) => app.dialog(super::dialogs::Dialog::MoveNode { node: id, to: None, search: String::new() }),
        Act::Move(id, spot) => app.move_node(id, spot),
        Act::Add(id, photos) => app.add_to_collection(id, photos),
        Act::TakeOut(id, photos) => app.remove_from_collection(id, photos),
    }
}
