use chambre_noire::params::*;
use chambre_noire::xmp::*;
use std::path::Path;

const HEAD: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/""#;

fn doc(attrs: &str, elements: &str) -> String {
    format!("{HEAD} {attrs}>{elements}</rdf:Description></rdf:RDF></x:xmpmeta>")
}

fn import(attrs: &str, elements: &str) -> (Preset, String) {
    let (p, w) = import_str(&doc(attrs, elements), "fallback").unwrap();
    (p, w.join("\n"))
}

fn check_orange_blue(p: &Preset, w: &[String]) {
    let e = &p.edit;
    let c: Vec<[u32; 2]> = e.curves.rgb.0.iter().map(|p| p.map(|v| (v * 255.0).round() as u32)).collect();
    assert_eq!(c, [[0, 34], [50, 51], [181, 181], [255, 255]]);
    let mut bands = [Band::default(); 8];
    bands[1] = Band { hue: -15.0, sat: 21.0, lum: 0.0 };
    bands[5] = Band { hue: -7.0, sat: 9.0, lum: 0.0 };
    assert_eq!(e.bands, bands);
    assert_eq!((e.sharpen, e.noise_color, e.noise_luma), (40.0, 25.0, 0.0));
    assert_eq!(e.tone, Tone::default(), "settings of the nested profile must not be read");
    assert!(!p.include_wb && !p.include_masks);
    let w = w.join("\n");
    assert!(w.contains("FilterList / Table_*") && w.contains("« Adobe Color »"), "{w}");
    assert_eq!(w.lines().count(), 2, "{w}");

    // Settings the preset does not hold must survive.
    let mut current = rich_edit();
    current.tone.exposure = 0.8;
    let r = p.apply(&current);
    let mut want = current.clone();
    want.sharpen = 40.0;
    want.noise_luma = 0.0;
    want.noise_color = 25.0;
    want.curves = Curves { rgb: e.curves.rgb.clone(), ..r.curves.clone() };
    want.bands = r.bands;
    want.grading = r.grading;
    assert_eq!(r, want);
    assert_eq!((r.tone.exposure, r.tone.highlights, r.vibrance), (0.8, -40.0, 12.0));
    assert_eq!((r.bands[1].hue, r.bands[1].sat, r.bands[5].hue, r.bands[5].sat), (-15.0, 21.0, -7.0, 9.0));
}

#[test]
fn sample_preset() {
    let f = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/lightroom-preset.xmp");
    let (p, w) = import_preset(&f).unwrap();
    assert_eq!(p.name, "Orange & blue");
    check_orange_blue(&p, &w);
}

/// Real preset, if `CHAMBRE_NOIRE_XMP` gives its path.
#[test]
fn real_preset() {
    let Some(f) = std::env::var_os("CHAMBRE_NOIRE_XMP") else {
        return eprintln!("skipped: CHAMBRE_NOIRE_XMP not set");
    };
    let (p, w) = import_preset(Path::new(&f)).unwrap();
    println!("{}:\n{}", p.name, w.join("\n"));
    assert_eq!(p.name, "1.1.All_Orange&Blue");
    check_orange_blue(&p, &w);
}

#[test]
fn attributes_or_elements() {
    let a = import(r#"crs:Exposure2012="+1.35" crs:Contrast2012="-12" crs:Texture="7""#, "").0;
    let b = import(
        "",
        "<crs:Exposure2012>+1.35</crs:Exposure2012><crs:Contrast2012> -12 </crs:Contrast2012><crs:Texture>7</crs:Texture>",
    )
    .0;
    assert_eq!(a.edit, b.edit);
    assert_eq!((a.edit.tone.exposure, a.edit.tone.contrast, a.edit.tone.texture), (1.35, -12.0, 7.0));
    assert_eq!(a.name, "fallback");
}

#[test]
fn white_balance() {
    let (p, _) = import(r#"crs:WhiteBalance="As Shot" crs:Temperature="4800" crs:Tint="+5""#, "");
    assert!(p.include_wb && p.edit.wb == WhiteBalance::AsShot);
    let (p, _) = import(r#"crs:WhiteBalance="Custom" crs:Temperature="4800" crs:Tint="+5""#, "");
    assert!(p.include_wb && p.edit.wb == WhiteBalance::Custom { temp: 4800.0, tint: 5.0 });
    let (p, w) = import(r#"crs:IncrementalTemperature="12" crs:IncrementalTint="0""#, "");
    assert!(!p.include_wb && w.contains("IncrementalTemperature = 12") && !w.contains("IncrementalTint"));
    let (p, w) = import(r#"crs:WhiteBalance="Auto""#, "");
    assert!(!p.include_wb && w.contains("automatique"));
    let (p, w) = import(r#"crs:Tint="4""#, "");
    assert!(!p.include_wb && w.contains("incomplète"));
    assert!(!import(r#"crs:Texture="0""#, "").0.include_wb);
}

#[test]
fn missing_is_not_zero() {
    let current = rich_edit();
    let (p, w) = import(r#"crs:Exposure2012="0" crs:HueAdjustmentPurple="-4" crs:Contrast2012="abc""#, "");
    assert_eq!(p.only, Some(vec![Setting::Exposure, Setting::BandHue(6)]));
    let mut want = current.clone();
    want.tone.exposure = 0.0;
    want.bands[6].hue = -4.0;
    assert_eq!(p.apply(&current), want);
    // Unreadable values are reported, and leave the image alone.
    assert!(w.contains("Contrast2012") && !w.contains("neutre"), "{w}");
}

#[test]
fn partial_presets_and_json() {
    // Files saved before `only` existed carry every setting, and are still written that way.
    let old = r#"{"name":"Old","edit":{"tone":{"contrast":5.0}}}"#;
    let p: Preset = serde_json::from_str(old).unwrap();
    assert_eq!(p.only, None);
    assert!(!serde_json::to_string(&p).unwrap().contains("only"));
    let r = p.apply(&rich_edit());
    assert_eq!((r.tone.contrast, r.tone.exposure, r.vibrance), (5.0, 0.0, 0.0));

    let (p, _) = import(r#"crs:Texture="9" crs:ColorGradeMidtoneSat="5""#, "");
    let q: Preset = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
    assert_eq!(p, q);
    let r = q.apply(&rich_edit());
    assert_eq!(r.grading[1], Grade { hue: 200.0, amount: 5.0 });
    // An out of range index, in a hand-edited file, is harmless.
    let bad = Preset { only: Some(vec![Setting::BandHue(99), Setting::GradeHue(3)]), ..q };
    assert_eq!(bad.apply(&rich_edit()), rich_edit());
}

#[test]
fn ignored_settings_are_reported() {
    let (_, w) = import(
        r#"crs:ParametricDarks="-20" crs:Dehaze="+10" crs:GrainAmount="0" crs:SplitToningBalance="5" crs:Unknown="3" crs:HasCrop="True""#,
        r#"<crs:MaskGroupBasedCorrections><rdf:Seq><rdf:li crs:What="Correction"/></rdf:Seq></crs:MaskGroupBasedCorrections>
           <crs:CircularGradientBasedCorrections><rdf:Seq/></crs:CircularGradientBasedCorrections>"#,
    );
    for s in ["ParametricDarks = -20", "voile", "SplitToningBalance", "Unknown", "Recadrage", "Masques Lightroom"] {
        assert!(w.contains(s), "\"{s}\" missing from:\n{w}");
    }
    assert!(!w.contains("Grain") && !w.contains("radiaux"), "{w}");
}

#[test]
fn black_and_white_and_grading() {
    let (p, w) = import(
        r#"crs:ConvertToGrayscale="True" crs:GrayMixerBlue="-30" crs:SaturationAdjustmentBlue="50" crs:Vibrance="20"
           crs:SplitToningShadowHue="240" crs:SplitToningShadowSaturation="15" crs:ColorGradeMidtoneHue="60" crs:ColorGradeMidtoneSat="8""#,
        "",
    );
    let e = p.edit;
    assert_eq!(e.tone.saturation, -100.0);
    assert_eq!(e.bands[5].lum, -30.0);
    let only = p.only.unwrap();
    assert!(only.contains(&Setting::Saturation) && only.contains(&Setting::BandLum(5)));
    assert!(!only.contains(&Setting::BandLum(1)));
    assert!((e.grading[0].hue - 264.05).abs() < 0.1 && e.grading[0].amount == 15.0);
    assert!((e.grading[1].hue - 109.77).abs() < 0.1 && e.grading[1].amount == 8.0);
    assert_eq!(e.grading[2], Grade::default());
    assert!(w.contains("Noir et blanc approché") && w.contains("Virage approché"));
}

#[test]
fn invalid_values() {
    let (p, w) = import(
        r#"crs:Exposure2012="99" crs:Contrast2012="abc" crs:Shadows2012="NaN" crs:Whites2012="1e999" crs:Sharpness="150" crs:WhiteBalance="Custom" crs:Temperature="50000""#,
        r#"<crs:ToneCurvePV2012><rdf:Seq><rdf:li>300, -5</rdf:li><rdf:li>x</rdf:li><rdf:li>10, 20</rdf:li><rdf:li>10, 30</rdf:li></rdf:Seq></crs:ToneCurvePV2012>
           <crs:ToneCurvePV2012Red><rdf:Seq><rdf:li>nan, inf</rdf:li></rdf:Seq></crs:ToneCurvePV2012Red>"#,
    );
    let e = p.edit;
    assert_eq!((e.tone.exposure, e.tone.contrast, e.tone.shadows, e.tone.whites, e.sharpen), (5.0, 0.0, 0.0, 0.0, 100.0));
    assert_eq!(e.wb, WhiteBalance::Custom { temp: 14000.0, tint: 0.0 });
    assert_eq!(e.curves.rgb.0, [[10.0 / 255.0, 20.0 / 255.0], [1.0, 0.0]]);
    assert!(e.curves.r.is_identity());
    for s in ["Contrast2012", "Shadows2012", "Whites2012", "Exposure2012 = 99", "2 point(s)", "Red inexploitable"] {
        assert!(w.contains(s), "\"{s}\" missing from:\n{w}");
    }
    for bad in ["", "not xml", "<a/>", "<x:xmpmeta", &doc("", "")] {
        assert!(import_str(bad, "x").is_err());
    }
}

fn rich_edit() -> Edit {
    let mut e = Edit {
        look: Look::Neutral,
        camera_profile: Some("C:\\Profiles\\é<&>\"'\u{1}\u{ffff}.dcp".into()),
        wb: WhiteBalance::Custom { temp: 5234.5, tint: -7.3 },
        vibrance: 12.0,
        sharpen: 40.0,
        noise_luma: 10.0,
        noise_color: 25.0,
        geometry: Geometry { turns: 1, angle: 2.35, crop: [0.1, 0.123456, 0.87, 0.9] },
        ..Default::default()
    };
    e.tone = Tone { exposure: 0.35, contrast: -12.0, highlights: -40.0, shadows: 33.0, whites: 5.0, blacks: -6.0, texture: 7.0, clarity: 8.0, saturation: -9.0 };
    e.bands[6] = Band { hue: 1.0, sat: -2.0, lum: 3.0 };
    e.grading[1] = Grade { hue: 200.0, amount: 20.0 };
    e.curves.g = Curve(vec![[0.0, 0.1], [0.5, 0.6], [1.0, 1.0]]);
    let mut m = Mask::new("Sky ]]> <b> & \"dusk\"\n", Shape::Brush {
        strokes: vec![Stroke { points: vec![[0.1, 0.2], [1.0 / 3.0, 0.7]], radius: 0.05, hardness: 0.5, flow: 1.0, erase: false }],
    });
    m.tone.exposure = -0.7;
    e.masks.push(m);
    e
}

#[test]
fn round_trip() {
    let e = rich_edit();
    let x = to_xmp(&e);
    assert_eq!(from_xmp_embedded(&x).unwrap().as_ref(), Some(&portable(&e)), "exact settings");
    assert_eq!(from_xmp_embedded(&to_xmp(&Edit::default())).unwrap(), Some(Edit::default()));
    assert_eq!(from_xmp_embedded(&doc(r#"crs:Texture="1""#, "")).unwrap(), None);

    // Read back through the Lightroom translation alone.
    let r = import_str(&x, "x").unwrap().0.edit;
    assert_eq!((r.tone, r.bands, r.vibrance, r.sharpen), (e.tone, e.bands, e.vibrance, e.sharpen));
    assert_eq!((r.noise_luma, r.noise_color), (e.noise_luma, e.noise_color));
    assert_eq!(r.wb, WhiteBalance::Custom { temp: 5234.0, tint: -7.0 });
    assert!((r.grading[1].hue - 200.0).abs() < 1.0 && r.grading[1].amount == 20.0);
    assert!(r.curves.g.0.iter().zip(&e.curves.g.0).all(|(a, b)| (a[1] - b[1]).abs() < 0.003));
    assert!(r.curves.rgb.is_identity());
}

#[test]
fn crop_depends_on_the_image() {
    let e = rich_edit();
    assert!(to_xmp(&e).contains("crs:HasCrop=\"False\""));
    let t = Target { frame: Some(Frame { w: 7008, h: 4672, orientation: 1 }), optics_embedded: true };
    let x = to_xmp_for(&e, &t);
    for s in ["crs:HasCrop=\"True\"", "crs:CropAngle=\"-2.35", "tiff:Orientation=\"6\"", "crs:LensProfileEnable=\"0\""] {
        assert!(x.contains(s), "\"{s}\" missing");
    }
}

#[test]
fn merge_with_an_existing_xmp() {
    let old = format!(
        "\u{feff}<?xpacket begin='\u{feff}' id='W5M0MpCehiHzreSzNTczkc9d'?>\n{}\n<?xpacket end='w'?>\0\0",
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
        <rdf:Description rdf:about="uuid:é" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
          xmlns:tiff="http://ns.adobe.com/tiff/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/"
          xmp:Rating="4" crs:Exposure2012="+2.00" tiff:Orientation="1" crs:Dehaze="5">
         <dc:subject><rdf:Bag><rdf:li>café &amp; co</rdf:li></rdf:Bag></dc:subject>
         <crs:ToneCurvePV2012><rdf:Seq><rdf:li>0, 99</rdf:li></rdf:Seq></crs:ToneCurvePV2012>
        </rdf:Description></rdf:RDF></x:xmpmeta>"#
    );
    let t = Target { frame: Some(Frame { w: 7008, h: 4672, orientation: 1 }), ..Default::default() };
    let e = rich_edit();
    let a = merge(&old, &e, &t).unwrap();
    for s in ["xmp:Rating=\"4\"", "café &amp; co", "rdf:about=\"uuid:é\"\n"] {
        assert!(a.contains(s), "\"{s}\" lost");
    }
    assert!(!a.contains("Dehaze") && !a.contains("0, 99") && !a.contains("+2.00"));
    assert_eq!(a.matches("tiff:Orientation=").count(), 1);
    assert_eq!(from_xmp_embedded(&a).unwrap(), Some(portable(&e)));
    // A second merge replaces the first one, without accumulation.
    let b = merge(&a, &Edit::default(), &t).unwrap();
    assert_eq!(b.matches("<cn:Edit>").count(), 1);
    assert_eq!(from_xmp_embedded(&b).unwrap(), Some(Edit::default()));
    let again = merge(&merge(&a, &e, &t).unwrap(), &e, &t).unwrap();
    assert!(again.len() <= a.len() + 8, "the XMP grows on every save");
    assert!(merge("broken <", &e, &t).is_none());
}

#[test]
fn only_the_profile_file_name_is_embedded() {
    let name = |p: &str| portable(&Edit { camera_profile: Some(p.into()), ..Default::default() }).camera_profile;
    for p in ["C:\\Users\\jane\\Camera ST.dcp", "/home/jane/Camera ST.dcp", "C:/Users/jane/Camera ST.dcp", "Camera ST.dcp"] {
        assert_eq!(name(p), Some("Camera ST.dcp".into()));
    }
    let x = to_xmp(&rich_edit());
    assert!(!x.contains("Profiles") && x.contains(".dcp"));
}

const FRAME: Frame = Frame { w: 7008, h: 4672, orientation: 6 };

/// Turns every crs attribute into an element, as other software may do.
fn reserialize(x: &str) -> String {
    let (head, tail) = x.split_once("  <crs:ToneCurvePV2012>").unwrap();
    let (mut attrs, mut elements) = (String::new(), String::new());
    for l in head.lines() {
        match l.trim().strip_prefix("crs:").and_then(|l| l.split_once("=\"")) {
            Some((k, v)) => {
                let (v, end) = v.split_once('"').unwrap();
                elements = format!("<crs:{k}> {v} </crs:{k}>\n{elements}");
                attrs.push_str(end);
            }
            None => attrs.push_str(&format!("{l}\n")),
        }
    }
    format!("{attrs}{elements}  <crs:ToneCurvePV2012>{tail}")
}

#[test]
fn rewriting_is_not_an_external_edit() {
    let e = portable(&rich_edit());
    for optics_embedded in [false, true] {
        let x = to_xmp_for(&e, &Target { frame: Some(FRAME), optics_embedded });
        let check = |x: &str| assert_eq!(external_edit(x, &e, Some(&FRAME)).unwrap(), None);
        check(&x);
        let r = reserialize(&x);
        assert!(!r.contains("crs:Exposure2012=\"") && r.contains("<crs:Exposure2012> +0.35 <"));
        check(&r);
        check(&x.replace("crs:Contrast2012=\"-12\"", "crs:Contrast2012=\"-12.0\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmp:Rating=\"5\""));
        // Neutral values, metadata and default profile that Lightroom adds on its own.
        check(&x.replace(
            "crs:HasSettings=\"True\"",
            "crs:HasSettings=\"True\" crs:SharpenRadius=\"+1.0\" crs:SharpenDetail=\"25\" crs:GrainAmount=\"0\" crs:Dehaze=\"0\"
             crs:LuminanceNoiseReductionDetail=\"50\" crs:RawFileName=\"a.dng\" crs:CameraProfile=\"Adobe Standard\" crs:PerspectiveScale=\"100\"",
        ).replace("crs:Version=\"15.4\"", "crs:Version=\"19.1\""));
    }
    // "As Shot" with the temperature Lightroom computed.
    let x = to_xmp(&Edit::default()).replace("\"As Shot\"", "\"As Shot\" crs:Temperature=\"5100\" crs:Tint=\"+8\"");
    assert_eq!(external_edit(&x, &Edit::default(), None).unwrap(), None);
    // XMP without record: nothing to compare with.
    assert_eq!(external_edit(&doc(r#"crs:Texture="1""#, ""), &e, None).unwrap(), None);
}

#[test]
fn external_edits_are_detected() {
    let e = portable(&rich_edit());
    let x = to_xmp_for(&e, &Target { frame: Some(FRAME), optics_embedded: false });
    let change = |from: &str, to: &str| {
        // First occurrence only: the second one is our record.
        assert!(x.contains(from), "{from}");
        external_edit(&x.replacen(from, to, 1), &e, Some(&FRAME)).unwrap().expect(from)
    };
    // Only what changed moves; the rest keeps its exact value (tint -7.3, masks...).
    let mut want = e.clone();
    want.tone.exposure = 1.25;
    assert_eq!(change("crs:Exposure2012=\"+0.35\"", "crs:Exposure2012=\"+1.25\"").edit, want);
    let mut want = e.clone();
    want.wb = WhiteBalance::AsShot;
    assert_eq!(change("\"Custom\"", "\"As Shot\"").edit, want);
    let mut want = e.clone();
    want.tone.contrast = 0.0;
    assert_eq!(change("crs:Contrast2012=\"-12\"", "").edit, want, "a removed setting is neutral");
    let mut want = e.clone();
    want.curves.g = Curve(vec![[0.0, 0.2], [128.0 / 255.0, 0.6], [1.0, 1.0]]);
    assert_eq!(change("<rdf:li>0, 26</rdf:li>", "<rdf:li>0, 51</rdf:li>").edit, want);
    let mut want = e.clone();
    want.lens = LensCorrection { distortion: false, vignetting: false, chromatic: true };
    assert_eq!(change("crs:LensProfileEnable=\"1\"", "crs:LensProfileEnable=\"0\"").edit, want);
    let mut want = e.clone();
    want.geometry = Geometry { turns: 1, ..Default::default() };
    assert_eq!(change("crs:HasCrop=\"True\"", "crs:HasCrop=\"False\"").edit, want);

    // Changes we cannot translate are flagged too, with the reason.
    let r = change("crs:HasSettings=", "crs:Dehaze=\"+20\" crs:HasSettings=");
    assert_eq!(r.edit, e);
    assert!(r.warnings.iter().any(|w| w.contains("Dehaze = +20")), "{:?}", r.warnings);
    let mask = "<crs:MaskGroupBasedCorrections><rdf:Seq><rdf:li>x</rdf:li></rdf:Seq></crs:MaskGroupBasedCorrections><crs:ToneCurvePV2012>";
    assert!(change("<crs:ToneCurvePV2012>", mask).warnings.iter().any(|w| w.contains("Masques")));

    // A new crop, written by our own exporter, comes back as geometry.
    let mut cropped = e.clone();
    cropped.geometry = Geometry { turns: 1, angle: -1.5, crop: [0.2, 0.25, 0.7, 0.8] };
    let y = to_xmp_for(&cropped, &Target { frame: Some(FRAME), optics_embedded: false });
    let crs = |s: &str| {
        let a = s.find("crs:HasCrop").unwrap();
        s[a..a + s[a..].find("crs:CropConstrain").unwrap()].to_owned()
    };
    let g = change(&crs(&x), &crs(&y)).edit.geometry;
    assert!((g.angle + 1.5).abs() < 1e-3 && g.turns == 1);
    assert!(g.crop.iter().zip(cropped.geometry.crop).all(|(a, b)| (a - b).abs() < 1e-4), "{g:?}");
}
