//! Controls of the panels.
use super::theme;
use crate::color::{oklab_inv, srgb_encode};
use crate::params::Grade;
use eframe::egui::{
    self, Align, Align2, Color32, DragValue, EventFilter, FontId, Id, Key, Layout, Mesh, Pos2, Rect, Response, Sense, Shape, Stroke, TextStyle,
    Ui, WidgetInfo, accesskit, pos2, vec2,
};
use std::ops::RangeInclusive;

/// What the rail of a slider shows.
#[derive(Clone, Copy, Default)]
pub enum Rail<'a> {
    /// Fill from the default value.
    #[default]
    Plain,
    /// Colours the slider goes through.
    Colors(&'a [Color32]),
}

pub struct Param<'a> {
    name: &'a str,
    /// For screen readers and tests, when the name alone is ambiguous.
    full_name: Option<String>,
    range: RangeInclusive<f32>,
    default: f32,
    decimals: usize,
    suffix: &'a str,
    signed: bool,
    log: bool,
    rail: Rail<'a>,
    hint: &'a str,
}

/// Number as written in French; `signed` shows the plus sign.
pub fn number(v: f64, decimals: usize, signed: bool) -> String {
    let s = format!("{:.*}", decimals, v.abs()).replace('.', ",");
    let zero = s.chars().all(|c| c == '0' || c == ',');
    match () {
        _ if zero => s,
        _ if v < 0.0 => format!("−{s}"),
        _ if signed => format!("+{s}"),
        _ => s,
    }
}

pub fn parse_number(s: &str) -> Option<f64> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let s = s.replace(',', ".").replace('−', "-");
    s.trim_end_matches(|c: char| !c.is_ascii_digit() && c != '.').parse().ok().filter(|v: &f64| v.is_finite())
}

impl<'a> Param<'a> {
    /// Setting from -100 to 100.
    pub fn new(name: &'a str) -> Self {
        Param {
            name,
            full_name: None,
            range: -100.0..=100.0,
            default: 0.0,
            decimals: 0,
            suffix: "",
            signed: true,
            log: false,
            rail: Rail::Plain,
            hint: "",
        }
    }

    pub fn range(mut self, r: RangeInclusive<f32>) -> Self {
        self.signed = *r.start() < 0.0;
        self.range = r;
        self
    }
    pub fn default(mut self, v: f32) -> Self {
        self.default = v;
        self
    }
    pub fn decimals(mut self, n: usize) -> Self {
        self.decimals = n;
        self
    }
    pub fn suffix(mut self, s: &'a str) -> Self {
        self.suffix = s;
        self
    }
    pub fn log(mut self) -> Self {
        self.log = true;
        self
    }
    pub fn rail(mut self, r: Rail<'a>) -> Self {
        self.rail = r;
        self
    }
    pub fn hint(mut self, h: &'a str) -> Self {
        self.hint = h;
        self
    }
    pub fn full_name(mut self, n: impl Into<String>) -> Self {
        self.full_name = Some(n.into());
        self
    }

    fn round(&self, v: f32) -> f32 {
        let k = 10f32.powi(self.decimals as i32);
        ((v * k).round() / k).clamp(*self.range.start(), *self.range.end()) + 0.0
    }

    fn position(&self, v: f32) -> f32 {
        let (a, b) = (*self.range.start(), *self.range.end());
        let v = v.clamp(a, b);
        if self.log { (v / a).ln() / (b / a).ln() } else { (v - a) / (b - a) }
    }

    fn value(&self, t: f32) -> f32 {
        let (a, b) = (*self.range.start(), *self.range.end());
        let t = t.clamp(0.0, 1.0);
        self.round(if self.log { a * (b / a).powf(t) } else { a + (b - a) * t })
    }

    /// One line: name, slider, number. Returns true if the value changed.
    pub fn show(self, ui: &mut Ui, value: &mut f32) -> bool {
        let before = *value;
        let (height, name_width, number_width) = (22.0, 90.0, 60.0);
        let full = self.full_name.clone().unwrap_or_else(|| self.name.to_owned());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            // Name.
            let (rect, name) = ui.allocate_exact_size(vec2(name_width, height), Sense::click());
            let color = if *value != self.default { theme::BRIGHT } else { theme::TEXT };
            ui.painter().with_clip_rect(rect).text(
                rect.left_center(),
                Align2::LEFT_CENTER,
                self.name,
                TextStyle::Body.resolve(ui.style()),
                color,
            );
            let mut reset = name.double_clicked();
            name.on_hover_text(match self.hint {
                "" => "Double-clic : valeur par défaut".to_owned(),
                h => format!("{h}\nDouble-clic : valeur par défaut"),
            });

            // Slider.
            let width = (ui.available_width() - number_width - 6.0).max(40.0);
            let (rect, r) = ui.allocate_exact_size(vec2(width, height), Sense::click_and_drag());
            reset |= r.double_clicked();
            self.interact(ui, &r, rect, value);
            if reset {
                *value = self.default;
            }
            r.widget_info(|| WidgetInfo::slider(ui.is_enabled(), *value as f64, &full));
            ui.ctx().accesskit_node_builder(r.id, |b| {
                b.set_min_numeric_value(*self.range.start() as f64);
                b.set_max_numeric_value(*self.range.end() as f64);
                b.add_action(accesskit::Action::SetValue);
                b.add_action(accesskit::Action::Increment);
                b.add_action(accesskit::Action::Decrement);
            });
            self.paint(ui, &r, rect, *value);

            // Number.
            let mut v = *value as f64;
            let speed = (*self.range.end() - *self.range.start()) as f64 / 400.0;
            let (decimals, signed) = (self.decimals, self.signed);
            let field = DragValue::new(&mut v)
                .range(*self.range.start() as f64..=*self.range.end() as f64)
                .speed(speed)
                .suffix(self.suffix)
                // The camera may give a value out of range: showing it must not change it.
                .clamp_existing_to_range(false)
                .update_while_editing(false)
                .min_size(vec2(0.0, height - 2.0))
                .custom_formatter(move |v, _| number(v, decimals, signed))
                .custom_parser(parse_number);
            let f = ui
                .allocate_ui_with_layout(vec2(number_width, height), Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().interact_size.x = number_width;
                    // Reads as text until the pointer comes over it.
                    ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                    ui.add(field)
                })
                .inner;
            f.labelled_by(r.id);
            if v != *value as f64 {
                *value = self.round(v as f32);
            }
        });
        *value != before
    }

    fn interact(&self, ui: &Ui, r: &Response, rect: Rect, value: &mut f32) {
        let rail = rect.shrink2(vec2(6.0, 0.0));
        if let (true, Some(p)) = (r.dragged() || r.is_pointer_button_down_on(), r.interact_pointer_pos()) {
            let fine = ui.input(|i| i.modifiers.shift);
            if fine {
                // Slow motion, relative to the current value.
                let t = self.position(*value) + ui.input(|i| i.pointer.delta().x) / rail.width() * 0.2;
                let step = 10f32.powi(-(self.decimals as i32));
                let id = r.id.with("fine");
                let rest: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(0.0);
                let exact = self.range.start() + (self.range.end() - self.range.start()) * t;
                let wanted = if self.log { self.value(t) } else { exact + rest };
                let rounded = self.round(wanted);
                ui.data_mut(|d| d.insert_temp(id, if (wanted - rounded).abs() < step { wanted - rounded } else { 0.0 }));
                *value = rounded;
            } else if r.dragged() || ui.input(|i| i.pointer.any_pressed()) {
                *value = self.value((p.x - rail.left()) / rail.width());
            }
        }
        let mut steps = 0.0;
        if r.has_focus() {
            let filter = EventFilter { horizontal_arrows: true, ..Default::default() };
            ui.memory_mut(|m| m.set_focus_lock_filter(r.id, filter));
            ui.input(|i| {
                let big = if i.modifiers.shift { 10.0 } else { 1.0 };
                steps += (i.num_presses(Key::ArrowRight) as f32 - i.num_presses(Key::ArrowLeft) as f32) * big;
            });
            if ui.input(|i| i.key_pressed(Key::Backspace) || i.key_pressed(Key::Delete)) {
                *value = self.default;
            }
        }
        use accesskit::{Action, ActionData};
        ui.input(|i| {
            steps += i.num_accesskit_action_requests(r.id, Action::Increment) as f32;
            steps -= i.num_accesskit_action_requests(r.id, Action::Decrement) as f32;
            for a in i.accesskit_action_requests(r.id, Action::SetValue) {
                if let Some(ActionData::NumericValue(v)) = a.data {
                    *value = self.round(v as f32);
                }
            }
        });
        if steps != 0.0 {
            let span = self.range.end() - self.range.start();
            let step = if self.log { 50.0 } else { 10f32.powi(-(self.decimals as i32)).max(span / 400.0) };
            *value = self.round(*value + steps * step);
        }
    }

    fn paint(&self, ui: &Ui, r: &Response, rect: Rect, value: f32) {
        if !ui.is_rect_visible(rect) {
            return;
        }
        let rail = rect.shrink2(vec2(6.0, 0.0));
        let y = rect.center().y;
        let x = |v: f32| rail.left() + rail.width() * self.position(v);
        let p = ui.painter();
        match self.rail {
            Rail::Plain => {
                p.rect_filled(Rect::from_center_size(pos2(rail.center().x, y), vec2(rail.width(), 2.0)), 1.0, theme::RAIL);
                let (a, b) = (x(self.default).min(x(value)), x(self.default).max(x(value)));
                p.rect_filled(Rect::from_min_max(pos2(a, y - 1.0), pos2(b, y + 1.0)), 1.0, theme::FAINT);
                if self.default != *self.range.start() {
                    p.vline(x(self.default), y - 4.0..=y + 4.0, Stroke::new(1.0, theme::RAIL));
                }
            }
            Rail::Colors(c) => {
                gradient(ui, Rect::from_center_size(pos2(rail.center().x, y), vec2(rail.width(), 4.0)), c);
            }
        }
        let radius = if r.hovered() || r.dragged() { 6.0 } else { 5.0 };
        let fill = if !ui.is_enabled() {
            theme::RAIL
        } else if r.hovered() || r.dragged() || r.has_focus() {
            theme::BRIGHT
        } else {
            Color32::from_gray(200)
        };
        p.circle(pos2(x(value), y), radius, fill, Stroke::new(1.5, theme::PANEL));
        if r.has_focus() {
            p.circle_stroke(pos2(x(value), y), radius + 2.0, Stroke::new(1.5, theme::LAMP));
        }
    }
}

/// Horizontal gradient.
pub fn gradient(ui: &Ui, rect: Rect, colors: &[Color32]) {
    let mut m = Mesh::default();
    let n = colors.len().max(2) - 1;
    for (i, &c) in colors.iter().enumerate() {
        let x = rect.left() + rect.width() * i as f32 / n as f32;
        m.colored_vertex(pos2(x, rect.top()), c);
        m.colored_vertex(pos2(x, rect.bottom()), c);
        if i > 0 {
            let k = 2 * i as u32;
            m.add_triangle(k - 2, k - 1, k);
            m.add_triangle(k - 1, k, k + 1);
        }
    }
    ui.painter().add(Shape::mesh(m));
}

/// Screen colour of an OKLCh colour.
pub fn oklch(l: f32, c: f32, hue: f32) -> Color32 {
    let (s, k) = hue.to_radians().sin_cos();
    let v = oklab_inv([l, c * k, c * s]).map(|v| (srgb_encode(v.clamp(0.0, 1.0)) * 255.0).round() as u8);
    Color32::from_rgb(v[0], v[1], v[2])
}

/// Group of settings under its name. If some of them changed, a button offers to put them back;
/// returns true when it is used.
pub fn group(ui: &mut Ui, name: &str, modified: bool, body: impl FnOnce(&mut Ui)) -> bool {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
    r.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, name));
    ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, name, FontId::proportional(14.0), theme::BRIGHT);
    let mut reset = false;
    if modified {
        // Placed by hand: a button that appears during a drag must not renumber the controls below.
        let galley = ui.painter().layout_no_wrap("Remettre à zéro".into(), FontId::proportional(12.5), theme::LAMP);
        let area = Rect::from_min_max(pos2(rect.right() - galley.size().x - 6.0, rect.top()), rect.max);
        let b = ui.interact(area, ui.scope_id().with(("reset", name)), Sense::click());
        b.widget_info(|| WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), format!("Remettre à zéro {name}")));
        let color = if b.hovered() || b.has_focus() { theme::BRIGHT } else { theme::LAMP };
        let at = pos2(rect.right() - galley.size().x, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley_with_override_text_color(at, galley, color);
        if b.has_focus() {
            ui.painter().rect_stroke(area.shrink2(vec2(0.0, 2.0)), 3.0, Stroke::new(1.0, theme::LAMP), egui::StrokeKind::Outside);
        }
        reset = b.on_hover_text(format!("Remettre à zéro « {name} »")).clicked();
    }
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        body(ui);
    });
    ui.add_space(6.0);
    reset
}

/// Dot telling that settings changed.
pub fn mark(ui: &Ui, at: Pos2) {
    ui.painter().circle_filled(at, 3.0, theme::LAMP);
}

/// Colour wheel: hue around, amount from the center. Returns true while it is used.
pub fn wheel(ui: &mut Ui, name: &str, g: &mut Grade, size: f32) -> bool {
    let (rect, r) = ui.allocate_exact_size(vec2(size, size), Sense::click_and_drag());
    r.widget_info(|| WidgetInfo::labeled(egui::Role::ColorWell, true, format!("Roue {name}")));
    let c = rect.center();
    let radius = size * 0.5 - 5.0;
    if r.double_clicked() {
        *g = Grade::default();
    } else if let (true, Some(p)) = (r.dragged() || r.clicked(), r.interact_pointer_pos()) {
        let d = p - c;
        g.amount = (d.length() / radius * 100.0).round().min(100.0);
        if d.length() > 1.0 {
            // Counterclockwise, like the angles of colour diagrams.
            g.hue = (-d.y).atan2(d.x).to_degrees().rem_euclid(360.0).round() % 360.0;
        }
    }
    let mut m = Mesh::default();
    m.colored_vertex(c, Color32::from_gray(120));
    const N: u32 = 48;
    for i in 0..=N {
        let t = i as f32 / N as f32 * 360.0;
        let (s, k) = t.to_radians().sin_cos();
        m.colored_vertex(c + vec2(k, -s) * radius, oklch(0.62, 0.11, t));
        if i > 0 {
            m.add_triangle(0, i, i + 1);
        }
    }
    let p = ui.painter();
    p.add(Shape::mesh(m));
    p.circle_stroke(c, radius, Stroke::new(1.0, if r.hovered() { theme::FAINT } else { theme::LINE }));
    let (s, k) = g.hue.to_radians().sin_cos();
    let at = c + vec2(k, -s) * radius * g.amount / 100.0;
    p.circle(at, 4.5, theme::BRIGHT, Stroke::new(1.5, Color32::from_gray(30)));
    let used = r.clicked() || r.dragged();
    r.on_hover_text(format!("{name}\nTeinte autour, intensité depuis le centre\nDouble-clic : aucun virage"));
    used
}

/// Row of choices of which exactly one is active.
pub fn choices<T: Copy + PartialEq>(ui: &mut Ui, value: &mut T, all: &[(T, &str)]) -> bool {
    let before = *value;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(3.0, 3.0);
        for (v, name) in all {
            ui.selectable_value(value, *v, *name);
        }
    });
    *value != before
}

/// Buttons at the end of a dialog, the main one last.
pub fn footer(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    ui.add_space(12.0);
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 26.0), Layout::right_to_left(Align::Center), body);
}

pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(text).color(Color32::from_gray(20))).fill(Color32::from_gray(205))
}

pub fn modal<R>(ctx: &egui::Context, id: &str, title: &str, width: f32, body: impl FnOnce(&mut Ui) -> R) -> (R, bool) {
    let r = egui::Modal::new(Id::unique(id)).frame(egui::Frame::window(&ctx.style_of(egui::Theme::Dark))).show(ctx, |ui| {
        ui.set_width(width.min(ui.ctx().content_rect().width() - 60.0));
        ui.label(egui::RichText::new(title).heading().color(theme::BRIGHT));
        ui.add_space(6.0);
        body(ui)
    });
    // A click outside does nothing: too easy to lose a choice by accident.
    let escape = r.is_top_modal && !r.any_popup_open && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
    (r.inner, escape)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_french_both_ways() {
        assert_eq!(number(0.5, 2, true), "+0,50");
        assert_eq!(number(-12.0, 0, true), "−12");
        assert_eq!(number(-0.001, 2, true), "0,00");
        assert_eq!(number(5400.0, 0, false), "5400");
        for (s, v) in [("+0,50", 0.5), ("−12", -12.0), ("-3.25", -3.25), ("5 400 K", 5400.0), ("2,5 °", 2.5)] {
            assert_eq!(parse_number(s), Some(v), "{s}");
        }
        assert_eq!(parse_number("abc"), None);
    }

    #[test]
    fn slider_positions_round_trip() {
        for p in [Param::new("a"), Param::new("t").range(2000.0..=14000.0).log(), Param::new("e").range(-5.0..=5.0).decimals(2)] {
            for i in 0..=20 {
                let v = p.value(i as f32 / 20.0);
                assert_eq!(p.value(p.position(v)), v);
            }
        }
    }
}
