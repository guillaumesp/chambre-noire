//! Suggestions measured on simulated photographers. This proves that the method finds a
//! consistent taste and doubts an inconsistent one, not that it suits real photos.
use chambre_noire::media::{Context, Shot};
use chambre_noire::params::{Edit, Mask, Shape, WhiteBalance};
use chambre_noire::style::*;

struct Random(u64);

impl Random {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
    fn within(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.next()
    }
    /// Roughly normal, of standard deviation `s`.
    fn noise(&mut self, s: f32) -> f32 {
        s * ((0..6).map(|_| self.next()).sum::<f32>() - 3.0) * 1.41
    }
}

/// Four kinds of light: sun, shade, indoors, night.
fn scene(r: &mut Random, minute: usize) -> (Shot, Context) {
    let kind = (r.next() * 4.0) as usize;
    let (ev, temp, iso) = [(14.5, 5400.0, 100), (11.0, 7000.0, 400), (6.0, 3200.0, 3200), (2.0, 3600.0, 12800)][kind];
    let median = -3.5 + r.noise(0.8);
    let light = ev + r.noise(0.7);
    let shot = Shot {
        taken: Some(format!("2025-{:02}-{:02} {:02}:{:02}:00", 1 + minute / 40320, 1 + minute / 1440 % 28, minute / 60 % 24, minute % 60)),
        camera: "Sony ILCE-7M4".into(),
        lens: ["FE 35mm F1.4 GM", "FE 200-600mm"][(r.next() * 2.0) as usize].into(),
        iso: Some(iso),
        focal: Some(35.0),
        aperture: Some(2.8),
        shutter: Some(2.8f64.powi(2) / 2f64.powf(light as f64 + (iso as f64 / 100.0).log2())),
    };
    let spread = r.within(1.5, 3.5);
    let context = Context {
        version: Context::VERSION,
        temp: temp + r.noise(200.0),
        tint: r.noise(4.0),
        luma_ev: std::array::from_fn(|i| median + (i as f32 - 3.0) * spread / 2.0),
        clipped: 0.0,
        crushed: 0.0,
        histogram: vec![],
        mean_a: r.noise(0.01),
        mean_b: r.noise(0.02),
        chroma: r.within(0.03, 0.08),
        hues: [0.125; 8],
    };
    (shot, context)
}

/// A taste: settings chosen for a scene. Real people waver by about half a noticeable step.
type Taste = fn(&Shot, &Context, &mut Random) -> Edit;

fn by_light(s: &Shot, c: &Context, r: &mut Random) -> Edit {
    let l = light(s).unwrap();
    let mut e = Edit::default();
    e.tone.exposure = (-3.0 - c.luma_ev[3]) * 0.8 + r.noise(0.15);
    e.tone.highlights = if l > 12.0 { -50.0 } else { -15.0 } + r.noise(8.0);
    e.tone.shadows = if l > 8.0 { 30.0 } else { 5.0 } + r.noise(8.0);
    e.tone.contrast = 10.0 + r.noise(5.0);
    e.vibrance = 15.0 + r.noise(5.0);
    if l < 8.0 {
        e.noise_luma = 40.0 + r.noise(8.0);
        e.wb = WhiteBalance::Custom { temp: c.temp + 500.0 + r.noise(80.0), tint: c.tint };
    }
    e
}

fn always_the_same(_: &Shot, _: &Context, r: &mut Random) -> Edit {
    let mut e = Edit::default();
    e.tone.exposure = 0.3 + r.noise(0.15);
    e.tone.contrast = 15.0 + r.noise(5.0);
    e.vibrance = 20.0 + r.noise(5.0);
    e
}

fn at_random(_: &Shot, _: &Context, r: &mut Random) -> Edit {
    let mut e = Edit::default();
    e.tone.exposure = r.within(-2.0, 2.0);
    e.tone.contrast = r.within(-60.0, 60.0);
    e.vibrance = r.within(-60.0, 60.0);
    e
}

/// `n` photos, in bursts of `burst` shots of the same scene edited alike.
fn history(taste: Taste, n: usize, burst: usize, seed: u64) -> Vec<Example> {
    let mut r = Random(seed * 7919 + 1);
    for _ in 0..1000 {
        r.next();
    }
    let mut out: Vec<Example> = vec![];
    for i in 0..n {
        let example = match out.last() {
            Some(e) if i % burst != 0 => Example { photo: i as i64, ..e.clone() },
            _ => {
                let (shot, context) = scene(&mut r, i * 200);
                let edit = taste(&shot, &context, &mut r);
                Example { photo: i as i64, name: format!("DSC{i}.ARW"), shot, context, edit }
            }
        };
        out.push(example);
    }
    out
}

fn evaluate(taste: Taste, n: usize, burst: usize) -> Evaluation {
    // Mean over several photographers with the same taste.
    let all: Vec<Evaluation> = (1..=5).map(|s| Style::new(history(taste, n, burst, s)).evaluate(0.5)).collect();
    let mean = |f: &dyn Fn(&Evaluation) -> &Gaps| {
        let n: usize = all.iter().map(|e| f(e).photos).sum();
        let m = |g: &dyn Fn(&Gaps) -> f32| all.iter().map(|e| g(f(e)) * f(e).photos as f32).sum::<f32>() / n.max(1) as f32;
        Gaps {
            photos: n,
            suggestion: m(&|g| g.suggestion),
            no_edit: m(&|g| g.no_edit),
            median_edit: m(&|g| g.median_edit),
            exposure_ev: std::array::from_fn(|i| m(&|g| g.exposure_ev[i])),
        }
    };
    Evaluation {
        all: mean(&|e| &e.all),
        without_same_moment: mean(&|e| &e.without_same_moment),
        sure: mean(&|e| &e.sure),
        doubtful: mean(&|e| &e.doubtful),
    }
}

/// `cargo test --test style -- --nocapture` prints the table.
#[test]
fn leave_one_out_against_baselines() {
    println!("taste, photos: suggestion / no edit / median edit (steps); exposure (EV); sure share, gap sure / doubtful");
    let show = |name: &str, taste: Taste, n: usize| -> Evaluation {
        let e = evaluate(taste, n, 1);
        let (g, x) = (&e.without_same_moment, e.without_same_moment.exposure_ev);
        println!(
            "{name:9} {n:4}: {:.2} / {:.2} / {:.2}; {:.2} / {:.2} / {:.2}; {:3.0} %, {:.2} / {:.2}",
            g.suggestion, g.no_edit, g.median_edit, x[0], x[1], x[2],
            100.0 * e.sure.photos as f32 / g.photos as f32, e.sure.suggestion, e.doubtful.suggestion
        );
        e
    };
    for n in [10, 30, 100, 300] {
        let e = show("by light", by_light, n);
        let g = &e.without_same_moment;
        assert!(n < 30 || (g.suggestion < 0.75 * g.median_edit && g.suggestion < 0.5 * g.no_edit), "{g:?}");
        let e = show("constant", always_the_same, n);
        let g = &e.without_same_moment;
        assert!(n < 30 || (g.suggestion < 1.35 * g.median_edit && g.suggestion < 0.5 * g.no_edit), "{g:?}");
        let e = show("random", at_random, n);
        let share = e.sure.photos as f32 / e.without_same_moment.photos as f32;
        assert!(share < 0.02, "no taste to imitate, yet sure of {share}");
    }
    assert!(evaluate(by_light, 300, 1).sure.photos > 0);
}

#[test]
fn bursts_do_not_flatter_the_strict_figure() {
    let e = evaluate(by_light, 100, 5);
    println!("bursts of 5: {:.2} with, {:.2} without the same moment", e.all.suggestion, e.without_same_moment.suggestion);
    assert!(e.all.suggestion < 0.1 && e.without_same_moment.suggestion > 0.2);
}

#[test]
fn suggestions_leave_crop_and_masks_alone() {
    let mut h = history(by_light, 40, 1, 3);
    for e in &mut h {
        e.edit.geometry.crop = [0.1, 0.1, 0.9, 0.9];
        e.edit.masks.push(Mask::new("m", Shape::Brush { strokes: vec![] }));
    }
    let (shot, context) = (h[0].shot.clone(), h[0].context.clone());
    let mut current = Edit::default();
    current.geometry.angle = 2.0;
    let s = Style::new(h).suggest(0, &shot, &context, &current, 0.5).unwrap();
    assert_eq!((s.edit.geometry, s.edit.masks.len()), (current.geometry, 0));
    assert!(s.examples.iter().all(|e| e.photo != 0), "a photo is no example for itself");
}

#[test]
fn no_example_no_suggestion() {
    let mut r = Random(5);
    let (shot, context) = scene(&mut r, 0);
    let s = Style::new(vec![]);
    assert!(s.suggest(1, &shot, &context, &Edit::default(), 0.5).is_none());
    assert_eq!((s.habits().len(), s.evaluate(0.5)), (0, Evaluation::default()));
    let (confidence, doubts, _) = s.check(1, &shot, &context, &Edit::default(), 0.5);
    assert_eq!((confidence, doubts[0].kind), (0.0, DoubtKind::FewExamples));
}

#[test]
fn habits_describe_each_light() {
    let g = Style::new(history(by_light, 200, 1, 2)).habits();
    let of = |context: &str, setting: &str| {
        let g = g.iter().find(|g| g.context == context).unwrap_or_else(|| panic!("{context}: {g:#?}"));
        g.settings.iter().find(|s| s.setting == setting).map(|s| s.median)
    };
    assert!((of("light: bright daylight", "highlights").unwrap() + 50.0).abs() < 6.0);
    assert!((of("light: night", "highlights").unwrap() + 15.0).abs() < 6.0);
    assert_eq!(of("light: bright daylight", "noise_luma"), None, "never used there");
    assert!((of("ISO: above 6400", "noise_luma").unwrap() - 40.0).abs() < 6.0);
    assert!(of("light: night", "warmth_mired").unwrap() > 20.0);
    assert!(g[0].context == "all photos" && g[0].photos == 200);
}
