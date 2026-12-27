//! What the list of collections shows, and where a dragged element may land.
use crate::catalog::fold;
use crate::core::{Id, Node, NodeKind};
use std::collections::BTreeSet;

/// What the pointer carries.
#[derive(Clone, Debug, PartialEq)]
pub enum Dragged {
    Photos(Vec<Id>),
    Node(Id),
}

/// Name being typed in the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub what: Naming,
    pub text: String,
    /// The text field still has to take the keyboard.
    pub fresh: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Naming {
    New { kind: NodeKind, parent: Option<Id> },
    Rename(Id),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reveal {
    Draft,
    Node(Id),
}

#[derive(Default)]
pub struct Tree {
    pub draft: Option<Draft>,
    pub reveal: Option<Reveal>,
    /// Scrolling position, and height of the visible part.
    pub offset: f32,
    pub height: f32,
    /// Folded group under what is dragged, and since when.
    pub waiting: Option<(Id, f64)>,
}

impl Tree {
    pub fn name(&mut self, what: Naming, text: String) {
        self.draft = Some(Draft { what, text, fresh: true });
        self.reveal = Some(Reveal::Draft);
    }

    /// Gives up a name whose place no longer exists.
    pub fn check(&mut self, nodes: &[Node]) {
        let there = |id: Id| nodes.iter().any(|n| n.id == id);
        let ok = |d: &Draft| match d.what {
            Naming::New { parent, .. } => parent.is_none_or(there),
            Naming::Rename(id) => there(id),
        };
        self.draft.take_if(|d| !ok(d));
    }
}

impl Draft {
    /// Why this name cannot be used, in French; an empty one is only incomplete.
    pub fn problem(&self, nodes: &[Node]) -> Option<String> {
        let (parent, itself) = match self.what {
            Naming::New { parent, .. } => (parent, None),
            Naming::Rename(id) => (nodes.iter().find(|n| n.id == id)?.parent, Some(id)),
        };
        taken(nodes, &self.text, parent, itself)
    }
}

fn taken(nodes: &[Node], name: &str, parent: Option<Id>, itself: Option<Id>) -> Option<String> {
    let name = name.trim();
    let same = |n: &Node| n.parent == parent && Some(n.id) != itself && fold(&n.name) == fold(name);
    nodes.iter().any(same).then(|| format!("« {name} » existe déjà à cet endroit."))
}

/// One line of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    /// Position in the nodes.
    Node { at: usize, depth: usize },
    /// Field for the name of a new element, where it will be.
    Draft { kind: NodeKind, depth: usize },
}

/// Lines to show, without the contents of folded groups.
pub fn lines(nodes: &[Node], open: &BTreeSet<Id>, draft: Option<Naming>) -> Vec<Line> {
    let new = match draft {
        Some(Naming::New { kind, parent }) => Some((kind, parent)),
        _ => None,
    };
    let mut out = vec![];
    // Groups around the current node, and whether their contents show.
    let mut around: Vec<(Id, bool)> = vec![];
    let close = |out: &mut Vec<Line>, around: &mut Vec<(Id, bool)>| {
        let depth = around.len();
        if let Some((group, true)) = around.pop()
            && let Some((kind, parent)) = new
            && parent == Some(group)
        {
            out.push(Line::Draft { kind, depth });
        }
    };
    for (at, n) in nodes.iter().enumerate() {
        while around.last().is_some_and(|g| n.parent != Some(g.0)) {
            close(&mut out, &mut around);
        }
        let visible = around.last().is_none_or(|g| g.1);
        if visible {
            out.push(Line::Node { at, depth: around.len() });
        }
        if n.kind == NodeKind::Group {
            around.push((n.id, visible && open.contains(&n.id)));
        }
    }
    while !around.is_empty() {
        close(&mut out, &mut around);
    }
    if let Some((kind, None)) = new {
        out.push(Line::Draft { kind, depth: 0 });
    }
    out
}

/// Groups a node is in, the closest first.
pub fn ancestors(nodes: &[Node], id: Id) -> Vec<Id> {
    let parent = |id: Id| nodes.iter().find(|n| n.id == id).and_then(|n| n.parent);
    std::iter::successors(parent(id), |&p| parent(p)).collect()
}

/// Part of a line the pointer is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    Above,
    Inside,
    Below,
}

impl Zone {
    /// `y`: from 0 at the top of the line to 1.
    pub fn at(kind: NodeKind, y: f32) -> Zone {
        match kind {
            NodeKind::Group if (0.25..=0.75).contains(&y) => Zone::Inside,
            _ if y < 0.5 => Zone::Above,
            _ => Zone::Below,
        }
    }
}

/// Place in the tree: in this group, before this neighbour or last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    pub parent: Option<Id>,
    pub before: Option<Id>,
}

fn siblings(nodes: &[Node], parent: Option<Id>) -> Vec<Id> {
    nodes.iter().filter(|n| n.parent == parent).map(|n| n.id).collect()
}

fn after(all: &[Id], id: Id) -> Option<Id> {
    all.iter().skip_while(|n| **n != id).nth(1).copied()
}

impl Spot {
    /// Where `node` lands when dropped on `target`; `unfolded`: the contents of the target
    /// show below it.
    pub fn new(nodes: &[Node], node: Id, target: &Node, zone: Zone, unfolded: bool) -> Spot {
        let (parent, before) = match zone {
            Zone::Inside => (Some(target.id), None),
            Zone::Above => (target.parent, Some(target.id)),
            Zone::Below if unfolded => (Some(target.id), siblings(nodes, Some(target.id)).first().copied()),
            Zone::Below => (target.parent, after(&siblings(nodes, target.parent), target.id)),
        };
        let before = if before == Some(node) { after(&siblings(nodes, parent), node) } else { before };
        Spot { parent, before }
    }

    /// One place up or down among its neighbours; `None` at the end.
    pub fn step(nodes: &[Node], node: Id, up: bool) -> Option<Spot> {
        let parent = nodes.iter().find(|n| n.id == node)?.parent;
        let all = siblings(nodes, parent);
        let i = all.iter().position(|n| *n == node)?;
        let before = if up { Some(all[i.checked_sub(1)?]) } else { all.get(i + 1).and(all.get(i + 2)).copied() };
        (up || i + 1 < all.len()).then_some(Spot { parent, before })
    }

    /// Nothing would change.
    pub fn is_current(&self, nodes: &[Node], node: Id) -> bool {
        let parent = nodes.iter().find(|n| n.id == node).map(|n| n.parent);
        parent == Some(self.parent) && after(&siblings(nodes, self.parent), node) == self.before
    }
}

/// Why a node cannot go to a place, in French.
pub fn refusal(nodes: &[Node], node: Id, parent: Option<Id>) -> Option<String> {
    let n = nodes.iter().find(|n| n.id == node)?;
    if parent.is_some_and(|p| p == node || ancestors(nodes, p).contains(&node)) {
        return Some("Un groupe ne se déplace pas dans lui-même.".into());
    }
    taken(nodes, &n.name, parent, Some(node))
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: NodeKind = NodeKind::Group;
    const C: NodeKind = NodeKind::Collection;

    /// Voyages(1) { Norvège(2) { Lofoten(3), Oslo(4) }, Jura(5) }, Animaux(6) {}, Portfolio(7)
    fn nodes() -> Vec<Node> {
        let all = [
            (1, G, None, "Voyages"),
            (2, G, Some(1), "Norvège"),
            (3, C, Some(2), "Lofoten"),
            (4, C, Some(2), "Oslo"),
            (5, C, Some(1), "Jura"),
            (6, G, None, "Animaux"),
            (7, C, None, "Portfolio"),
        ];
        all.map(|(id, kind, parent, name)| Node { id, kind, parent, name: name.into(), photos: 0 }).to_vec()
    }

    fn shown(open: &[Id], draft: Option<Naming>) -> Vec<(Id, usize)> {
        let n = nodes();
        let line = |l: Line| match l {
            Line::Node { at, depth } => (n[at].id, depth),
            Line::Draft { depth, .. } => (0, depth),
        };
        lines(&n, &open.iter().copied().collect(), draft).into_iter().map(line).collect()
    }

    #[test]
    fn folded_groups_hide_all_their_contents() {
        assert_eq!(shown(&[], None), [(1, 0), (6, 0), (7, 0)]);
        assert_eq!(shown(&[2], None), [(1, 0), (6, 0), (7, 0)], "open, but in a folded group");
        assert_eq!(shown(&[1, 2], None), [(1, 0), (2, 1), (3, 2), (4, 2), (5, 1), (6, 0), (7, 0)]);
    }

    #[test]
    fn a_new_name_is_typed_where_the_element_will_be() {
        let new = |parent| Some(Naming::New { kind: C, parent });
        assert_eq!(shown(&[1], new(Some(1))), [(1, 0), (2, 1), (5, 1), (0, 1), (6, 0), (7, 0)]);
        assert_eq!(shown(&[1, 2], new(Some(2))), [(1, 0), (2, 1), (3, 2), (4, 2), (0, 2), (5, 1), (6, 0), (7, 0)]);
        assert_eq!(shown(&[6], new(Some(6))), [(1, 0), (6, 0), (0, 1), (7, 0)]);
        assert_eq!(shown(&[], new(None)), [(1, 0), (6, 0), (7, 0), (0, 0)]);
    }

    #[test]
    fn names_are_unique_in_a_place() {
        let n = nodes();
        let draft = |what, text: &str| Draft { what, text: text.into(), fresh: false }.problem(&n).is_some();
        assert!(draft(Naming::New { kind: C, parent: Some(2) }, " OSLO "));
        assert!(!draft(Naming::New { kind: C, parent: None }, "Oslo"));
        assert!(draft(Naming::Rename(3), "oslo"));
        assert!(!draft(Naming::Rename(4), "OSLO"), "its own name");
    }

    #[test]
    fn landing_spots() {
        let n = nodes();
        let spot = |node, target: usize, zone, unfolded| {
            let s = Spot::new(&n, node, &n[target - 1], zone, unfolded);
            (s.parent, s.before, s.is_current(&n, node))
        };
        assert_eq!(spot(7, 6, Zone::Inside, false), (Some(6), None, false));
        assert_eq!(spot(7, 1, Zone::Above, true), (None, Some(1), false));
        assert_eq!(spot(7, 1, Zone::Below, true), (Some(1), Some(2), false), "first in the open group");
        assert_eq!(spot(7, 1, Zone::Below, false), (None, Some(6), false));
        assert_eq!(spot(7, 6, Zone::Below, false), (None, None, true), "already there");
        assert_eq!(spot(3, 4, Zone::Above, false), (Some(2), Some(4), true));
        assert_eq!(spot(3, 4, Zone::Below, false), (Some(2), None, false));
        assert_eq!(spot(4, 2, Zone::Inside, true), (Some(2), None, true));
        assert!(refusal(&n, 1, Some(2)).is_some() && refusal(&n, 1, Some(1)).is_some());
        assert_eq!((refusal(&n, 2, Some(6)), refusal(&n, 2, None)), (None, None));

        let step = |node, up| Spot::step(&n, node, up).map(|s| s.before);
        assert_eq!((step(1, true), step(7, false)), (None, None));
        assert_eq!((step(6, true), step(1, false), step(6, false)), (Some(Some(1)), Some(Some(7)), Some(None)));
    }

    #[test]
    fn zones_leave_room_for_the_inside_of_groups() {
        let z = |k, y| Zone::at(k, y);
        assert_eq!([z(G, 0.1), z(G, 0.5), z(G, 0.9)], [Zone::Above, Zone::Inside, Zone::Below]);
        assert_eq!([z(C, 0.4), z(C, 0.6)], [Zone::Above, Zone::Below]);
    }
}
