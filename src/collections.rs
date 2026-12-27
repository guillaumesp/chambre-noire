//! Collections and groups: one tree, whose groups hold groups and collections, and whose
//! collections hold photos. Groups never hold photos: the schema refuses it too.
//!
//! Order of the photos of a group: its collections as shown in the tree, from top to
//! bottom, each in its manual order; a photo is listed once, where it comes first.
use crate::catalog::fold;
use crate::core::{Code, Error, Id, invalid};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Group,
    Collection,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub id: Id,
    pub kind: NodeKind,
    /// Group it is in; `None` at the top.
    pub parent: Option<Id>,
    pub name: String,
    /// Different photos, in all its collections for a group.
    pub photos: usize,
}

/// Where a node moves to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema), schemars(crate = "rmcp::schemars"))]
#[serde(rename_all = "snake_case")]
pub enum Destination {
    /// Outside any group.
    Top,
    Group(Id),
}

/// A collection that photos are about to leave.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Leaving {
    pub collection: Id,
    /// Names from the top, such as `Voyages › Islande`.
    pub path: String,
    pub photos: usize,
}

/// What goes with a group about to be deleted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Deletion {
    pub node: Id,
    pub name: String,
    /// Without the group itself.
    pub groups: usize,
    pub collections: usize,
    pub photos: usize,
}

impl Deletion {
    /// For the user, in French.
    pub fn describe(&self) -> String {
        let n = |n: usize, one: &str| (n > 0).then(|| format!("{n} {one}{}", if n > 1 { "s" } else { "" }));
        let inside: Vec<String> = [n(self.groups, "groupe"), n(self.collections, "collection")].into_iter().flatten().collect();
        let photos = match self.photos {
            0 => "Aucune photo n'est concernée.".to_owned(),
            1 => "Sa photo reste dans la bibliothèque.".to_owned(),
            n => format!("Ses {n} photos restent dans la bibliothèque."),
        };
        format!("Le groupe « {} » sera supprimé avec son contenu : {}. {photos}", self.name, inside.join(" et "))
    }
}

// ---------------------------------------------------------------- reading

/// Every node, each group followed by its contents, siblings in their order. The number of
/// photos is left at zero.
fn tree(conn: &Connection) -> Result<Vec<Node>> {
    let mut s = conn.prepare_cached("SELECT id, kind, parent, name FROM nodes ORDER BY position, id")?;
    let rows = s.query_map([], |r| {
        let kind = if r.get::<_, String>(1)? == "group" { NodeKind::Group } else { NodeKind::Collection };
        Ok(Node { id: r.get(0)?, kind, parent: r.get(2)?, name: r.get(3)?, photos: 0 })
    })?;
    let mut children: HashMap<Option<Id>, Vec<Node>> = HashMap::new();
    for n in rows {
        let n = n?;
        children.entry(n.parent).or_default().push(n);
    }
    // No recursion: nothing limits the depth.
    let mut out = vec![];
    let mut next = children.remove(&None).unwrap_or_default();
    next.reverse();
    while let Some(n) = next.pop() {
        next.extend(children.remove(&Some(n.id)).unwrap_or_default().into_iter().rev());
        out.push(n);
    }
    Ok(out)
}

/// Same, with the photos counted.
pub(crate) fn list(conn: &Connection) -> Result<Vec<Node>> {
    let mut nodes = tree(conn)?;
    let mut sets: HashMap<Id, HashSet<Id>> = HashMap::new();
    let mut s = conn.prepare_cached("SELECT collection, photo FROM collection_photos")?;
    for row in s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))? {
        let (collection, photo) = row?;
        sets.entry(collection).or_default().insert(photo);
    }
    // Contents come after their group: from the end, each set is complete when reached.
    for n in nodes.iter_mut().rev() {
        let mut set = sets.remove(&n.id).unwrap_or_default();
        n.photos = set.len();
        if let Some(p) = n.parent {
            let up = sets.entry(p).or_default();
            if up.len() < set.len() {
                std::mem::swap(up, &mut set);
            }
            up.extend(set);
        }
    }
    Ok(nodes)
}

fn missing() -> Error {
    Error::new(Code::NotFound, "Collection ou groupe introuvable.")
}

/// A node and all it contains, at any depth.
pub fn branch(nodes: &[Node], id: Id) -> &[Node] {
    let Some(start) = nodes.iter().position(|n| n.id == id) else { return &[] };
    let mut inside = HashSet::from([id]);
    let more = nodes[start + 1..].iter().take_while(|n| n.parent.is_some_and(|p| inside.contains(&p)) && inside.insert(n.id));
    let len = more.count();
    &nodes[start..=start + len]
}

/// Names from the top, such as `Voyages › Islande`; empty if the node does not exist.
pub fn path(nodes: &[Node], id: Id) -> String {
    let mut names = vec![];
    let mut at = Some(id);
    while let Some(n) = at.and_then(|id| nodes.iter().find(|n| n.id == id)) {
        names.push(n.name.as_str());
        at = n.parent;
    }
    names.reverse();
    names.join(" › ")
}

/// The collections whose photos a node shows, in order.
pub(crate) fn sources(conn: &Connection, id: Id) -> Result<Vec<Id>> {
    let nodes = tree(conn)?;
    match branch(&nodes, id) {
        [] => Err(missing().into()),
        b => Ok(b.iter().filter(|n| n.kind == NodeKind::Collection).map(|n| n.id).collect()),
    }
}

pub(crate) fn find(conn: &Connection, id: Id) -> Result<Node> {
    tree(conn)?.into_iter().find(|n| n.id == id).with_context(missing)
}

/// A node that holds photos.
pub(crate) fn collection(conn: &Connection, id: Id) -> Result<Node> {
    let n = find(conn, id)?;
    if n.kind == NodeKind::Group {
        return invalid(format!("« {} » est un groupe : choisissez une de ses collections, seules les collections contiennent des photos.", n.name));
    }
    Ok(n)
}

/// What photos (JSON) would leave.
pub(crate) fn leaving(conn: &Connection, ids: &str) -> Result<Vec<Leaving>> {
    let mut s = conn.prepare("SELECT collection, count(*) FROM collection_photos WHERE photo IN (SELECT value FROM json_each(?)) GROUP BY 1")?;
    let counts: HashMap<Id, usize> = s.query_map([ids], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let nodes = if counts.is_empty() { vec![] } else { tree(conn)? };
    let left = nodes.iter().filter_map(|n| Some(Leaving { collection: n.id, path: path(&nodes, n.id), photos: *counts.get(&n.id)? }));
    Ok(left.collect())
}

// ---------------------------------------------------------------- changes

/// Trimmed name, checked to be free in this place.
fn free_name(conn: &Connection, name: &str, parent: Option<Id>, itself: Option<Id>) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return invalid("Le nom est vide.");
    }
    if conn.prepare_cached("SELECT 1 FROM nodes WHERE parent IS ?1 AND id IS NOT ?2 AND fold(name) = fold(?3)")?.exists(params![parent, itself, name])? {
        return invalid(format!("« {name} » existe déjà à cet endroit."));
    }
    Ok(name.to_owned())
}

fn check_parent(conn: &Connection, parent: Option<Id>) -> Result<()> {
    if let Some(p) = parent {
        let p = find(conn, p)?;
        if p.kind == NodeKind::Collection {
            return invalid(format!("« {} » est une collection : seul un groupe contient des collections ou des groupes.", p.name));
        }
    }
    Ok(())
}

pub(crate) fn create(conn: &Connection, kind: NodeKind, parent: Option<Id>, name: &str) -> Result<Id> {
    check_parent(conn, parent)?;
    let name = free_name(conn, name, parent, None)?;
    let kind = if kind == NodeKind::Group { "group" } else { "collection" };
    conn.execute(
        "INSERT INTO nodes(kind, parent, name, position)
         VALUES (?1, ?2, ?3, (SELECT coalesce(max(position) + 1, 0) FROM nodes WHERE parent IS ?2))",
        params![kind, parent, name],
    )?;
    Ok(conn.last_insert_rowid())
}

pub(crate) fn rename(conn: &Connection, id: Id, name: &str) -> Result<()> {
    let n = find(conn, id)?;
    let name = free_name(conn, name, n.parent, Some(id))?;
    conn.execute("UPDATE nodes SET name = ? WHERE id = ?", params![name, id])?;
    Ok(())
}

/// Puts a node before a sibling, or last; `to`: in another place.
pub(crate) fn relocate(conn: &Connection, id: Id, to: Option<Destination>, before: Option<Id>) -> Result<()> {
    let nodes = tree(conn)?;
    let node = nodes.iter().find(|n| n.id == id).with_context(missing)?;
    let parent = match to {
        None => node.parent,
        Some(Destination::Top) => None,
        Some(Destination::Group(g)) => Some(g),
    };
    check_parent(conn, parent)?;
    if parent.is_some_and(|p| branch(&nodes, id).iter().any(|n| n.id == p)) {
        return invalid(format!("Le groupe « {} » ne peut pas être déplacé dans lui-même.", node.name));
    }
    free_name(conn, &node.name, parent, Some(id))?;
    let mut order: Vec<Id> = nodes.iter().filter(|n| n.parent == parent && n.id != id).map(|n| n.id).collect();
    let at = match before {
        Some(b) => order.iter().position(|&n| n == b).with_context(|| Error::new(Code::NotFound, "L'élément de destination n'est pas à cet endroit."))?,
        None => order.len(),
    };
    order.insert(at, id);
    conn.execute("UPDATE nodes SET parent = ?1 WHERE id = ?2 AND parent IS NOT ?1", params![parent, id])?;
    let mut s = conn.prepare("UPDATE nodes SET position = ?1 WHERE id = ?2 AND position <> ?1")?;
    for (i, n) in order.iter().enumerate() {
        s.execute(params![i as i64, n])?;
    }
    Ok(())
}

/// What deleting a node takes away besides itself.
pub(crate) fn contents(conn: &Connection, id: Id) -> Result<Deletion> {
    let nodes = list(conn)?;
    let [node, inside @ ..] = branch(&nodes, id) else { bail!(missing()) };
    let groups = inside.iter().filter(|n| n.kind == NodeKind::Group).count();
    Ok(Deletion { node: id, name: node.name.clone(), groups, collections: inside.len() - groups, photos: node.photos })
}

/// Deletes a node with all it contains; photos stay in the library.
pub(crate) fn delete(conn: &Connection, id: Id) -> Result<()> {
    let nodes = tree(conn)?;
    let ids: Vec<Id> = branch(&nodes, id).iter().map(|n| n.id).collect();
    if ids.is_empty() {
        bail!(missing());
    }
    let ids = serde_json::to_string(&ids)?;
    for (table, column) in [("collection_photos", "collection"), ("nodes", "id")] {
        conn.execute(&format!("DELETE FROM {table} WHERE {column} IN (SELECT value FROM json_each(?))"), [&ids])?;
    }
    Ok(())
}

/// Adds at the end the photos that are not there yet, and returns them.
pub(crate) fn add_photos(conn: &Connection, id: Id, photos: &[Id]) -> Result<Vec<Id>> {
    collection(conn, id)?;
    let mut position: i64 = conn.query_row("SELECT coalesce(max(position) + 1, 0) FROM collection_photos WHERE collection = ?", [id], |r| r.get(0))?;
    let mut s = conn.prepare("INSERT INTO collection_photos(collection, photo, position) VALUES (?, ?, ?) ON CONFLICT(collection, photo) DO NOTHING")?;
    let mut added = vec![];
    for p in photos {
        if s.execute(params![id, p, position])? > 0 {
            position += 1;
            added.push(*p);
        }
    }
    Ok(added)
}

/// Returns the photos that were there.
pub(crate) fn remove_photos(conn: &Connection, id: Id, photos: &[Id]) -> Result<Vec<Id>> {
    collection(conn, id)?;
    let mut s = conn.prepare("DELETE FROM collection_photos WHERE collection = ? AND photo = ?")?;
    let mut removed = vec![];
    for p in photos {
        if s.execute(params![id, p])? > 0 {
            removed.push(*p);
        }
    }
    Ok(removed)
}

/// Moves photos before another one, or to the end.
pub(crate) fn arrange_photos(conn: &Connection, id: Id, photos: &[Id], before: Option<Id>) -> Result<()> {
    collection(conn, id)?;
    let mut s = conn.prepare("SELECT photo FROM collection_photos WHERE collection = ? ORDER BY position, id")?;
    let mut order: Vec<Id> = s.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    let moved: HashSet<Id> = photos.iter().copied().collect();
    let members: HashSet<Id> = order.iter().copied().collect();
    if moved.len() != photos.len() || !moved.is_subset(&members) || before.is_some_and(|b| moved.contains(&b)) {
        return invalid("Photos à déplacer absentes de la collection ou répétées.");
    }
    order.retain(|p| !moved.contains(p));
    let at = match before {
        Some(b) => order.iter().position(|&p| p == b).with_context(|| Error::new(Code::NotFound, "La photo de destination n'est pas dans cette collection."))?,
        None => order.len(),
    };
    order.splice(at..at, photos.iter().copied());
    let mut s = conn.prepare("UPDATE collection_photos SET position = ?1 WHERE collection = ?2 AND photo = ?3 AND position <> ?1")?;
    for (i, p) in order.iter().enumerate() {
        s.execute(params![i as i64, id, p])?;
    }
    Ok(())
}

/// After an undo: the changes made since may leave it no room.
pub(crate) fn check(conn: &Connection) -> Result<()> {
    let nodes = tree(conn)?;
    let all: usize = conn.query_row("SELECT count(*) FROM nodes", [], |r| r.get(0))?;
    // Nodes in a loop cannot be reached from the top.
    if nodes.len() != all {
        bail!(Error::new(Code::Superseded, "Un groupe se retrouverait dans lui-même : annulez d'abord les déplacements plus récents."));
    }
    let mut names = HashSet::new();
    for n in &nodes {
        if !names.insert((n.parent, fold(&n.name))) {
            let message = format!("« {} » existe maintenant à cet endroit : renommez ou déplacez-le d'abord.", n.name);
            bail!(Error::new(Code::Superseded, message));
        }
    }
    Ok(())
}
