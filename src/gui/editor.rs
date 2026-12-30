//! State of the edition tab, and planning of the renders it needs.
use super::model::crop::{CropTool, FULL};
use super::model::curve::Channel;
use super::model::histogram::Histogram;
use super::model::mask::{Brush, Handle, OnScreen};
use super::model::session::{Page, Session, before};
use super::model::viewport::{Placement, Viewport, Zoom};
use super::work::load::Failure;
use super::work::render::{Kind, Render, Shot};
use crate::core::Photo;
use crate::engine::{View, output_size};
use crate::coverage::Coverage;
use crate::params::{Area, Edit, LensCorrection, Look, Shape};
use crate::raw::Source;
use eframe::egui::{self, Rect, TextureHandle, TextureId, pos2};
use eframe::egui_wgpu::RenderState;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    #[default]
    None,
    Eyedropper,
    Crop,
    /// Works on the selected mask. With any other tool, the settings are those of the photo.
    Mask,
    /// The next gesture draws a new mask.
    NewRadial,
    NewLinear,
}

impl Tool {
    /// The pointer draws a new mask.
    pub fn draws(self) -> bool {
        matches!(self, Tool::NewRadial | Tool::NewLinear)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Compare {
    #[default]
    Off,
    /// Only the photo before its edits.
    Before,
    /// Before on the left, after on the right.
    Split,
}

/// Image on the graphics card, freed with this value.
pub enum Texture {
    Egui(TextureHandle),
    Native { id: TextureId, state: RenderState },
}

impl Texture {
    pub fn id(&self) -> TextureId {
        match self {
            Texture::Egui(h) => h.id(),
            Texture::Native { id, .. } => *id,
        }
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        if let Texture::Native { id, state } = self {
            state.renderer.write().free_texture(id);
        }
    }
}

/// Render on screen.
pub struct Layer {
    pub texture: Texture,
    /// Part of the image it covers, as fractions.
    pub part: Rect,
}

#[derive(Clone, PartialEq)]
struct Asked {
    edit: Edit,
    view: View,
    overlay: Option<usize>,
    clipping: bool,
}

/// Follow-up of the requests of one kind.
#[derive(Default)]
pub struct Track {
    asked: Option<Asked>,
    image: (usize, usize),
    stamp: u64,
    /// Latest answer received.
    pub shown: u64,
    /// The latest request has a reduced size: the final one must follow.
    draft: bool,
    asked_at: f64,
    pub layer: Option<Layer>,
}

impl Track {
    /// What a render covers, if it is still wanted.
    pub fn accept(&mut self, stamp: u64, view: &View) -> Option<Rect> {
        if stamp <= self.shown {
            return None;
        }
        self.shown = stamp;
        let (w, h) = (self.image.0 as f32, self.image.1 as f32);
        Some(Rect::from_min_max(pos2(view.x / w, view.y / h), pos2((view.x + view.w) / w, (view.y + view.h) / h)))
    }

    pub fn is_current(&self) -> bool {
        self.shown == self.stamp && !self.draft
    }
}

/// Duration aimed at for the renders made during a gesture, in seconds.
const FLUID: f32 = 0.035;
/// Pause after which the final render is made even if the button is still down, in seconds.
const STILL: f64 = 0.15;

pub struct Editor {
    pub photo: Option<Photo>,
    pub src: Option<Arc<Source>>,
    pub session: Option<Session>,
    pub failure: Option<Failure>,
    /// Current settings come from an automated change.
    pub automatic: bool,
    /// Look of the photo without any edit.
    pub look: Look,
    pub viewport: Viewport,
    pub placement: Option<Placement>,
    pub tool: Tool,
    pub crop: Option<CropTool>,
    /// Mask selected last; see `zone` for the one being adjusted.
    pub mask: Option<usize>,
    /// The kinds of masks to add are offered.
    pub adding: bool,
    pub page: Page,
    pub renaming: Option<usize>,
    /// Shape being adjusted in the mask; 0 is the first one.
    pub part: usize,
    /// The next shape goes to the selected mask: added to its area, or taken away if true.
    pub extending: Option<bool>,
    /// Areas already found on this photo, with the lens corrections they were seen through.
    pub found: Vec<(Area, LensCorrection, Coverage)>,
    pub brush: Brush,
    brush_on_screen: OnScreen,
    pub overlay: bool,
    pub compare: Compare,
    pub split: f32,
    pub clipping: bool,
    /// Settings of the preset under the pointer.
    pub hovered: Option<Edit>,
    pub channel: Channel,
    pub point: Option<usize>,
    pub band: usize,
    /// Wheel whose sliders are shown.
    pub wheel: usize,
    pub grip: Option<Drag>,
    pub histogram: Option<Histogram>,
    pub main: Track,
    pub before: Track,
    pub backdrop: Track,
    measured: Option<Edit>,
    measured_stamp: u64,
    stamp: u64,
    /// Seconds per million pixels, on the settings used lately.
    cost: f32,
    pub took: Duration,
}

/// Gesture in progress on the image.
#[derive(Clone, Debug, PartialEq)]
pub enum Drag {
    Pan,
    Split,
    Crop { grip: super::model::crop::Grip, from: [f32; 4], start: [f32; 2] },
    Handle { handle: Handle, offset: [f32; 2] },
    NewMask { start: [f32; 2] },
    Stroke,
}

impl Default for Editor {
    fn default() -> Self {
        Editor {
            photo: None,
            src: None,
            session: None,
            failure: None,
            automatic: false,
            look: Look::default(),
            viewport: Viewport::default(),
            placement: None,
            tool: Tool::None,
            crop: None,
            mask: None,
            adding: false,
            page: Page::default(),
            renaming: None,
            part: 0,
            extending: None,
            found: vec![],
            brush: Brush::default(),
            brush_on_screen: OnScreen::default(),
            overlay: false,
            compare: Compare::Off,
            split: 0.5,
            clipping: false,
            hovered: None,
            channel: Channel::default(),
            point: None,
            band: 0,
            wheel: 0,
            grip: None,
            histogram: None,
            main: Track::default(),
            before: Track::default(),
            backdrop: Track::default(),
            measured: None,
            measured_stamp: 0,
            stamp: 0,
            cost: 0.0,
            took: Duration::ZERO,
        }
    }
}

impl Editor {
    /// Goes to another photo. Display choices are kept, what belongs to the photo is not.
    pub fn open(&mut self, photo: Option<Photo>, look: Look) {
        let old = std::mem::take(self);
        *self = Editor {
            photo,
            look,
            brush: old.brush,
            brush_on_screen: old.brush_on_screen,
            overlay: old.overlay,
            compare: old.compare,
            split: old.split,
            clipping: old.clipping,
            channel: old.channel,
            band: old.band,
            wheel: old.wheel,
            page: old.page,
            // Answers to the previous requests are recognised as such.
            stamp: old.stamp,
            cost: old.cost,
            ..Default::default()
        };
        for t in [&mut self.main, &mut self.before, &mut self.backdrop] {
            (t.stamp, t.shown) = (self.stamp, self.stamp);
        }
        self.measured_stamp = self.stamp;
    }

    pub fn ready(&self) -> bool {
        self.src.is_some() && self.session.is_some()
    }

    pub fn image(&self) -> Option<(usize, usize)> {
        Some(self.src.as_ref()?.size())
    }

    pub fn start(&self) -> Edit {
        super::work::starting(self.look)
    }

    /// Settings of the image on screen.
    pub fn displayed(&self) -> Option<Edit> {
        let mut e = self.hovered.as_ref().unwrap_or(&self.session.as_ref()?.edit).clone();
        if self.tool == Tool::Crop {
            e.geometry.crop = FULL;
        }
        Some(e)
    }

    pub fn output_size(&self) -> Option<(usize, usize)> {
        Some(output_size(self.src.as_ref()?, &self.displayed()?))
    }

    pub fn set_tool(&mut self, tool: Tool) {
        let mut tool = if self.tool == tool || !self.ready() { Tool::None } else { tool };
        if let (Tool::Crop, Some(image), Some(s)) = (tool, self.image(), &self.session) {
            self.crop = Some(CropTool::new(image, &s.edit.geometry));
            self.viewport.zoom = Zoom::Fit;
            self.compare = Compare::Off;
        }
        if tool == Tool::Mask {
            self.mask = self.mask.or(self.session.as_ref().and_then(|s| s.edit.masks.len().checked_sub(1)));
            if self.mask.is_none() {
                // Nothing to go to: offers to add one.
                tool = Tool::None;
                self.adding ^= true;
            }
        }
        self.grip = None;
        self.tool = tool;
        if !tool.draws() {
            self.extending = None;
        }
    }

    /// Mask being adjusted; none for the whole photo.
    pub fn zone(&self) -> Option<usize> {
        self.mask.filter(|_| self.tool == Tool::Mask || (self.tool.draws() && self.extending.is_some()))
    }

    pub fn select_mask(&mut self, i: usize) {
        self.grip = None;
        (self.mask, self.tool) = (Some(i), Tool::Mask);
        (self.part, self.extending) = (0, None);
    }

    /// Shape being adjusted.
    pub fn shape(&self) -> Option<&Shape> {
        let m = self.session.as_ref()?.edit.masks.get(self.zone()?)?;
        m.shapes().nth(self.part)
    }

    /// Area already found on the photo as it is.
    pub fn known(&self, area: Area) -> Option<Coverage> {
        let lens = self.session.as_ref()?.edit.lens;
        self.found.iter().find(|f| (f.0, f.1) == (area, lens)).map(|f| f.2.clone())
    }

    /// Name of the mask being adjusted and number of masks, to give to `follow`.
    pub fn landmark(&self) -> Option<(String, usize)> {
        let masks = &self.session.as_ref()?.edit.masks;
        Some((masks.get(self.zone()?)?.name.clone(), masks.len()))
    }

    /// After a change that may have moved the masks: stays on the same one, or goes back to
    /// the photo if it is gone.
    pub fn follow(&mut self, before: Option<(String, usize)>) {
        if let (Some((name, n)), Some(i), Some(s)) = (before, self.zone(), &self.session) {
            let masks = &s.edit.masks;
            // With as many masks as before, another name is only a new name.
            if masks.len() != n && masks.get(i).is_none_or(|m| m.name != name) {
                match masks.iter().position(|m| m.name == name) {
                    Some(p) => self.mask = Some(p),
                    None => self.tool = Tool::None,
                }
            }
        }
        self.tidy();
    }

    /// Keeps the state consistent with settings that may have changed as a whole.
    pub fn tidy(&mut self) {
        let Some(s) = &self.session else { return };
        let n = s.edit.masks.len();
        if self.tool == Tool::Mask && self.mask.is_none_or(|m| m >= n) {
            self.tool = Tool::None;
        }
        self.mask = self.mask.filter(|_| n > 0).map(|m| m.min(n - 1));
        let parts = self.mask.map_or(0, |m| s.edit.masks[m].parts.len());
        self.part = self.part.min(parts);
        let points = self.channel.of(&s.edit.curves).0.len();
        self.point = self.point.filter(|&p| p < points);
    }

    /// To call when the image has been placed: the brush does not grow with it.
    pub fn keep_brush_size(&mut self) {
        if let (Some(p), Some((w, h))) = (self.placement, self.image()) {
            self.brush_on_screen.follow(&mut self.brush, w.max(h) as f32 * p.scale);
        }
    }

    /// The pointer paints a mask.
    pub fn brushing(&self) -> bool {
        self.tool == Tool::Mask && matches!(self.shape(), Some(Shape::Brush { .. }))
    }

    /// Mask tinted on the image.
    fn overlay(&self) -> Option<usize> {
        if self.hovered.is_some() {
            return None;
        }
        let i = self.zone()?;
        let m = self.session.as_ref()?.edit.masks.get(i)?;
        // A mask without effect would otherwise be invisible while it is painted.
        let idle = m.tone == Default::default() && m.temp == 0.0 && m.tint == 0.0;
        let drawn = !m.parts.is_empty() || matches!(m.shape, Shape::Brush { .. } | Shape::Auto { .. });
        (self.overlay || (idle && drawn)).then_some(i)
    }

    /// Asks for the renders missing on screen. Returns the delay after which to call again.
    pub fn plan(&mut self, render: &Render, place: &Placement, now: f64, gesture: bool) -> Option<Duration> {
        let (edit, src) = (self.displayed()?, self.src.clone()?);
        let photo = self.photo.as_ref()?.id;
        let image = place.image;
        let view = place.view(1.0)?;
        let (overlay, clipping) = (self.overlay(), self.clipping);
        let shot = |edit: Edit, view, overlay, clipping, stamp| Shot { photo, src: src.clone(), edit, view, overlay, clipping, stamp };
        let mut again = None;

        let asked = Asked { edit: edit.clone(), view, overlay, clipping };
        let t = &mut self.main;
        let changed = t.asked.as_ref() != Some(&asked);
        if changed {
            t.asked_at = now;
        }
        let resting = !gesture || now - t.asked_at >= STILL;
        let expected = self.cost * (view.out_w * view.out_h) as f32 / 1e6;
        if self.compare != Compare::Before && (changed || (t.draft && resting)) {
            let reduction = if gesture && changed { (expected / FLUID).sqrt().clamp(1.0, 4.0) } else { 1.0 };
            let draft = reduction > 1.15;
            let v = if draft { place.view(reduction)? } else { view };
            self.stamp += 1;
            (t.stamp, t.draft, t.image) = (self.stamp, draft, image);
            render.show(Kind::Main, shot(edit.clone(), v, overlay, clipping, self.stamp));
            t.asked = Some(asked);
        }
        if t.draft {
            again = Some(Duration::from_millis(40));
        }

        if self.compare != Compare::Off {
            let edit = before(&edit, &super::work::starting(self.look));
            let asked = Asked { edit: edit.clone(), view, overlay: None, clipping };
            let t = &mut self.before;
            if t.asked.as_ref() != Some(&asked) {
                self.stamp += 1;
                (t.stamp, t.image) = (self.stamp, image);
                render.show(Kind::Before, shot(edit, view, None, clipping, self.stamp));
                t.asked = Some(asked);
            }
        }

        // Zoomed in, a reduced image fills the areas uncovered while moving.
        if self.viewport.zoom != Zoom::Fit && !gesture {
            let view = View::full(&src, &edit, 1400);
            let asked = Asked { edit: edit.clone(), view, overlay: None, clipping: false };
            let t = &mut self.backdrop;
            if t.asked.as_ref() != Some(&asked) {
                self.stamp += 1;
                (t.stamp, t.image) = (self.stamp, image);
                render.show(Kind::Backdrop, shot(edit.clone(), view, None, false, self.stamp));
                t.asked = Some(asked);
            }
        }

        // The histogram is that of the photo as it will be exported.
        let e = match self.hovered.as_ref().or(self.session.as_ref().map(|s| &s.edit)) {
            Some(e) if self.measured.as_ref() != Some(e) => e.clone(),
            _ => return again,
        };
        self.measured = Some(e.clone());
        self.stamp += 1;
        self.measured_stamp = self.stamp;
        render.measure(shot(e, view, None, false, self.stamp));
        again
    }

    pub fn accept_histogram(&mut self, stamp: u64, h: Histogram) {
        if stamp <= self.measured_stamp && self.photo.is_some() {
            self.histogram = Some(h);
        }
    }

    pub fn track(&mut self, k: Kind) -> &mut Track {
        match k {
            Kind::Main => &mut self.main,
            Kind::Before => &mut self.before,
            Kind::Backdrop => &mut self.backdrop,
        }
    }

    /// Learns how long renders take, to choose the size of the next ones.
    pub fn learn(&mut self, view: &View, took: Duration) {
        let cost = took.as_secs_f32() / ((view.out_w * view.out_h) as f32 / 1e6).max(0.05);
        self.cost = if self.cost == 0.0 { cost } else { self.cost * 0.5 + cost * 0.5 };
        self.took = took;
    }

    /// True when everything asked for is on screen.
    pub fn settled(&self) -> bool {
        self.ready()
            && self.histogram.is_some()
            && match self.compare {
                Compare::Off => self.main.is_current(),
                Compare::Before => self.before.is_current(),
                Compare::Split => self.main.is_current() && self.before.is_current(),
            }
    }
}

pub fn upload(ctx: &egui::Context, state: Option<&RenderState>, shown: crate::renderer::Shown) -> Option<Texture> {
    use crate::renderer::Shown;
    match shown {
        #[cfg(feature = "gpu")]
        Shown::Texture(t) => {
            let state = state?.clone();
            let view = t.create_view(&Default::default());
            let id = state.renderer.write().register_native_texture(&state.device, &view, eframe::wgpu::FilterMode::Linear);
            Some(Texture::Native { id, state })
        }
        Shown::Pixels { w, h, rgba } => {
            let _ = state;
            let image = egui::ColorImage::from_rgba_premultiplied([w, h], &rgba);
            Some(Texture::Egui(ctx.load_texture("photo", image, egui::TextureOptions::LINEAR)))
        }
    }
}
