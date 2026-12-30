//! Editing of one photo: current settings, undo history, and what remains to be saved.
use crate::core::Id;
use crate::coverage::Coverage;
use crate::params::{Area, Edit, Geometry, Mask, Shape};
use std::path::PathBuf;

/// Settings, as recorded. `saved`: false for a photo never edited, whose settings are the
/// starting ones.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub edit: Edit,
    pub saved: bool,
}

/// Longest history kept.
const STEPS: usize = 300;
/// Changes made by keyboard this close together, in seconds, make a single entry.
const PAUSE: f64 = 0.6;

pub struct Session {
    pub photo: Id,
    /// Settings on screen, changed freely by the controls.
    pub edit: Edit,
    steps: Vec<Step>,
    at: usize,
    /// Last settings seen by `observe`, and when they changed.
    seen: Edit,
    changed_at: f64,
    /// The change in progress is made with the mouse: it ends when the button is released.
    gesture: bool,
}

impl Session {
    pub fn new(photo: Id, start: Step) -> Session {
        let edit = start.edit.clone();
        Session { photo, seen: edit.clone(), edit, steps: vec![start], at: 0, changed_at: 0.0, gesture: false }
    }

    /// Settings recorded last.
    pub fn recorded(&self) -> &Step {
        &self.steps[self.at]
    }

    pub fn pending(&self) -> bool {
        self.edit != self.recorded().edit
    }

    /// Called at each frame. Returns what to save once a gesture is over.
    pub fn observe(&mut self, now: f64, pointer_down: bool) -> Option<Step> {
        if self.edit != self.seen {
            self.seen = self.edit.clone();
            self.changed_at = now;
            self.gesture |= pointer_down;
        }
        if pointer_down || !self.pending() {
            return None;
        }
        (self.gesture || now - self.changed_at >= PAUSE).then(|| self.commit()).flatten()
    }

    /// Ends the change in progress. Returns what to save, if anything.
    pub fn commit(&mut self) -> Option<Step> {
        self.gesture = false;
        self.seen = self.edit.clone();
        if !self.pending() {
            return None;
        }
        self.push(Step { edit: self.edit.clone(), saved: true });
        Some(self.recorded().clone())
    }

    fn push(&mut self, step: Step) {
        self.steps.truncate(self.at + 1);
        self.steps.push(step);
        if self.steps.len() > STEPS {
            self.steps.remove(0);
        }
        self.at = self.steps.len() - 1;
    }

    fn go(&mut self, at: usize) -> Step {
        self.at = at;
        self.edit = self.steps[at].edit.clone();
        self.seen = self.edit.clone();
        self.gesture = false;
        self.steps[at].clone()
    }

    pub fn can_undo(&self) -> bool {
        self.at > 0 || self.pending()
    }

    pub fn can_redo(&self) -> bool {
        self.at + 1 < self.steps.len() && !self.pending()
    }

    /// Returns the settings to save. A change in progress is recorded first, so that it can be redone.
    pub fn undo(&mut self) -> Option<Step> {
        self.commit();
        (self.at > 0).then(|| self.go(self.at - 1))
    }

    pub fn redo(&mut self) -> Option<Step> {
        self.can_redo().then(|| self.go(self.at + 1))
    }

    /// Back to the unedited photo.
    pub fn reset(&mut self, start: Edit) -> Option<Step> {
        self.commit();
        if !self.recorded().saved && self.edit == start {
            return None;
        }
        self.push(Step { edit: start, saved: false });
        Some(self.go(self.at))
    }

    /// Gives the area found by a model to the masks that wait for it, through the whole
    /// history: undoing never brings back a mask without its area. Returns what to save.
    pub fn fill(&mut self, area: Area, found: &Coverage) -> Option<Step> {
        let give = |e: &mut Edit| {
            for s in e.masks.iter_mut().flat_map(Mask::shapes_mut).filter(|s| s.is_pending()) {
                if let Shape::Auto { target, coverage } = s
                    && *target == area
                {
                    *coverage = found.clone();
                }
            }
        };
        let before = self.recorded().clone();
        self.steps.iter_mut().for_each(|s| give(&mut s.edit));
        give(&mut self.edit);
        give(&mut self.seen);
        (self.recorded().saved && *self.recorded() != before).then(|| self.recorded().clone())
    }

    /// Settings recorded by another program, or read again: undoing brings the previous ones back.
    pub fn adopt(&mut self, step: Step) {
        if *self.recorded() != step {
            self.push(step);
        }
        self.go(self.at);
    }
}

/// The photo without its edits, framed in the same way.
pub fn before(e: &Edit, start: &Edit) -> Edit {
    Edit { geometry: e.geometry, lens: e.lens, camera_profile: e.camera_profile.clone(), look: start.look, ..Default::default() }
}

/// What a paste brings along, besides tone and colours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paste {
    pub white_balance: bool,
    pub geometry: bool,
    pub lens: bool,
    pub masks: bool,
}

impl Default for Paste {
    fn default() -> Self {
        Paste { white_balance: true, geometry: false, lens: false, masks: false }
    }
}

pub fn paste(from: &Edit, to: &Edit, what: Paste) -> Edit {
    let mut e = from.clone();
    e.camera_profile = to.camera_profile.clone();
    if !what.white_balance {
        e.wb = to.wb;
    }
    if !what.geometry {
        e.geometry = to.geometry;
    }
    if !what.lens {
        e.lens = to.lens;
    }
    e.masks = if what.masks { e.masks.into_iter().map(Mask::for_another_photo).collect() } else { to.masks.clone() };
    e
}

/// Settings to paste on photos of the library.
#[derive(Clone, Debug, PartialEq)]
pub struct Batch {
    pub photos: Vec<(Id, PathBuf)>,
    pub from: Edit,
    pub what: Paste,
}

impl Batch {
    pub fn on(&self, to: &Edit) -> Edit {
        paste(&self.from, to, self.what)
    }

    /// What has to be found on each photo.
    pub fn areas(&self) -> Vec<Area> {
        let mut all = vec![];
        for s in self.from.masks.iter().filter(|_| self.what.masks).flat_map(Mask::shapes) {
            if let Shape::Auto { target, .. } = s
                && !all.contains(target)
            {
                all.push(*target);
            }
        }
        all
    }
}

/// Groups of settings reset together.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Look,
    WhiteBalance,
    Light,
    /// Vibrance and saturation.
    Intensity,
    /// Texture and clarity.
    Relief,
    Curves,
    Colors,
    Grading,
    Detail,
    Noise,
    Lens,
}

impl Section {
    /// Copies the settings of the section.
    pub fn copy(self, from: &Edit, to: &mut Edit) {
        let (a, b) = (&from.tone, &mut to.tone);
        match self {
            Section::Look => to.look = from.look,
            Section::WhiteBalance => to.wb = from.wb,
            Section::Light => {
                (b.exposure, b.contrast, b.highlights) = (a.exposure, a.contrast, a.highlights);
                (b.shadows, b.whites, b.blacks) = (a.shadows, a.whites, a.blacks);
            }
            Section::Intensity => (b.saturation, to.vibrance) = (a.saturation, from.vibrance),
            Section::Relief => (b.texture, b.clarity) = (a.texture, a.clarity),
            Section::Curves => to.curves = from.curves.clone(),
            Section::Colors => to.bands = from.bands,
            Section::Grading => to.grading = from.grading,
            Section::Detail => to.sharpen = from.sharpen,
            Section::Noise => (to.noise_luma, to.noise_color) = (from.noise_luma, from.noise_color),
            Section::Lens => to.lens = from.lens,
        }
    }

    pub fn modified(self, e: &Edit, start: &Edit) -> bool {
        let mut t = e.clone();
        t.masks = vec![];
        let before = t.clone();
        self.copy(start, &mut t);
        t != before
    }
}

/// Tabs of the adjustment panel. For a mask, each one holds a single group of settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Page {
    #[default]
    Light,
    Color,
    Detail,
}

impl Page {
    pub const ALL: [Page; 3] = [Page::Light, Page::Color, Page::Detail];

    /// Groups shown for the whole photo.
    pub fn sections(self) -> &'static [Section] {
        match self {
            Page::Light => &[Section::Look, Section::Light, Section::Curves],
            Page::Color => &[Section::WhiteBalance, Section::Intensity, Section::Colors, Section::Grading],
            Page::Detail => &[Section::Relief, Section::Detail, Section::Noise, Section::Lens],
        }
    }

    pub fn modified(self, e: &Edit, start: &Edit) -> bool {
        self.sections().iter().any(|s| s.modified(e, start))
    }

    /// Puts the settings of a mask back to zero, not its shape.
    pub fn reset_mask(self, m: &mut Mask) {
        let t = &mut m.tone;
        match self {
            Page::Light => {
                (t.exposure, t.contrast, t.highlights) = (0.0, 0.0, 0.0);
                (t.shadows, t.whites, t.blacks) = (0.0, 0.0, 0.0);
            }
            Page::Color => (m.temp, m.tint, t.saturation) = (0.0, 0.0, 0.0),
            Page::Detail => (t.texture, t.clarity) = (0.0, 0.0),
        }
    }

    pub fn modified_mask(self, m: &Mask) -> bool {
        let mut t = Mask { shape: crate::params::Shape::Brush { strokes: vec![] }, parts: vec![], ..m.clone() };
        let before = t.clone();
        self.reset_mask(&mut t);
        t != before
    }
}

pub fn cropped(g: &Geometry) -> bool {
    *g != Geometry::default()
}

/// Name for a copy or a new mask, unused so far.
pub fn free_name(masks: &[Mask], base: &str) -> String {
    let taken = |n: &str| masks.iter().any(|m| m.name == n);
    if !taken(base) {
        return base.to_owned();
    }
    (2..).map(|i| format!("{base} {i}")).find(|n| !taken(n)).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{Look, WhiteBalance};

    fn session() -> Session {
        Session::new(1, Step { edit: Edit::default(), saved: false })
    }

    #[test]
    fn a_drag_is_one_entry_saved_at_release() {
        let mut s = session();
        for i in 1..=20 {
            s.edit.tone.exposure = i as f32 * 0.1;
            assert_eq!(s.observe(i as f64 * 0.1, true), None);
        }
        let saved = s.observe(2.1, false).expect("released");
        assert_eq!(saved.edit.tone.exposure, 2.0);
        assert!(saved.saved);
        assert_eq!(s.observe(9.0, false), None);
        let undone = s.undo().unwrap();
        assert_eq!(undone, Step { edit: Edit::default(), saved: false }, "back to a photo never edited");
        assert!(!s.can_undo());
        assert_eq!(s.redo().unwrap().edit.tone.exposure, 2.0);
    }

    #[test]
    fn keyboard_changes_are_grouped_until_a_pause() {
        let mut s = session();
        s.edit.tone.contrast = 1.0;
        assert_eq!(s.observe(1.0, false), None);
        s.edit.tone.contrast = 2.0;
        assert_eq!(s.observe(1.4, false), None);
        assert_eq!(s.observe(1.8, false), None);
        assert_eq!(s.observe(2.1, false).unwrap().edit.tone.contrast, 2.0);
        s.undo();
        assert_eq!(s.edit.tone.contrast, 0.0);
    }

    #[test]
    fn undo_during_a_change_keeps_it_for_redo() {
        let mut s = session();
        s.edit.vibrance = 10.0;
        s.observe(0.0, true);
        assert!(s.can_undo());
        assert!(!s.undo().unwrap().saved);
        assert_eq!(s.redo().unwrap().edit.vibrance, 10.0);
        // A new change forgets what could be redone.
        s.undo();
        s.edit.vibrance = 5.0;
        assert!(s.commit().is_some());
        assert!(!s.can_redo());
    }

    #[test]
    fn external_settings_can_be_undone() {
        let mut s = session();
        s.edit.vibrance = 10.0;
        s.commit();
        s.adopt(Step { edit: Edit { sharpen: 30.0, ..Default::default() }, saved: true });
        assert_eq!((s.edit.vibrance, s.edit.sharpen), (0.0, 30.0));
        assert!(!s.pending());
        assert_eq!(s.undo().unwrap().edit.vibrance, 10.0);
    }

    #[test]
    fn reset_returns_to_the_unedited_photo() {
        let mut s = session();
        assert_eq!(s.reset(Edit::default()), None);
        s.edit.vibrance = 10.0;
        let r = s.reset(Edit { look: Look::Neutral, ..Default::default() }).unwrap();
        assert!(!r.saved);
        assert_eq!(s.undo().unwrap().edit.vibrance, 10.0);
    }

    #[test]
    fn history_is_bounded() {
        let mut s = session();
        for i in 0..STEPS + 50 {
            s.edit.vibrance = i as f32 + 1.0;
            s.commit();
        }
        assert_eq!(s.steps.len(), STEPS);
        assert_eq!(s.edit.vibrance, (STEPS + 50) as f32);
        while s.undo().is_some() {}
        assert_eq!(s.edit.vibrance, 51.0);
    }

    #[test]
    fn paste_keeps_what_belongs_to_the_photo() {
        let mut from = Edit { wb: WhiteBalance::Custom { temp: 4000.0, tint: 5.0 }, vibrance: 20.0, ..Default::default() };
        from.geometry.angle = 3.0;
        from.masks.push(Mask::new("a", crate::params::Shape::Brush { strokes: vec![] }));
        let to = Edit { sharpen: 12.0, ..Default::default() };
        let e = paste(&from, &to, Paste::default());
        assert_eq!((e.vibrance, e.sharpen, e.wb), (20.0, 0.0, from.wb));
        assert_eq!((e.geometry, e.masks.len()), (to.geometry, 0));
        let e = paste(&from, &to, Paste { white_balance: false, geometry: true, lens: false, masks: true });
        assert_eq!((e.wb, e.geometry.angle, e.masks.len()), (WhiteBalance::AsShot, 3.0, 1));
    }

    #[test]
    fn sections_reset_only_their_settings() {
        let start = Edit::default();
        let mut e = start.clone();
        e.tone.exposure = 1.0;
        e.tone.clarity = 5.0;
        assert!(Section::Light.modified(&e, &start) && Section::Relief.modified(&e, &start));
        assert!(!Section::Intensity.modified(&e, &start));
        assert!(Page::Light.modified(&e, &start) && Page::Detail.modified(&e, &start) && !Page::Color.modified(&e, &start));
        assert!(!Section::Curves.modified(&e, &start));
        Section::Light.copy(&start, &mut e);
        assert_eq!((e.tone.exposure, e.tone.clarity), (0.0, 5.0));
    }

    #[test]
    fn every_setting_of_a_mask_belongs_to_one_tab() {
        let clean = Mask::new("a", crate::params::Shape::Linear { from: [0.0, 0.0], to: [1.0, 1.0] });
        let mut m = clean.clone();
        let t = &mut m.tone;
        for v in [&mut t.exposure, &mut t.contrast, &mut t.highlights, &mut t.shadows, &mut t.whites, &mut t.blacks, &mut t.texture, &mut t.clarity, &mut t.saturation] {
            *v = 1.0;
        }
        (m.temp, m.tint) = (1.0, 1.0);
        for p in Page::ALL {
            assert!(p.modified_mask(&m));
            p.reset_mask(&mut m);
            assert!(!p.modified_mask(&m));
        }
        assert_eq!(m, clean);
    }

    #[test]
    fn a_found_area_goes_through_the_history() {
        let found = Coverage::new(2, 1, &[1.0, 0.0]);
        let auto = |c: &Coverage| Mask::new("a", Shape::Auto { target: Area::Sky, coverage: c.clone() });
        let mut from = Edit::default();
        from.masks.push(auto(&found));
        let pasted = paste(&from, &Edit::default(), Paste { masks: true, ..Paste::default() });
        assert!(pasted.masks[0].shape.is_pending(), "that of another photo is not kept");
        let mut s = Session::new(1, Step { edit: Edit::default(), saved: false });
        s.edit = pasted;
        s.commit();
        s.edit.vibrance = 10.0;
        s.commit();
        assert!(s.fill(Area::Subject, &found).is_none() && s.edit.masks[0].shape.is_pending());
        assert_eq!(s.fill(Area::Sky, &found).unwrap().edit, s.edit);
        assert!(!s.pending() && s.edit.masks == from.masks);
        s.undo();
        assert_eq!((s.edit.masks.clone(), s.edit.vibrance), (from.masks, 0.0));
        assert!(s.can_redo());
    }
}
