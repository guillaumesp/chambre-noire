//! What the library tab lists, which photos are selected, and the one shown large.
use super::tree::Tree;
use crate::catalog::fold;
use crate::collections::path;
use crate::core::{Facets, Filter, Id, Node, NodeKind, Photo, Request, Sort, SortKey};
use crate::sidecar::{Flag, Label, Marks};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Place {
    #[default]
    All,
    /// A collection, or a group with the photos of all its collections.
    Node(Id),
    /// The photos of the last import of this session.
    Import,
}

/// What the last import was about.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Batch {
    ids: Vec<Id>,
    /// Those still in the library, and the rejected ones among them.
    pub photos: usize,
    pub rejected: usize,
}

impl Place {
    fn node(self) -> Option<Id> {
        match self {
            Place::All | Place::Import => None,
            Place::Node(n) => Some(n),
        }
    }
}

/// Changes made to the library from here, to cancel them one after the other.
#[derive(Default)]
pub struct History {
    /// Journal entries still in force, the latest last.
    pub done: Vec<Id>,
    /// Cancelled ones: cancellation, then original entry.
    pub undone: Vec<(Id, Id)>,
    /// Photo whose flag an entry changed, to come back to it.
    pub flagged: HashMap<Id, Id>,
}

impl History {
    pub fn push(&mut self, entry: Id) {
        self.done.push(entry);
        self.undone.clear();
    }

    pub fn cancelled(&mut self, entry: Id, by: Id) {
        self.done.retain(|e| *e != entry);
        self.undone.push((by, entry));
    }

    pub fn restored(&mut self, by: Id, entry: Id) {
        self.undone.retain(|u| u.0 != by);
        self.done.push(entry);
    }
}

// ---------------------------------------------------------------- filters

#[derive(Clone, Debug, PartialEq)]
pub struct Filters {
    pub text: String,
    /// Shown ones.
    pub flags: BTreeSet<FlagKind>,
    /// Minimum, 0 for all.
    pub rating: u8,
    /// Empty for all, as the next ones.
    pub camera: String,
    pub lens: String,
    pub iso: Option<u32>,
    pub keyword: String,
    pub label: Label,
    /// As typed, see [`day`].
    pub from: String,
    pub to: String,
}

/// [`Flag`] in the order of the buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FlagKind {
    Picked,
    None,
    Rejected,
}

impl FlagKind {
    pub const ALL: [FlagKind; 3] = [FlagKind::Picked, FlagKind::None, FlagKind::Rejected];

    pub fn flag(self) -> Flag {
        match self {
            FlagKind::Picked => Flag::Picked,
            FlagKind::None => Flag::None,
            FlagKind::Rejected => Flag::Rejected,
        }
    }
}

impl Default for Filters {
    fn default() -> Self {
        Filters {
            text: String::new(),
            flags: [FlagKind::Picked, FlagKind::None].into(),
            rating: 0,
            camera: String::new(),
            lens: String::new(),
            iso: None,
            keyword: String::new(),
            label: Label::None,
            from: String::new(),
            to: String::new(),
        }
    }
}

/// A date typed as 14/07/2025, 07/2025, 2025 or 2025-07-14, for comparisons with
/// `YYYY-MM-DD`. `None` if it is not one.
pub fn day(text: &str, end: bool) -> Option<String> {
    let parts: Vec<&str> = text.trim().split(['/', '-', '.', ' ']).filter(|p| !p.is_empty()).collect();
    let (y, m, d) = match parts[..] {
        [y] => (y, None, None),
        [y, m] if y.len() == 4 => (y, Some(m), None),
        [m, y] => (y, Some(m), None),
        [y, m, d] if y.len() == 4 => (y, Some(m), Some(d)),
        [d, m, y] => (y, Some(m), Some(d)),
        _ => return None,
    };
    let number = |s: Option<&str>, max: u32| match s {
        None => Some(if end { max } else { 1 }),
        Some(s) if s.len() <= 2 => s.parse().ok().filter(|n| (1..=max).contains(n)),
        Some(_) => None,
    };
    let year: u32 = y.parse().ok().filter(|_| y.len() == 4)?;
    Some(format!("{year:04}-{:02}-{:02}", number(m, 12)?, number(d, 31)?))
}

impl Filters {
    /// Those behind "Plus de filtres".
    pub fn extra(&self) -> usize {
        let text = [&self.camera, &self.lens, &self.keyword].iter().filter(|t| !t.is_empty()).count();
        let days = [(&self.from, false), (&self.to, true)].iter().filter(|d| day(d.0, d.1).is_some()).count();
        text + self.iso.is_some() as usize + (self.label != Label::None) as usize + days
    }

    pub fn active(&self) -> usize {
        self.extra() + !self.text.trim().is_empty() as usize + (self.flags != Filters::default().flags) as usize + (self.rating > 0) as usize
    }

    pub fn build(&self, node: Option<Id>) -> Filter {
        let some = |s: &str| if s.is_empty() { vec![] } else { vec![s.to_owned()] };
        Filter {
            // No flag at all shows nothing, whereas an empty list means the default.
            ids: self.flags.is_empty().then(Vec::new),
            node,
            text: Some(self.text.trim().to_owned()).filter(|t| !t.is_empty()),
            from: day(&self.from, false),
            to: day(&self.to, true),
            cameras: some(&self.camera),
            lenses: some(&self.lens),
            iso_min: self.iso,
            iso_max: self.iso,
            rating_min: (self.rating > 0).then_some(self.rating),
            flags: self.flags.iter().map(|f| f.flag()).collect(),
            labels: if self.label == Label::None { vec![] } else { vec![self.label] },
            keywords: some(&self.keyword),
            ..Default::default()
        }
    }

    /// Whether marks just changed keep a photo in the list, until the catalogue answers.
    fn keeps(&self, p: &Photo) -> bool {
        let m = &p.marks;
        let all = || fold(&format!("{} {}", p.name, m.keywords.join(" ")));
        self.flags.iter().any(|f| f.flag() == m.flag)
            && m.rating >= self.rating
            && (self.label == Label::None || self.label == m.label)
            && (self.keyword.is_empty() || m.keywords.iter().any(|k| fold(k) == fold(&self.keyword)))
            && self.text.split_whitespace().all(|w| all().contains(&fold(w)))
    }
}

// ---------------------------------------------------------------- marks

/// Change of the marks of photos; what is absent stays.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mark {
    pub rating: Option<u8>,
    pub flag: Option<Flag>,
    pub label: Option<Label>,
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

impl Mark {
    pub fn flag(f: Flag) -> Mark {
        Mark { flag: Some(f), ..Default::default() }
    }
    pub fn rating(n: u8) -> Mark {
        Mark { rating: Some(n), ..Default::default() }
    }
    pub fn label(l: Label) -> Mark {
        Mark { label: Some(l), ..Default::default() }
    }
    /// Tags separated by commas.
    pub fn add(text: &str, known: &[(String, usize)]) -> Mark {
        let tags = text.split(',').map(str::trim).filter(|t| !t.is_empty());
        // As already written elsewhere.
        let spelled = |t: &str| known.iter().find(|k| fold(&k.0) == fold(t)).map_or(t, |k| &k.0).to_owned();
        Mark { add: tags.map(spelled).collect(), ..Default::default() }
    }
    pub fn remove(tag: &str) -> Mark {
        Mark { remove: vec![tag.to_owned()], ..Default::default() }
    }

    fn apply(&self, m: &mut Marks) {
        m.rating = self.rating.unwrap_or(m.rating);
        m.flag = self.flag.unwrap_or(m.flag);
        m.label = self.label.unwrap_or(m.label);
        m.keywords.retain(|k| !self.remove.iter().any(|r| fold(r) == fold(k)));
        for k in &self.add {
            if !m.keywords.iter().any(|x| fold(x) == fold(k)) {
                m.keywords.push(k.clone());
            }
        }
    }

    pub fn request(self, ids: Vec<Id>) -> Request {
        Request::Mark {
            photos: ids.into(),
            rating: self.rating,
            flag: self.flag,
            label: self.label,
            add_keywords: self.add,
            remove_keywords: self.remove,
        }
    }

    /// What was done to `n` photos, in French.
    pub fn describe(&self, n: usize) -> String {
        let s = if n > 1 { "s" } else { "" };
        let on = format!("{n} photo{s}");
        match (self.flag, self.rating, self.label) {
            (Some(Flag::Picked), ..) => format!("{on} retenue{s}"),
            (Some(Flag::Rejected), ..) => format!("{on} rejetée{s}"),
            (Some(Flag::None), ..) => format!("Drapeau enlevé : {on}"),
            (_, Some(0), _) => format!("Note enlevée : {on}"),
            (_, Some(r), _) => format!("Note {r} : {on}"),
            (.., Some(Label::None)) => format!("Couleur enlevée : {on}"),
            (.., Some(l)) => format!("Couleur {} : {on}", label_name(l).to_lowercase()),
            _ if !self.remove.is_empty() => format!("Tag « {} » retiré : {on}", self.remove.join(", ")),
            _ => format!("Tag « {} » ajouté : {on}", self.add.join(", ")),
        }
    }
}

pub const LABELS: [(Label, &str); 5] =
    [(Label::Red, "Rouge"), (Label::Yellow, "Jaune"), (Label::Green, "Vert"), (Label::Blue, "Bleu"), (Label::Purple, "Violet")];

pub fn label_name(l: Label) -> &'static str {
    LABELS.iter().find(|x| x.0 == l).map_or("Aucune", |x| x.1)
}

/// Marks of the photos concerned by the panel; `None` where they differ.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub photos: Vec<Id>,
    pub flag: Option<Flag>,
    pub rating: Option<u8>,
    pub label: Option<Label>,
    /// With the number of photos having each.
    pub tags: Vec<(String, usize)>,
}

fn summary<'a>(photos: impl Iterator<Item = &'a Photo>) -> Summary {
    let mut out = Summary::default();
    let mut tags: BTreeMap<String, (String, usize)> = BTreeMap::new();
    for p in photos {
        let m = &p.marks;
        if out.photos.is_empty() {
            (out.flag, out.rating, out.label) = (Some(m.flag), Some(m.rating), Some(m.label));
        }
        out.flag = out.flag.filter(|f| *f == m.flag);
        out.rating = out.rating.filter(|r| *r == m.rating);
        out.label = out.label.filter(|l| *l == m.label);
        for k in &m.keywords {
            tags.entry(fold(k)).or_insert_with(|| (k.clone(), 0)).1 += 1;
        }
        out.photos.push(p.id);
    }
    out.tags = tags.into_values().collect();
    out
}

// ---------------------------------------------------------------- library

/// Where the grid scrolls at the next frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
    Top,
    /// Just enough to see this photo.
    To(Id),
}

#[derive(Default)]
pub struct Library {
    pub place: Place,
    pub import: Option<Batch>,
    /// Collections and groups, each group followed by its contents.
    pub nodes: Vec<Node>,
    /// The list of collections has been received.
    pub known: bool,
    pub tree: Tree,
    pub history: History,
    /// Cameras, lenses, tags of the whole library.
    pub facets: Option<Facets>,
    pub photos: Vec<Photo>,
    pub sort: Sort,
    pub filters: Filters,
    /// Second row of filters.
    pub more: bool,
    pub selected: BTreeSet<Id>,
    /// Start of a selection extended with the shift key.
    anchor: Option<Id>,
    pub loaded: bool,
    /// Photo shown large instead of the grid.
    pub large: Option<Id>,
    /// Long side of the large image on screen, in pixels.
    pub pixels: u32,
    /// Brings the current photo into view in the strip.
    pub reveal: bool,
    pub scroll: Option<Scroll>,
    /// First photo visible in the grid, and number of columns.
    pub top: (usize, usize),
    /// Photo to show again once it is back in the list.
    pub back_to: Option<Id>,
    /// Tag being typed.
    pub tag: String,
    /// Collections holding a photo, once known.
    pub inside: Option<(Id, Option<Vec<Id>>)>,
    summary: Option<Summary>,
}

impl Library {
    pub fn sorted(sort: Sort) -> Library {
        Library { sort, ..Default::default() }
    }

    pub fn request(&self) -> Request {
        self.request_for(self.place)
    }

    /// Manual order only exists in a collection.
    pub fn sort_for(&self, place: Place) -> Sort {
        let manual = self.nodes.iter().any(|n| place == Place::Node(n.id) && n.kind == NodeKind::Collection);
        match self.sort.key {
            SortKey::Manual if !manual => Sort { key: SortKey::Date, ..self.sort },
            _ => self.sort,
        }
    }

    /// The photos of a place, sorted and filtered as those on screen.
    pub fn request_for(&self, place: Place) -> Request {
        let mut filter = self.filters.build(place.node());
        if let (Place::Import, None, Some(b)) = (place, &filter.ids, &self.import) {
            filter.ids = Some(b.ids.clone());
        }
        Request::Photos { filter, sort: self.sort_for(place), offset: 0, limit: None }
    }

    /// Shows the photos of an import, whatever was filtered before.
    pub fn show_import(&mut self, ids: Vec<Id>) {
        self.import = Some(Batch { photos: ids.len(), ids, rejected: 0 });
        self.filters = Filters::default();
        if self.place == Place::Import {
            self.place = Place::All; // another import: starts again from the top
        }
        self.go(Place::Import);
    }

    /// To know what became of the photos of the import shown.
    pub fn import_request(&self) -> Option<Request> {
        let b = self.import.as_ref().filter(|_| self.place == Place::Import)?;
        let filter = Filter { ids: Some(b.ids.clone()), flags: FlagKind::ALL.map(FlagKind::flag).into(), ..Default::default() };
        Some(Request::Photos { filter, sort: Sort::default(), offset: 0, limit: None })
    }

    pub fn set_import(&mut self, photos: &[Photo]) {
        if let Some(b) = &mut self.import {
            b.photos = photos.len();
            b.rejected = photos.iter().filter(|p| p.marks.flag == Flag::Rejected).count();
        }
    }

    /// Photos of the place without any filter.
    pub fn total(&self) -> usize {
        match self.place {
            Place::All => self.facets.as_ref().map_or(self.photos.len(), |f| f.total),
            Place::Node(_) => self.node().map_or(self.photos.len(), |n| n.photos),
            Place::Import => self.import.as_ref().map_or(0, |b| b.photos),
        }
        .max(self.photos.len())
    }

    pub fn title(&self) -> String {
        match self.place {
            Place::All => "Toutes les photos".into(),
            Place::Node(n) => path(&self.nodes, n),
            Place::Import => "Dernier import".into(),
        }
    }

    /// The collection or group shown.
    pub fn node(&self) -> Option<&Node> {
        self.nodes.iter().find(|n| self.place == Place::Node(n.id))
    }

    pub fn at(&self, id: Id) -> Option<usize> {
        self.photos.iter().position(|p| p.id == id)
    }

    pub fn photo(&self, id: Id) -> Option<&Photo> {
        self.photos.iter().find(|p| p.id == id)
    }

    pub fn go(&mut self, place: Place) {
        if self.place != place {
            self.place = place;
            self.loaded = false;
            self.select([]);
            self.scroll = Some(Scroll::Top);
        }
        self.close();
    }

    pub fn set_photos(&mut self, photos: Vec<Photo>) {
        self.loaded = true;
        self.replace(photos);
        if let Some(id) = self.back_to.take()
            && self.at(id).is_some()
        {
            self.select([id]);
            self.scroll = Some(Scroll::To(id));
            self.anchor = Some(id);
            if self.large.is_some() {
                self.open(id);
            }
        }
    }

    /// The selection loses the photos that left. The next one takes the place of the photo
    /// shown large, or the previous one at the end.
    fn replace(&mut self, photos: Vec<Photo>) {
        let old = std::mem::replace(&mut self.photos, photos);
        let here: BTreeSet<Id> = self.photos.iter().map(|p| p.id).collect();
        self.selected.retain(|i| here.contains(i));
        self.summary = None;
        if let Some(id) = self.large.filter(|id| !here.contains(id)) {
            let at = old.iter().position(|p| p.id == id).unwrap_or(0);
            let next = old[at..].iter().chain(old[..at].iter().rev()).find(|p| here.contains(&p.id)).map(|p| p.id);
            match next {
                Some(n) => self.open(n),
                None => self.large = None,
            }
        }
    }

    /// Applies a change at once, without waiting for the catalogue. Returns how many photos
    /// left the list.
    pub fn mark(&mut self, ids: &[Id], m: &Mark) -> usize {
        let ids: BTreeSet<Id> = ids.iter().copied().collect();
        let mut photos = self.photos.clone();
        photos.iter_mut().filter(|p| ids.contains(&p.id)).for_each(|p| m.apply(&mut p.marks));
        photos.retain(|p| !ids.contains(&p.id) || self.filters.keeps(p));
        let gone = self.photos.len() - photos.len();
        self.replace(photos);
        gone
    }

    /// Returns true if the place shown disappeared.
    pub fn set_nodes(&mut self, nodes: Vec<Node>) -> bool {
        self.nodes = nodes;
        self.known = true;
        self.inside = None;
        self.tree.check(&self.nodes);
        let there = !matches!(self.place, Place::Node(_)) || self.node().is_some();
        if !there {
            self.go(Place::All);
        }
        !there
    }

    // -------------------------------------------------------------- selection

    fn select(&mut self, ids: impl IntoIterator<Item = Id>) {
        self.selected = ids.into_iter().collect();
        self.anchor = None;
        self.summary = None;
    }

    pub fn unselect(&mut self) {
        self.select([]);
    }

    pub fn click(&mut self, id: Id, toggle: bool, extend: bool) {
        self.summary = None;
        if let (true, Some(a), Some(b)) = (extend, self.anchor.and_then(|a| self.at(a)), self.at(id)) {
            if !toggle {
                self.selected.clear();
            }
            self.selected.extend(self.photos[a.min(b)..=a.max(b)].iter().map(|p| p.id));
            return;
        }
        if toggle {
            if !self.selected.remove(&id) {
                self.selected.insert(id);
            }
        } else {
            self.selected = [id].into();
        }
        self.anchor = Some(id);
    }

    pub fn select_all(&mut self) {
        self.selected = self.photos.iter().map(|p| p.id).collect();
        self.summary = None;
    }

    /// The selected photos in the order shown, or all of them if none is selected.
    pub fn chosen(&self) -> Vec<Photo> {
        let all = self.selected.is_empty();
        self.photos.iter().filter(|p| all || self.selected.contains(&p.id)).cloned().collect()
    }

    /// Marks of the selection.
    pub fn summary(&mut self) -> &Summary {
        let (photos, selected) = (&self.photos, &self.selected);
        self.summary.get_or_insert_with(|| summary(photos.iter().filter(|p| selected.contains(&p.id))))
    }

    // -------------------------------------------------------------- large view

    /// Shows a photo large; it becomes the selection.
    pub fn open(&mut self, id: Id) {
        self.large = Some(id);
        self.reveal = true;
        self.select([id]);
        self.anchor = Some(id);
    }

    /// Back to the grid.
    pub fn close(&mut self) {
        if let Some(id) = self.large.take() {
            self.scroll = Some(Scroll::To(id));
        }
    }

    pub fn step(&mut self, by: isize) {
        let at = self.large.and_then(|id| self.at(id));
        if let Some(p) = at.and_then(|a| self.photos.get(a.checked_add_signed(by)?)) {
            self.open(p.id);
        }
    }

    /// The photo shown large, then those to prepare: next, previous, the one after.
    pub fn around(&self) -> Vec<&Photo> {
        let Some(at) = self.large.and_then(|id| self.at(id)) else { return vec![] };
        [0, 1, -1, 2].iter().filter_map(|d| self.photos.get(at.checked_add_signed(*d)?)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library() -> Library {
        let photo = |id| Photo {
            id,
            path: String::new(),
            name: format!("{id}"),
            shot: Default::default(),
            marks: Default::default(),
            edited: false,
            automatic: false,
            missing: false,
        };
        let mut l = Library::default();
        l.set_photos([5, 3, 9, 1, 7].map(photo).to_vec());
        l
    }

    fn chosen(l: &Library) -> Vec<Id> {
        l.chosen().iter().map(|p| p.id).collect()
    }

    #[test]
    fn clicks_select_as_in_a_file_manager() {
        let mut l = library();
        assert_eq!(chosen(&l), [5, 3, 9, 1, 7]);
        l.click(3, false, false);
        l.click(1, false, true);
        assert_eq!(chosen(&l), [3, 9, 1]);
        l.click(9, true, false);
        l.click(7, true, false);
        assert_eq!(chosen(&l), [3, 1, 7]);
        l.click(5, false, false);
        assert_eq!(chosen(&l), [5]);
        let left = l.photos[2..].to_vec();
        l.set_photos(left);
        assert!(l.selected.is_empty(), "photos that left are no longer selected");
    }

    #[test]
    fn a_deleted_collection_gives_way_to_the_whole_library() {
        let mut l = library();
        l.go(Place::Node(4));
        assert!(l.set_nodes(vec![]));
        assert_eq!((l.place, l.loaded), (Place::All, false));
    }

    #[test]
    fn a_rejected_photo_gives_way_to_its_neighbour() {
        let mut l = library();
        let reject = Mark::flag(Flag::Rejected);
        l.open(3);
        assert_eq!(l.mark(&[3], &reject), 1);
        assert_eq!((l.large, chosen(&l)), (Some(9), vec![9]));
        l.open(7);
        l.mark(&[7], &reject);
        assert_eq!(l.large, Some(1), "the last one: the previous");
        l.mark(&[5, 9], &reject);
        assert_eq!(l.large, Some(1));
        l.mark(&[1], &reject);
        assert_eq!((l.large, l.photos.len()), (None, 0));
        // Undone: the photo is back, and shown.
        let mut l = library();
        let all = l.photos.clone();
        l.open(3);
        l.mark(&[3], &reject);
        l.back_to = Some(3);
        l.set_photos(all);
        assert_eq!((l.large, l.back_to), (Some(3), None));
        // Rejected ones are shown: nothing moves.
        l.filters.flags.insert(FlagKind::Rejected);
        assert_eq!((l.mark(&[3], &reject), l.large), (0, Some(3)));
    }

    #[test]
    fn mixed_marks_are_told_apart() {
        let mut l = library();
        l.mark(&[3, 9], &Mark { rating: Some(4), ..Mark::add("Mer, Forêt", &[]) });
        l.mark(&[9], &Mark::add("mer,Île", &[("île".into(), 3)]));
        l.click(3, false, false);
        l.click(9, true, false);
        let s = l.summary().clone();
        assert_eq!((s.rating, s.flag, s.photos.len()), (Some(4), Some(Flag::None), 2));
        assert_eq!(s.tags, [("Forêt".to_owned(), 2), ("île".to_owned(), 1), ("Mer".to_owned(), 2)]);
        l.click(1, true, false);
        assert_eq!((l.summary().rating, l.summary().label), (None, Some(Label::None)));
    }

    #[test]
    fn dates_are_typed_in_several_ways() {
        let both = |t| (day(t, false), day(t, true));
        let of = |a: &str, b: &str| (Some(a.to_owned()), Some(b.to_owned()));
        assert_eq!(both("14/7/2025"), of("2025-07-14", "2025-07-14"));
        assert_eq!(both(" 2025-07-14 "), of("2025-07-14", "2025-07-14"));
        assert_eq!(both("07/2025"), of("2025-07-01", "2025-07-31"));
        assert_eq!(both("2025"), of("2025-01-01", "2025-12-31"));
        for bad in ["", "14", "14/7", "32/01/2025", "1/13/2025", "abc", "1/2/3/2025", "2025-007"] {
            assert_eq!(both(bad), (None, None), "{bad}");
        }
    }

    #[test]
    fn active_filters_are_counted() {
        let mut f = Filters::default();
        assert_eq!((f.active(), f.build(None).flags.len(), f.build(None).ids), (0, 2, None));
        f.text = "  ".into();
        f.from = "20".into();
        assert_eq!(f.active(), 0, "not filters yet");
        (f.text, f.from, f.rating, f.iso) = ("a".into(), "2025".into(), 3, Some(100));
        assert_eq!((f.active(), f.extra()), (4, 2));
        f.flags.clear();
        assert_eq!(f.build(None).ids, Some(vec![]), "nothing to show");
    }
}
