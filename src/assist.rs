//! Automatic editing: applied when sure, otherwise put in a review queue that waits for
//! the user's answer. Settings chosen by hand are never replaced without that answer.
use crate::core::{Changed, Code, Conflict, Core, Error, Failure, Id, Loaded, OnProgress, Origin, Own, Progress, Response, Target, invalid, parse, resolve};
use crate::media::{Context, Shot};
use crate::params::{Area, Edit, Mask, Preset, Shape, Tone, WhiteBalance};
use crate::settings::Assistant;
use crate::style::{Doubt, DoubtKind, Evaluation, Example, Group, Neighbour, Style, Suggestion};
use anyhow::{Context as _, Result, bail};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    /// What the user did with similar photos.
    Style,
    /// See [`merge`].
    Settings(Value),
    Preset(Preset),
    /// Back to the unedited photo.
    Reset,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub photos: Target,
    pub change: Change,
    /// Doubt of whoever proposes: always waits for the user's answer.
    #[serde(default)]
    pub question: Option<String>,
}

/// Settings waiting for an answer; one at most per photo.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Review {
    pub photo: Id,
    #[serde(default)]
    pub name: String,
    pub proposed: Edit,
    /// Settings the proposal was compared with.
    pub current: Edit,
    pub confidence: f32,
    pub doubts: Vec<Doubt>,
    pub examples: Vec<Neighbour>,
    pub question: Option<String>,
    pub origin: Origin,
    /// Milliseconds since 1970.
    pub at: i64,
    /// The photo was edited since: accepting it asks again.
    #[serde(default)]
    pub outdated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Accept,
    /// Accepts with changes to the proposed settings, see [`merge`].
    Change(Value),
    Reject,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewAnswer {
    pub photo: Id,
    pub decision: Decision,
}

/// Report of [`crate::core::Request::Propose`]: each photo is in exactly one list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Proposed {
    pub entry: Option<Id>,
    pub applied: Vec<Id>,
    /// These settings were already in place.
    pub unchanged: Vec<Id>,
    pub waiting: Vec<Review>,
    pub failed: Vec<Failure>,
    /// Not handled because the command was cancelled.
    pub remaining: Vec<Id>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Habits {
    /// Edits chosen or approved by the user, and measured.
    pub examples: usize,
    /// Others, which cannot serve until [`crate::core::Request::Analyze`] measures them.
    pub unmeasured: usize,
    pub threshold: f32,
    pub groups: Vec<Group>,
    pub evaluation: Option<Evaluation>,
}

// ---------------------------------------------------------------- settings

/// Settings with some of them replaced: `changes` has the structure of [`Edit`] as JSON,
/// limited to what changes. Colour bands and grading zones go by name.
pub fn merge(current: &Edit, changes: &Value) -> Result<Edit> {
    fn put(to: &mut Value, from: &Value, at: &str) -> Result<()> {
        let names: &[&str] = match at {
            ".bands" => &["red", "orange", "yellow", "green", "cyan", "blue", "purple", "magenta"],
            ".grading" => &["shadows", "midtones", "highlights"],
            _ => &[],
        };
        let (Value::Object(changes), true) = (from, at != ".wb" && (to.is_object() || !names.is_empty())) else {
            *to = from.clone();
            return Ok(());
        };
        for (k, v) in changes {
            let slot = match &mut *to {
                Value::Array(a) => names.iter().position(|n| n == k).and_then(|i| a.get_mut(i)),
                to => to.get_mut(k.as_str()),
            };
            match slot {
                Some(s) => put(s, v, &format!("{at}.{k}"))?,
                None => return invalid(format!("Réglage inconnu : {}.", format!("{at}.{k}").trim_start_matches('.'))),
            }
        }
        Ok(())
    }
    let mut v = serde_json::to_value(current)?;
    if !changes.is_object() {
        return invalid("Réglages invalides : un objet JSON est attendu.");
    }
    put(&mut v, changes, "")?;
    let mut e: Edit = serde_json::from_value(v).map_err(|e| Error::new(Code::Invalid, format!("Réglages invalides : {e}")))?;
    // Changes never hold what a model found: it is taken back from the current masks.
    let found = |t: Area| {
        let all = current.masks.iter().flat_map(Mask::shapes);
        all.filter(|s| !s.is_pending()).find_map(|s| if let Shape::Auto { target, coverage } = s { (*target == t).then(|| coverage.clone()) } else { None })
    };
    for s in e.masks.iter_mut().flat_map(Mask::shapes_mut).filter(|s| s.is_pending()) {
        if let Shape::Auto { target, coverage } = s {
            *coverage = found(*target).unwrap_or_default();
        }
    }
    check(&e, current)?;
    Ok(e)
}

/// Refuses values out of the range of the interface, unless they were already there.
pub(crate) fn check(e: &Edit, before: &Edit) -> Result<()> {
    type Named = (&'static str, f32, f32, f32);
    fn tone(t: &Tone) -> Vec<Named> {
        let c = |name, v| (name, v, -100.0, 100.0);
        vec![
            ("exposure", t.exposure, -5.0, 5.0),
            c("contrast", t.contrast),
            c("highlights", t.highlights),
            c("shadows", t.shadows),
            c("whites", t.whites),
            c("blacks", t.blacks),
            c("texture", t.texture),
            c("clarity", t.clarity),
            c("saturation", t.saturation),
        ]
    }
    fn all(e: &Edit) -> Vec<Named> {
        let mut v = tone(&e.tone);
        v.push(("vibrance", e.vibrance, -100.0, 100.0));
        for (name, x) in [("sharpen", e.sharpen), ("noise_luma", e.noise_luma), ("noise_color", e.noise_color)] {
            v.push((name, x, 0.0, 100.0));
        }
        for x in e.bands.iter().flat_map(|b| [b.hue, b.sat, b.lum]) {
            v.push(("bands", x, -100.0, 100.0));
        }
        for g in &e.grading {
            v.extend([("grading.hue", g.hue, 0.0, 360.0), ("grading.amount", g.amount, 0.0, 100.0)]);
        }
        let (temp, tint) = match e.wb {
            WhiteBalance::AsShot => (5000.0, 0.0),
            WhiteBalance::Custom { temp, tint } => (temp, tint),
        };
        v.extend([("wb.temp", temp, 2000.0, 14000.0), ("wb.tint", tint, -150.0, 150.0)]);
        v.push(("geometry.angle", e.geometry.angle, -45.0, 45.0));
        v.push(("geometry.turns", e.geometry.turns as f32, 0.0, 3.0));
        v
    }
    let refuse = |name: &str, lo: f32, hi: f32| invalid(format!("Réglage hors limites : {name} va de {lo} à {hi}."));
    for (new, old) in all(e).iter().zip(all(before)) {
        if new.1 != old.1 && !(new.2..=new.3).contains(&new.1) {
            return refuse(new.0, new.2, new.3);
        }
    }
    let c = e.geometry.crop;
    if c != before.geometry.crop && !(c.iter().all(|v| (0.0..=1.0).contains(v)) && c[2] - c[0] >= 0.01 && c[3] - c[1] >= 0.01) {
        return invalid("Recadrage invalide : [gauche, haut, droite, bas], en fractions de l'image.");
    }
    if e.curves != before.curves {
        for c in [&e.curves.rgb, &e.curves.r, &e.curves.g, &e.curves.b] {
            let inside = c.0.iter().flatten().all(|v| (0.0..=1.0).contains(v));
            if !inside || !(2..=32).contains(&c.0.len()) || c.0.windows(2).any(|w| w[0][0] >= w[1][0]) {
                return invalid("Courbe invalide : 2 à 32 points [x, y] entre 0 et 1, par x croissant.");
            }
        }
    }
    if e.masks != before.masks {
        for m in &e.masks {
            let mut v = tone(&m.tone);
            v.extend([("masks.temp", m.temp, -100.0, 100.0), ("masks.tint", m.tint, -100.0, 100.0)]);
            if let Some(x) = v.iter().find(|x| !(x.2..=x.3).contains(&x.1)) {
                return refuse(x.0, x.2, x.3);
            }
        }
        // Infinite numbers become null in JSON, which no number of a mask accepts.
        if e.masks.len() > 50 || serde_json::from_value::<Vec<crate::params::Mask>>(serde_json::to_value(&e.masks)?).is_err() {
            return invalid("Masques invalides.");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- proposals

/// What to do with one photo.
enum Verdict {
    Unchanged,
    Apply(Edit),
    Ask(Box<Review>),
}

/// For journal entries, which stay on one line.
fn quote(s: &str) -> String {
    let s: Vec<&str> = s.split_whitespace().collect();
    let s = s.join(" ");
    let short: String = s.chars().take(300).collect();
    if short.len() < s.len() { format!("« {short}… »") } else { format!("« {short} »") }
}

fn wants(text: &Option<String>) -> Option<&str> {
    text.as_deref().map(str::trim).filter(|t| !t.is_empty())
}

impl Core {
    pub(crate) fn assistant(&self) -> Result<Assistant> {
        Assistant::load(&self.config)
    }

    /// Edits to learn from, latest first, and how many others are not measured yet.
    fn examples(&self) -> Result<(Vec<Example>, usize)> {
        let mut s = self.catalog.conn.prepare(&format!(
            "SELECT p.id, p.name, {}, e.json, c.json FROM photos p JOIN edits e ON e.id = p.id
             LEFT JOIN contexts c ON c.id = p.id AND c.version = ?
             WHERE NOT e.automatic AND NOT e.embedded AND e.edited AND p.flag <> 'rejected' ORDER BY e.at DESC, p.id DESC",
            crate::core::SHOT
        ))?;
        let rows = s.query_map([Context::VERSION], |r| {
            let Some(context) = r.get::<_, Option<String>>(10)? else { return Ok(None) };
            Ok(Some(Example {
                photo: r.get(0)?,
                name: r.get(1)?,
                shot: crate::core::shot(r, 2)?,
                context: parse(context)?,
                edit: parse(r.get(9)?)?,
            }))
        })?;
        let all = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        let n = all.len();
        let known: Vec<Example> = all.into_iter().flatten().collect();
        let unmeasured = n - known.len();
        Ok((known, unmeasured))
    }

    fn shot_of(&self, photo: Id) -> Result<Shot> {
        let sql = format!("SELECT {} FROM photos p WHERE p.id = ?", crate::core::SHOT);
        Ok(self.catalog.conn.query_row(&sql, [photo], |r| crate::core::shot(r, 0))?)
    }

    fn suggest_one(&mut self, l: &Loaded, style: &Style, threshold: f32) -> Result<Suggestion> {
        let context = self.context(l.id, &l.path)?;
        let mut s = style
            .suggest(l.id, &self.shot_of(l.id)?, &context, &l.edit(), threshold)
            .with_context(|| Error::new(Code::Invalid, "Aucune autre photo retouchée à la main pour s'en inspirer."))?;
        protect(l, &mut s.confidence, &mut s.doubts);
        Ok(s)
    }

    pub(crate) fn suggest(&mut self, photos: &Target, progress: OnProgress) -> Result<Response> {
        let threshold = self.assistant()?.threshold;
        let ids = resolve(&self.catalog.conn, photos)?;
        let style = Style::new(self.examples()?.0);
        let (mut suggestions, mut failed, mut remaining) = (vec![], vec![], vec![]);
        for (done, &photo) in ids.iter().enumerate() {
            let l = self.look_up(photo)?;
            if !progress(&Progress { done, total: ids.len(), current: l.path.clone() }) {
                remaining = ids[done..].to_vec();
                break;
            }
            let r = match &l.error {
                Some(e) => Err(anyhow::anyhow!("{e}")),
                None => self.suggest_one(&l, &style, threshold),
            };
            match r {
                Ok(s) => suggestions.push(s),
                Err(e) => failed.push(Failure { photo, message: format!("{} : {e:#}", l.name) }),
            }
        }
        Ok(Response::Suggestions { suggestions, failed, remaining })
    }

    pub(crate) fn habits(&self, evaluate: bool) -> Result<Response> {
        let threshold = self.assistant()?.threshold;
        let (examples, unmeasured) = self.examples()?;
        let style = Style::new(examples);
        Ok(Response::Habits(Habits {
            examples: style.len(),
            unmeasured,
            threshold,
            groups: style.habits(),
            evaluation: evaluate.then(|| style.evaluate(threshold)),
        }))
    }

    fn consider(&mut self, l: &Loaded, p: &Proposal, style: &Style, threshold: f32, asked: bool) -> Result<Verdict> {
        if let Some(e) = &l.error {
            bail!("{e}");
        }
        let current = l.edit();
        let (proposed, mut confidence, mut doubts, examples);
        if let Change::Style = p.change {
            let s = self.suggest_one(l, style, threshold)?;
            (proposed, confidence, doubts, examples) = (s.edit, s.confidence, s.doubts, s.examples);
        } else {
            proposed = match &p.change {
                Change::Settings(v) => merge(&current, v)?,
                Change::Preset(p) => p.apply(&current),
                Change::Reset | Change::Style => Edit::default(),
            };
            if asked {
                (confidence, doubts, examples) = (1.0, vec![], vec![]);
            } else {
                let context = self.context(l.id, &l.path)?;
                (confidence, doubts, examples) = style.check(l.id, &self.shot_of(l.id)?, &context, &proposed, threshold);
                if proposed.geometry != current.geometry || proposed.masks != current.masks {
                    confidence = 0.0;
                    let message = "Recadrage ou masques : vos habitudes ne permettent pas d'en juger.".into();
                    doubts.push(Doubt { kind: DoubtKind::CropOrMask, score: 0.0, message });
                }
            }
            protect(l, &mut confidence, &mut doubts);
        }
        if proposed == current {
            return Ok(Verdict::Unchanged);
        }
        let question = wants(&p.question).map(|q| q.chars().take(500).collect());
        if doubts.is_empty() && question.is_none() {
            return Ok(Verdict::Apply(proposed));
        }
        Ok(Verdict::Ask(Box::new(Review {
            photo: l.id,
            name: l.name.clone(),
            proposed,
            current,
            confidence,
            doubts,
            examples,
            question,
            origin: self.origin,
            at: crate::catalog::now(),
            outdated: false,
        })))
    }

    pub(crate) fn propose(&mut self, proposals: &[Proposal], asked: &Option<String>, progress: OnProgress) -> Result<Response> {
        let threshold = self.assistant()?.threshold;
        let mut plan: Vec<(Id, &Proposal)> = vec![];
        let mut seen = HashSet::new();
        for p in proposals {
            for id in resolve(&self.catalog.conn, &p.photos)? {
                if !seen.insert(id) {
                    return invalid("Une même photo figure deux fois dans la demande.");
                }
                plan.push((id, p));
            }
        }
        let asked = wants(asked);
        let style = Style::new(self.examples()?.0);
        let mut out = Proposed::default();
        let mut apply: HashMap<Id, (Option<Own>, Edit)> = HashMap::new();
        for (done, &(id, p)) in plan.iter().enumerate() {
            let l = self.look_up(id)?;
            if !progress(&Progress { done, total: plan.len(), current: l.path.clone() }) {
                out.remaining = plan[done..].iter().map(|x| x.0).collect();
                break;
            }
            match self.consider(&l, p, &style, threshold, asked.is_some()) {
                Ok(Verdict::Unchanged) => out.unchanged.push(id),
                Ok(Verdict::Apply(e)) => drop(apply.insert(id, (l.state.own, e))),
                Ok(Verdict::Ask(r)) => out.waiting.push(*r),
                // The request itself is wrong: nothing is applied yet, say so at once.
                Err(e) if e.downcast_ref::<Error>().is_some_and(|e| e.code == Code::Invalid) && !matches!(p.change, Change::Style) => {
                    return Err(e);
                }
                Err(e) => out.failed.push(Failure { photo: id, message: format!("{} : {e:#}", l.name) }),
            }
        }

        let label = match asked {
            Some(words) => format!("Retouche demandée : {}", quote(words)),
            None => "Retouche automatique".to_owned(),
        };
        let ids: Vec<Id> = plan.iter().map(|x| x.0).filter(|id| apply.contains_key(id)).collect();
        let done = self.change("propose", &label, ids, &mut |_| true, |l| {
            let (before, edit) = &apply[&l.id];
            if l.state.own != *before {
                return Ok(Err(crate::core::conflict(l, &l.edit())?)); // edited meanwhile
            }
            let mut s = l.state.clone();
            s.own = Some(Own { edit: edit.clone(), automatic: true, embedded: false });
            Ok(Ok(s))
        })?;
        for c in done.conflicts {
            out.waiting.push(Review {
                photo: c.photo,
                name: c.name,
                proposed: apply[&c.photo].1.clone(),
                current: c.current,
                confidence: 0.0,
                doubts: vec![edited_by_hand()],
                examples: vec![],
                question: None,
                origin: self.origin,
                at: crate::catalog::now(),
                outdated: false,
            });
        }
        out.failed.extend(done.failed);
        out.remaining.extend(done.remaining);
        out.applied = done.photos;

        let label = if done.entry.is_none() { format!("Propositions à valider ({})", out.waiting.len()) } else { label };
        let rec = self.catalog.record(self.origin, "propose", &label, done.entry)?;
        for id in &out.applied {
            rec.execute("DELETE FROM reviews WHERE id = ?", [id])?;
        }
        for r in &out.waiting {
            rec.execute(
                "INSERT INTO reviews(id, at, json) SELECT id, ?2, ?3 FROM photos WHERE id = ?1
                 ON CONFLICT(id) DO UPDATE SET at = excluded.at, json = excluded.json",
                params![r.photo, r.at, serde_json::to_string(r)?],
            )?;
        }
        out.entry = rec.commit()?.or(done.entry);
        Ok(Response::Proposed(out))
    }

    // ------------------------------------------------------------ review queue

    pub(crate) fn review(&self, photo: Id) -> Result<Review> {
        let r = self.catalog.conn.query_row("SELECT json FROM reviews WHERE id = ?", [photo], |r| parse(r.get(0)?));
        r.optional()?.with_context(|| Error::new(Code::NotFound, "Aucune proposition n'attend de réponse pour cette photo."))
    }

    /// Oldest first.
    pub(crate) fn reviews(&self, photos: &Option<Vec<Id>>, offset: usize, limit: Option<usize>) -> Result<Response> {
        let conn = &self.catalog.conn;
        let among = photos.as_ref().map(serde_json::to_string).transpose()?;
        let which = "WHERE ?1 IS NULL OR r.id IN (SELECT value FROM json_each(?1))";
        let total = conn.query_row(&format!("SELECT count(*) FROM reviews r {which}"), [&among], |r| r.get(0))?;
        let mut s = conn.prepare(&format!(
            "SELECT r.json, p.name, e.json FROM reviews r JOIN photos p ON p.id = r.id LEFT JOIN edits e ON e.id = r.id
             {which} ORDER BY r.at, r.id LIMIT {} OFFSET {offset}",
            limit.map_or(-1, |l| l as i64)
        ))?;
        let rows = s.query_map([&among], |r| {
            let mut v: Review = parse(r.get(0)?)?;
            v.name = r.get(1)?;
            let now: Edit = r.get::<_, Option<String>>(2)?.map(parse).transpose()?.unwrap_or_default();
            v.outdated = now != v.current;
            Ok(v)
        })?;
        Ok(Response::Reviews { total, reviews: rows.collect::<rusqlite::Result<_>>()? })
    }

    /// `answer`: the user's words, kept in the journal; the assistant must give them.
    /// Accepted settings become the user's own: protected, and learnt from.
    pub(crate) fn answer_reviews(&mut self, answers: &[ReviewAnswer], answer: &Option<String>) -> Result<Response> {
        let words = wants(answer);
        if self.origin == Origin::Mcp && words.is_none() {
            return invalid("La réponse de l'utilisateur est nécessaire pour valider ou refuser une proposition.");
        }
        let mut accepted: HashMap<Id, (Review, Edit)> = HashMap::new();
        let (mut ids, mut rejected) = (vec![], vec![]);
        for a in answers {
            if ids.contains(&a.photo) || rejected.contains(&a.photo) {
                return invalid("Une même photo figure deux fois dans la demande.");
            }
            let r = self.review(a.photo)?;
            let edit = match &a.decision {
                Decision::Reject => {
                    rejected.push(a.photo);
                    continue;
                }
                Decision::Accept => r.proposed.clone(),
                Decision::Change(v) => merge(&r.proposed, v)?,
            };
            ids.push(a.photo);
            accepted.insert(a.photo, (r, edit));
        }
        let mut label = match (ids.len(), rejected.len()) {
            (0, 0) => return invalid("Aucune réponse."),
            (0, _) => "Proposition refusée".to_owned(),
            (_, 0) => "Proposition acceptée".to_owned(),
            (a, r) => format!("Propositions : {a} acceptées, {r} refusées"),
        };
        if let Some(w) = words {
            label += &format!(" : {}", quote(w));
        }
        let mut done = match ids.is_empty() {
            true => Changed::default(),
            false => self.change("answer_reviews", &label, ids.clone(), &mut |_| true, |l| {
                let (review, edit) = &accepted[&l.id];
                if l.edit() != review.current {
                    return Ok(Err(crate::core::conflict(l, &l.edit())?));
                }
                let mut s = l.state.clone();
                s.own = Some(Own { edit: edit.clone(), automatic: false, embedded: false });
                Ok(Ok(s))
            })?,
        };
        let rec = self.catalog.record(self.origin, "answer_reviews", &label, done.entry)?;
        let kept: HashSet<Id> =
            done.conflicts.iter().map(|c| c.photo).chain(done.failed.iter().map(|f| f.photo)).chain(done.remaining.iter().copied()).collect();
        for id in ids.iter().filter(|i| !kept.contains(i)).chain(&rejected) {
            rec.execute("DELETE FROM reviews WHERE id = ?", [id])?;
        }
        // Edited since the proposal: the next answer will be about what is there now.
        for Conflict { photo, current, .. } in &done.conflicts {
            let review = Review { current: current.clone(), ..accepted[photo].0.clone() };
            rec.execute("UPDATE reviews SET json = ? WHERE id = ?", params![serde_json::to_string(&review)?, photo])?;
        }
        done.entry = rec.commit()?.or(done.entry);
        Ok(Response::Changed(done))
    }
}

fn edited_by_hand() -> Doubt {
    Doubt { kind: DoubtKind::AlreadyEdited, score: 0.0, message: "Photo déjà retouchée à la main.".into() }
}

/// Whatever the confidence, settings chosen by hand are only replaced on request.
fn protect(l: &Loaded, confidence: &mut f32, doubts: &mut Vec<Doubt>) {
    if l.state.own.as_ref().is_some_and(|o| !o.automatic) {
        *confidence = 0.0;
        doubts.push(edited_by_hand());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_found_area_survives_the_changes_of_an_assistant() {
        let coverage = crate::coverage::Coverage::new(2, 1, &[1.0, 0.0]);
        let mut e = Edit::default();
        e.masks.push(Mask::new("Ciel", Shape::Auto { target: Area::Sky, coverage: coverage.clone() }));
        let sent = serde_json::json!({"masks": [
            {"name": "Ciel", "shape": {"Auto": {"target": "Sky"}}, "enabled": true, "invert": false, "tone": Tone::default(), "temp": 10.0, "tint": 0.0,
             "parts": [{"shape": {"Auto": {"target": "Subject"}}, "subtract": true}]},
        ]});
        let m = merge(&e, &sent).unwrap().masks.remove(0);
        assert_eq!((m.temp, &m.shape), (10.0, &e.masks[0].shape));
        assert!(m.parts[0].subtract && m.parts[0].shape.is_pending());
    }

    #[test]
    fn partial_settings_are_merged() {
        let before = Edit { vibrance: 12.0, ..Default::default() };
        let e = merge(&before, &json!({
            "tone": {"exposure": 0.3}, "wb": {"Custom": {"temp": 4000, "tint": 5}},
            "bands": {"blue": {"sat": -20}}, "grading": {"highlights": {"hue": 50, "amount": 10}},
            "curves": {"rgb": [[0, 0.1], [1, 1]]},
            "masks": [{"name": "ciel", "shape": {"Linear": {"from": [0.5, 0], "to": [0.5, 0.4]}}, "enabled": true,
                       "invert": false, "tone": {"exposure": -0.5}, "temp": 0, "tint": 0}]
        }))
        .unwrap();
        assert_eq!((e.vibrance, e.tone.exposure, e.bands[5].sat, e.grading[2].hue), (12.0, 0.3, -20.0, 50.0));
        assert_eq!((e.wb, e.masks.len(), e.curves.rgb.0[0][1]), (WhiteBalance::Custom { temp: 4000.0, tint: 5.0 }, 1, 0.1));
        // A complete set of settings is a valid change, and white balance goes back.
        assert_eq!(merge(&before, &serde_json::to_value(&e).unwrap()).unwrap(), e);
        assert_eq!(merge(&e, &json!({"wb": "AsShot"})).unwrap().wb, WhiteBalance::AsShot);
    }

    #[test]
    fn wrong_settings_are_refused() {
        let point = |x: f32| json!({"masks": [{"name": "m", "shape": {"Linear": {"from": [x, 0], "to": [1, 1]}}, "enabled": true, "invert": false, "tone": {}, "temp": 0, "tint": 0}]});
        assert!(merge(&Edit::default(), &point(0.0)).is_ok());
        let huge = json!({"masks": [{"name": "m", "shape": {"Linear": {"from": [1e300, 0], "to": [1, 1]}}, "enabled": true, "invert": false, "tone": {}, "temp": 0, "tint": 0}]});
        for bad in [
            json!({"exposure": 1}), json!({"tone": {"exposition": 1}}), json!({"tone": {"exposure": 9}}), json!({"tone": {"exposure": "1"}}),
            json!({"bands": {"pink": {"sat": 1}}}), json!({"wb": {"Custom": {"temp": 100, "tint": 0}}}), json!({"tone": {"contrast": 1e300}}),
            json!({"geometry": {"crop": [0.5, 0, 0.5, 1]}}), json!({"curves": {"rgb": [[1, 1], [0, 0]]}}), json!({"curves": {"rgb": []}}), json!(3), huge,
        ] {
            let e = merge(&Edit::default(), &bad).unwrap_err();
            assert_eq!(e.downcast_ref::<Error>().unwrap().code, Code::Invalid, "{bad}");
        }
        // Out of range, but already there: other settings can still change.
        let odd = Edit { tone: Tone { exposure: 7.0, ..Default::default() }, ..Default::default() };
        assert_eq!(merge(&odd, &json!({"vibrance": 5})).unwrap().tone.exposure, 7.0);
    }
}
