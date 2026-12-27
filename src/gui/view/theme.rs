//! Look of the interface: neutral greys, so that nothing biases the judgement of colours.
//! The only accent is the amber of a darkroom lamp, in small touches: focus, active tool,
//! changed settings.
use eframe::egui::{Color32, Context, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Theme, vec2};

pub const VIEWER: Color32 = Color32::from_gray(26);
pub const PANEL: Color32 = Color32::from_gray(38);
pub const RAISED: Color32 = Color32::from_gray(48);
pub const LINE: Color32 = Color32::from_gray(58);
pub const RAIL: Color32 = Color32::from_gray(74);
pub const FAINT: Color32 = Color32::from_gray(150);
pub const TEXT: Color32 = Color32::from_gray(212);
pub const BRIGHT: Color32 = Color32::from_gray(242);
pub const LAMP: Color32 = Color32::from_rgb(217, 146, 72);
pub const ERROR: Color32 = Color32::from_rgb(222, 110, 96);

/// Width of the adjustment panel, in points.
pub const RIGHT: f32 = 316.0;
pub const LEFT: f32 = 212.0;

pub fn apply(ctx: &Context) {
    ctx.set_theme(Theme::Dark);
    ctx.style_mut_of(Theme::Dark, |s| {
        let font = |size: f32| FontId::new(size, FontFamily::Proportional);
        s.text_styles = [
            (TextStyle::Small, font(11.5)),
            (TextStyle::Body, font(13.5)),
            (TextStyle::Button, font(13.5)),
            (TextStyle::Heading, font(18.0)),
            (TextStyle::Monospace, FontId::new(12.5, FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(9.0, 4.0);
        s.spacing.interact_size = vec2(32.0, 24.0);
        s.spacing.window_margin = Margin::same(16);
        s.spacing.menu_margin = Margin::same(6);
        s.spacing.scroll.floating = true;
        s.interaction.tooltip_delay = 0.4;
        s.interaction.selectable_labels = false;

        let v = &mut s.visuals;
        v.panel_fill = PANEL;
        v.window_fill = Color32::from_gray(44);
        v.window_stroke = Stroke::new(1.0, Color32::from_gray(72));
        v.extreme_bg_color = Color32::from_gray(28);
        v.faint_bg_color = RAISED;
        v.warn_fg_color = LAMP;
        v.error_fg_color = ERROR;
        v.hyperlink_color = LAMP;
        v.weak_text_color = Some(FAINT);
        v.selection.bg_fill = Color32::from_gray(92);
        v.selection.stroke = Stroke::new(1.0, BRIGHT);
        let r = CornerRadius::same(4);
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = PANEL;
        w.noninteractive.weak_bg_fill = PANEL;
        w.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        for (state, fill, text) in [
            (&mut w.inactive, 58, TEXT),
            (&mut w.hovered, 72, BRIGHT),
            (&mut w.active, 82, BRIGHT),
            (&mut w.open, 66, BRIGHT),
        ] {
            state.bg_fill = Color32::from_gray(fill);
            state.weak_bg_fill = Color32::from_gray(fill);
            state.fg_stroke = Stroke::new(1.0, text);
            state.bg_stroke = Stroke::NONE;
            state.corner_radius = r;
            state.expansion = 0.0;
        }
        // Also the look of the focused widget.
        w.active.bg_stroke = Stroke::new(1.0, LAMP);
        w.hovered.bg_stroke = Stroke::new(1.0, Color32::from_gray(96));
    });
}
