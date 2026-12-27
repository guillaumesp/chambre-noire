//! Presets, automatic edits, review queue, rendering and export, as commands.
mod common;
use chambre_noire::assist::*;
use chambre_noire::core::*;
use chambre_noire::develop::{Statistics, Version};
use chambre_noire::export::{Format, Options};
use chambre_noire::params::{Edit, Mask, Preset, Shape, WhiteBalance, sidecar_path};
use chambre_noire::renderer::Renderer;
use chambre_noire::settings::{Assistant, config_dir};
use chambre_noire::style::DoubtKind;
use common::*;
use serde_json::json;

fn undo(c: &mut Core, entry: Option<Id>) -> Result<Response, Error> {
    c.execute(Request::Undo { entry, confirm: false })
}

fn propose(c: &mut Core, photos: Vec<Id>, change: Change, asked: Option<&str>) -> Proposed {
    let proposals = vec![Proposal { photos: photos.into(), change, question: None }];
    match c.execute(Request::Propose { proposals, asked: asked.map(Into::into) }).unwrap() {
        Response::Proposed(p) => p,
        r => panic!("{r:?}"),
    }
}

fn reviews(c: &mut Core) -> Vec<Review> {
    match c.execute(Request::Reviews { photos: None, offset: 0, limit: None }).unwrap() {
        Response::Reviews { total, reviews } => {
            assert_eq!(total, reviews.len());
            reviews
        }
        r => panic!("{r:?}"),
    }
}

fn answer(c: &mut Core, photo: Id, decision: Decision, words: Option<&str>) -> Result<Changed, Error> {
    let r = Request::AnswerReviews { answers: vec![ReviewAnswer { photo, decision }], answer: words.map(Into::into) };
    c.execute(r).map(|r| match r {
        Response::Changed(c) => c,
        r => panic!("{r:?}"),
    })
}

fn kinds(r: &Review) -> Vec<DoubtKind> {
    r.doubts.iter().map(|d| d.kind).collect()
}

fn last_label(c: &mut Core) -> String {
    match c.execute(Request::Journal { after: 0, limit: Some(1) }).unwrap() {
        Response::Journal { entries } => entries[0].label.clone(),
        r => panic!("{r:?}"),
    }
}

/// Eight similar photos edited by hand (+1 EV), then others unedited.
fn trained(l: &Lab) -> (Core, Vec<Id>) {
    let mut c = l.app();
    let p = ids(&mut c);
    for &id in &p[..8] {
        set(&mut c, id, exposure(1.0));
    }
    c.execute(Request::Analyze { photos: p[..8].to_vec().into() }).unwrap();
    (c, p)
}

// ---------------------------------------------------------------- presets

fn preset(name: &str, vibrance: f32) -> Preset {
    Preset { name: name.into(), include_wb: false, include_masks: false, only: None, edit: Edit { vibrance, ..Default::default() } }
}

fn own_presets(c: &mut Core) -> Vec<(Id, String, f32)> {
    match c.execute(Request::Presets).unwrap() {
        Response::Presets { presets } => {
            presets.into_iter().filter_map(|p| Some((p.id?, p.preset.name, p.preset.edit.vibrance))).collect()
        }
        r => panic!("{r:?}"),
    }
}

fn save(c: &mut Core, id: Option<Id>, p: Preset) -> Result<(Id, Option<Id>), Error> {
    c.execute(Request::SavePreset { id, preset: p }).map(|r| match r {
        Response::Created { entry, id } => (id, entry),
        r => panic!("{r:?}"),
    })
}

#[test]
fn presets_are_recorded_and_undone() {
    let l = Lab::new(&[]);
    let mut c = l.core(Origin::Gui);
    let dir = config_dir(&l.path("catalogue")).join("presets");
    assert_eq!(dir, l.path("preferences").join("presets"));

    let mut p = preset(" Été / doux ", 12.0);
    p.edit.geometry.angle = 4.0;
    p.edit.wb = WhiteBalance::Custom { temp: 4000.0, tint: 0.0 };
    p.edit.camera_profile = Some("/home/x/a.dcp".into());
    let (id, _) = save(&mut c, None, p).unwrap();
    let file = dir.join("Été___doux.json");
    let stored = Preset::load(&file).unwrap();
    assert_eq!(stored, preset("Été / doux", 12.0), "only what belongs to a preset");

    // Names are unique, built-in presets included.
    assert_eq!(save(&mut c, None, preset("ete / DOUX", 1.0)).unwrap_err().code, Code::Invalid);
    assert_eq!(save(&mut c, None, preset("paysage", 1.0)).unwrap_err().code, Code::Invalid);
    assert_eq!(save(&mut c, None, preset("  ", 1.0)).unwrap_err().code, Code::Invalid);
    assert_eq!(save(&mut c, None, preset("x", 900.0)).unwrap_err().code, Code::Invalid);
    assert_eq!(save(&mut c, Some(99), preset("x", 9.0)).unwrap_err().code, Code::NotFound);
    let (other, _) = save(&mut c, None, preset("Été : doux", 5.0)).unwrap();
    assert!(dir.join("Été___doux-2.json").exists(), "same file name once cleaned");

    let (_, update) = save(&mut c, Some(id), preset("Été", 20.0)).unwrap();
    assert_eq!(Preset::load(&file).unwrap().edit.vibrance, 20.0);
    c.execute(Request::DeletePreset { id }).unwrap();
    assert!(!file.exists());
    assert_eq!(own_presets(&mut c), [(other, "Été : doux".into(), 5.0)]);
    assert_eq!(c.execute(Request::DeletePreset { id }).unwrap_err().code, Code::NotFound);
    assert_eq!(undo(&mut c, update).unwrap_err().code, Code::Superseded);

    undo(&mut c, None).unwrap();
    assert_eq!(Preset::load(&file).unwrap(), preset("Été", 20.0));
    undo(&mut c, update).unwrap();
    assert_eq!(Preset::load(&file).unwrap(), preset("Été / doux", 12.0));
}

#[test]
fn preset_files_prevail() {
    let l = Lab::new(&[]);
    let mut c = l.core(Origin::Gui);
    let dir = l.path("preferences/presets");
    let (id, entry) = save(&mut c, None, preset("a", 1.0)).unwrap();
    // The interface, or the user, changes the files directly.
    std::fs::write(dir.join("a.json"), serde_json::to_vec(&preset("a", 2.0)).unwrap()).unwrap();
    std::fs::write(dir.join("b.json"), serde_json::to_vec(&preset("b", 3.0)).unwrap()).unwrap();
    std::fs::write(dir.join("bad.json"), "{").unwrap();
    let seen: Vec<_> = own_presets(&mut c).into_iter().map(|p| (p.1, p.2)).collect();
    assert_eq!(seen, [("a".to_owned(), 2.0), ("b".to_owned(), 3.0)]);
    assert_eq!(undo(&mut c, entry).unwrap_err().code, Code::Superseded, "changed since");
    // Damaged afterwards: the last known content remains, the file is not touched.
    std::fs::write(dir.join("a.json"), "{").unwrap();
    assert_eq!(own_presets(&mut c)[0], (id, "a".into(), 2.0));
    assert_eq!(std::fs::read(dir.join("a.json")).unwrap(), b"{");
    std::fs::remove_file(dir.join("a.json")).unwrap();
    assert_eq!(own_presets(&mut c).len(), 1);
    save(&mut c, None, preset("bad", 4.0)).unwrap();
    assert_eq!(std::fs::read(dir.join("bad.json")).unwrap(), b"{", "never replaced");
}

// ---------------------------------------------------------------- automatic edits

#[test]
fn sure_edits_are_applied_and_doubtful_ones_wait() {
    // 8 examples, 2 alike, 1 very different (dark), 1 already edited by hand.
    let l = Lab::new(&[1500, 1500, 1500, 1500, 1500, 1500, 1500, 1500, 1500, 1500, 30, 1500]);
    let before = l.originals();
    let (mut c, p) = trained(&l);
    set(&mut c, p[11], exposure(-0.5));
    let r = propose(&mut c, p[8..].to_vec(), Change::Style, None);
    assert_eq!((r.applied.as_slice(), r.failed.len(), r.remaining.len()), (&p[8..10], 0, 0), "{r:#?}");
    assert_eq!(get(&mut c, p[8]), (exposure(1.0), true, true));
    let waiting = reviews(&mut c);
    assert_eq!(waiting.iter().map(|r| r.photo).collect::<Vec<_>>(), p[10..]);
    assert!(kinds(&waiting[0]).contains(&DoubtKind::FewExamples), "{:?}", waiting[0].doubts);
    assert!(kinds(&waiting[1]).contains(&DoubtKind::AlreadyEdited), "{:?}", waiting[1].doubts);
    assert_eq!((waiting[1].current.clone(), waiting[1].confidence), (exposure(-0.5), 0.0));
    assert_eq!(get(&mut c, p[11]), (exposure(-0.5), true, false), "protected");
    assert!(!waiting[1].examples.is_empty() && waiting[1].examples.iter().all(|e| p[..8].contains(&e.photo)));

    // Running it again changes nothing more.
    let again = propose(&mut c, p[8..10].to_vec(), Change::Style, None);
    assert_eq!((again.unchanged.len(), again.entry), (2, None));
    // One entry holds the whole batch, queue included.
    undo(&mut c, r.entry).unwrap();
    assert!(reviews(&mut c).is_empty() && !get(&mut c, p[8]).1);
    assert_eq!(before, l.originals());
}

#[test]
fn automatic_edits_do_not_teach_unless_approved() {
    let l = Lab::new(&[1500; 10]);
    let (mut c, p) = trained(&l);
    let examples = |c: &mut Core| match c.execute(Request::Habits { evaluate: false }).unwrap() {
        Response::Habits(h) => (h.examples, h.unmeasured),
        r => panic!("{r:?}"),
    };
    propose(&mut c, vec![p[8]], Change::Style, None);
    assert_eq!(examples(&mut c), (8, 0));
    // Far from habits: waits, then teaches once accepted.
    let r = propose(&mut c, vec![p[9]], Change::Settings(json!({"tone": {"exposure": -2}})), None);
    assert!(kinds(&r.waiting[0]).contains(&DoubtKind::Unusual));
    answer(&mut c, p[9], Decision::Accept, None).unwrap();
    assert_eq!(get(&mut c, p[9]), (exposure(-2.0), true, false));
    assert_eq!(examples(&mut c), (9, 0));
    // Not measured yet: counted apart.
    std::fs::write(l.path("photos/new.DNG"), dng(&Scene { seed: 99, ..Default::default() })).unwrap();
    let mut c = l.app();
    let new = *ids(&mut c).iter().max().unwrap();
    set(&mut c, new, exposure(1.0));
    assert_eq!(examples(&mut c), (9, 1));
}

#[test]
fn requests_of_the_user_skip_the_doubts_but_not_the_protection() {
    let l = Lab::new(&[1500, 1500, 1500]);
    let mut c = l.app();
    let p = ids(&mut c);
    set(&mut c, p[1], exposure(0.7));
    let change = || Change::Settings(json!({"vibrance": 15}));
    assert_eq!(propose(&mut c, vec![p[0]], change(), None).waiting.len(), 1, "nothing to compare with");
    let r = propose(&mut c, p.clone(), change(), Some("mets 15 de vibrance\n partout"));
    assert_eq!((r.applied.as_slice(), r.waiting.len()), (&[p[0], p[2]][..], 1));
    assert_eq!(kinds(&r.waiting[0]), [DoubtKind::AlreadyEdited]);
    assert_eq!(r.waiting[0].proposed, Edit { vibrance: 15.0, ..exposure(0.7) }, "other settings kept");
    assert_eq!(reviews(&mut c).len(), 1, "applied: no longer waiting");
    assert_eq!(last_label(&mut c), "Retouche demandée : « mets 15 de vibrance partout » (2 photos)");

    // Crop and masks always need the user, unless asked for.
    let mask = serde_json::to_value(Mask::new("m", Shape::Linear { from: [0.0, 0.0], to: [0.0, 1.0] })).unwrap();
    for v in [json!({"masks": [mask]}), json!({"geometry": {"crop": [0, 0, 0.5, 0.5]}})] {
        assert!(kinds(&propose(&mut c, vec![p[0]], Change::Settings(v), None).waiting[0]).contains(&DoubtKind::CropOrMask));
    }
    // A question always waits.
    let proposals = vec![Proposal { photos: vec![p[2]].into(), change: Change::Reset, question: Some(" Tout enlever ? ".into()) }];
    let Response::Proposed(r) = c.execute(Request::Propose { proposals, asked: Some("oui".into()) }).unwrap() else { panic!() };
    assert_eq!(r.waiting[0].question.as_deref(), Some("Tout enlever ?"));
    // Errors: nothing is done at all.
    for change in [Change::Settings(json!({"tone": {"exposure": 50}})), Change::Settings(json!({"x": 1}))] {
        let proposals = vec![Proposal { photos: p.clone().into(), change, question: None }];
        assert_eq!(c.execute(Request::Propose { proposals, asked: None }).unwrap_err().code, Code::Invalid);
    }
    let twice = Proposal { photos: vec![p[0]].into(), change: change(), question: None };
    assert_eq!(c.execute(Request::Propose { proposals: vec![twice.clone(), twice], asked: None }).unwrap_err().code, Code::Invalid);
}

#[test]
fn answers_come_from_the_user() {
    let l = Lab::new(&[1500, 1500, 1500]);
    let mut c = l.app();
    let p = ids(&mut c);
    let mut mcp = l.core(Origin::Mcp);
    propose(&mut mcp, p.clone(), Change::Settings(json!({"vibrance": 10})), None);
    assert_eq!(reviews(&mut c).len(), 3, "seen by the application");
    for silent in [None, Some("  ")] {
        assert_eq!(answer(&mut mcp, p[0], Decision::Accept, silent).unwrap_err().code, Code::Invalid);
    }
    assert!(!get(&mut c, p[0]).1);
    let done = answer(&mut mcp, p[0], Decision::Change(json!({"tone": {"contrast": 5}})), Some("oui, avec un peu de contraste")).unwrap();
    let (e, _, automatic) = get(&mut c, p[0]);
    assert_eq!((e.vibrance, e.tone.contrast, automatic), (10.0, 5.0, false));
    assert_eq!(last_label(&mut c), "Proposition acceptée : « oui, avec un peu de contraste »");
    // Accepted settings are the user's: the assistant cannot undo them without asking.
    let Response::Changed(r) = undo(&mut mcp, done.entry).unwrap() else { panic!() };
    assert_eq!(r.conflicts.len(), 1);

    answer(&mut mcp, p[1], Decision::Reject, Some("non")).unwrap();
    assert!(!get(&mut c, p[1]).1 && reviews(&mut c).len() == 1);
    undo(&mut c, None).unwrap();
    assert_eq!(reviews(&mut c).len(), 2, "a refusal can be undone");
    assert_eq!(answer(&mut mcp, p[0], Decision::Accept, Some("oui")).unwrap_err().code, Code::NotFound);

    // Edited by hand after the proposal: the answer was about something else.
    set(&mut c, p[2], exposure(0.4));
    assert!(reviews(&mut c).iter().find(|r| r.photo == p[2]).unwrap().outdated);
    let r = answer(&mut mcp, p[2], Decision::Accept, Some("oui")).unwrap();
    assert_eq!((r.conflicts.len(), r.photos.len()), (1, 0));
    assert_eq!(get(&mut c, p[2]).0, exposure(0.4));
    let shown = reviews(&mut c).into_iter().find(|r| r.photo == p[2]).unwrap();
    assert_eq!((shown.outdated, shown.current), (false, exposure(0.4)));
    answer(&mut mcp, p[2], Decision::Accept, Some("oui, remplace")).unwrap();
    assert_eq!(get(&mut c, p[2]).0.vibrance, 10.0);

    // Out of the library, then back, with what was waiting.
    c.execute(Request::RemoveFromLibrary { photos: vec![p[1]].into(), confirm: true }).unwrap();
    assert!(reviews(&mut c).is_empty());
    undo(&mut c, None).unwrap();
    assert_eq!(reviews(&mut c).len(), 1);
}

#[test]
fn the_threshold_is_adjustable() {
    let l = Lab::new(&[1500; 5]);
    let mut c = l.app();
    let p = ids(&mut c);
    for &id in &p[..2] {
        set(&mut c, id, exposure(1.0));
    }
    c.execute(Request::Analyze { photos: p.clone().into() }).unwrap();
    let config = config_dir(&l.path("catalogue"));
    let mut waits = |threshold: f32, photo: Id| {
        Assistant { threshold, ..Default::default() }.save(&config).unwrap();
        !propose(&mut c, vec![photo], Change::Style, None).waiting.is_empty()
    };
    assert!(waits(0.5, p[2]), "two examples are few");
    assert!(!waits(0.2, p[3]));
    std::fs::write(config.join("assistant.json"), "{").unwrap();
    let r = c.execute(Request::Suggest { photos: vec![p[4]].into() });
    assert_eq!(r.unwrap_err().code, Code::Failed, "no permission is guessed");
}

#[test]
fn cancelled_batches_say_what_remains() {
    let l = Lab::new(&[1500; 6]);
    let mut c = l.app();
    let p = ids(&mut c);
    let proposals = vec![Proposal { photos: p.clone().into(), change: Change::Settings(json!({"vibrance": 5})), question: None }];
    let r = c.execute_with(Request::Propose { proposals, asked: Some("oui".into()) }, &mut |p| p.done < 4).unwrap();
    let Response::Proposed(r) = r else { panic!() };
    assert_eq!((r.applied.as_slice(), r.remaining.as_slice()), (&p[..4], &p[4..]));
}

// ---------------------------------------------------------------- rendering

fn options(l: &Lab, format: Format) -> Options {
    Options { format, quality: 90, long_side: None, dir: l.path("export"), suffix: "-web".into(), embed_original: false }
}

#[test]
fn previews_and_statistics_follow_the_settings() {
    let l = Lab::new(&[1500]);
    let mut c = l.app();
    let p = ids(&mut c)[0];
    set(&mut c, p, exposure(1.0));
    let saved = std::fs::read(sidecar_path(&l.path("photos/P0.DNG"))).unwrap();
    let mut r = Renderer::cpu();
    let mut stats = |version: Version| -> Statistics {
        match c.execute_on(Request::Statistics { photo: p, version }, &mut r, &mut |_| true).unwrap() {
            Response::Statistics(s) => s,
            r => panic!("{r:?}"),
        }
    };
    let [original, now, tried] = [Version::Original, Version::Saved, Version::With(json!({"tone": {"exposure": 2}}))].map(&mut stats);
    assert!(original.percentiles[3] < now.percentiles[3] && now.percentiles[3] < tried.percentiles[3]);
    for h in &now.histogram {
        assert!((h.iter().sum::<f32>() - 1.0).abs() < 1e-3);
    }
    assert_eq!(std::fs::read(sidecar_path(&l.path("photos/P0.DNG"))).unwrap(), saved, "nothing saved");
    let Response::Preview { jpeg, width, height, .. } =
        c.execute(Request::Preview { photo: p, version: Version::Original, long_side: Some(64) }).unwrap()
    else {
        panic!()
    };
    let img = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).unwrap();
    assert_eq!((img.width(), img.height()), (width, height));
    assert!(width.max(height) == 64);
    let e = c.execute(Request::Preview { photo: p, version: Version::Proposed, long_side: None }).unwrap_err();
    assert_eq!(e.code, Code::NotFound);
}

#[test]
fn exports_never_overwrite() {
    let l = Lab::new(&[1500, 1600]);
    let before = l.originals();
    let mut c = l.app();
    let p = ids(&mut c);
    std::fs::create_dir_all(l.path("export/P0-web-1.jpg")).unwrap(); // a folder has that name
    std::fs::write(l.path("export/P0-web.jpg"), "mine").unwrap();
    std::fs::write(l.path("export/P1-web.jpg.part"), "mine too").unwrap();
    let mut export = |o: Options| c.execute(Request::Export { photos: p.clone().into(), options: o });
    let Response::Exported { files, failed, remaining } = export(options(&l, Format::Jpeg)).unwrap() else { panic!() };
    assert_eq!((failed.len(), remaining.len()), (0, 0), "{failed:?}");
    let names: Vec<_> = files.iter().map(|f| f.path.file_name().unwrap().to_str().unwrap()).collect();
    assert_eq!(names, ["P0-web-2.jpg", "P1-web-1.jpg"]);
    assert_eq!(std::fs::read(l.path("export/P0-web.jpg")).unwrap(), b"mine");
    assert_eq!(std::fs::read(l.path("export/P1-web.jpg.part")).unwrap(), b"mine too");
    for f in [Format::Dng, Format::Tiff16, Format::Png16] {
        let Response::Exported { files, .. } = export(options(&l, f)).unwrap() else { panic!() };
        assert_eq!(files.len(), 2);
    }
    let bad = Options { suffix: "/../x".into(), ..options(&l, Format::Jpeg) };
    assert_eq!(export(bad).unwrap_err().code, Code::Invalid);
    assert_eq!(before, l.originals());
}

#[test]
fn failed_exports_leave_nothing() {
    let l = Lab::new(&[1500, 1600]);
    let mut c = l.app();
    let p = ids(&mut c);
    // Complete capture data, but no image any more.
    let f = l.path("photos/P0.DNG");
    let bytes = std::fs::read(&f).unwrap();
    std::fs::write(&f, &bytes[..100]).unwrap();
    let r = c.execute(Request::Export { photos: p.into(), options: options(&l, Format::Jpeg) }).unwrap();
    let Response::Exported { files, failed, .. } = r else { panic!() };
    assert_eq!((files.len(), failed.len()), (1, 1));
    assert_eq!(tree(&l.path("export")).len(), 1);
}

/// Two exports at once never take the same name.
#[test]
fn simultaneous_exports_keep_every_file() {
    let l = Lab::new(&[1500]);
    let p = ids(&mut l.app());
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                let mut c = l.core(Origin::Cli);
                for _ in 0..5 {
                    c.execute(Request::Export { photos: p.clone().into(), options: options(&l, Format::Jpeg) }).unwrap();
                }
            });
        }
    });
    let files = tree(&l.path("export"));
    assert_eq!(files.len(), 20);
    assert!(files.values().all(|b| b.starts_with(&[0xff, 0xd8])));
}

#[test]
fn the_command_line_shows_and_changes_what_claude_may_do() {
    let l = Lab::new(&[]);
    let run = |args: &[&str]| {
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_chambre-noire-cli")).env("CHAMBRE_NOIRE_DIR", l.root()).arg("assistant").args(args).output().unwrap();
        (o.status.success(), String::from_utf8(o.stdout).unwrap())
    };
    let config = config_dir(&l.path("catalogue"));
    assert!(run(&[]).1.contains("Claude autorisé : non") && !Assistant::is_enabled(&config));
    assert!(run(&["--enabled", "oui"]).1.contains("Claude autorisé : oui") && Assistant::is_enabled(&config));
    assert!(run(&["--previews", "oui"]).0 && Assistant::is_enabled(&config));
    assert!(!run(&["--enabled", "peut-être"]).0 && Assistant::is_enabled(&config));
    assert!(run(&["--enabled", "non"]).0 && !Assistant::is_enabled(&config));
    assert!(Assistant::load(&config).unwrap().previews);
}
