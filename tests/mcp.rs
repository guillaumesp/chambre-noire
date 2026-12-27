//! The MCP server as a client sees it: a real process, spoken to over its standard input
//! and output. Every line it prints must be a protocol message.
#![cfg(feature = "mcp")]
mod common;
#[path = "common/v4.rs"]
mod v4;
use chambre_noire::core::*;
use chambre_noire::params::{Preset, sidecar_path};
use chambre_noire::settings::{Assistant, config_dir};
use common::*;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
    next: i64,
    /// Everything received.
    heard: String,
    progress: Vec<Value>,
    /// Folder that must never be mentioned.
    root: String,
}

/// Result of a tool.
struct Answer {
    json: Value,
    image: Option<String>,
    error: bool,
}

impl Client {
    /// Allowed by the user, which is not so at first.
    fn start(l: &Lab) -> Client {
        allow(l, |a| a.enabled = true);
        Client::connect(l)
    }

    fn connect(l: &Lab) -> Client {
        let mut child = Command::new(env!("CARGO_BIN_EXE_chambre-noire-mcp"))
            .env("CHAMBRE_NOIRE_DIR", l.root())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (stdin, out) = (child.stdin.take(), BufReader::new(child.stdout.take().unwrap()));
        let root = l.root().display().to_string().trim_start_matches(r"\\?\").to_owned();
        let mut c = Client { child, stdin, out, next: 0, heard: String::new(), progress: vec![], root };
        let hello = c.request("initialize", json!({
            "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}
        }));
        assert_eq!(hello["result"]["serverInfo"]["name"], "chambre-noire");
        c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        c
    }

    fn send(&mut self, v: Value) {
        writeln!(self.stdin.as_mut().unwrap(), "{v}").unwrap();
    }

    fn receive(&mut self) -> Value {
        let mut line = String::new();
        assert!(self.out.read_line(&mut line).unwrap() > 0, "the server stopped");
        self.heard += &line;
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("not a protocol message: {line}"));
        assert_eq!(v["jsonrpc"], "2.0");
        v
    }

    fn ask(&mut self, method: &str, params: Value) -> i64 {
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params}));
        self.next
    }

    fn wait(&mut self, id: i64) -> Value {
        loop {
            let v = self.receive();
            if v["id"] == id {
                return v;
            }
            assert_eq!(v["method"], "notifications/progress", "{v}");
            self.progress.push(v["params"].clone());
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.ask(method, params);
        self.wait(id)
    }

    fn call(&mut self, tool: &str, arguments: Value) -> Answer {
        let r = self.request("tools/call", json!({"name": tool, "arguments": arguments, "_meta": {"progressToken": "t"}}));
        let content = r["result"]["content"].as_array().unwrap_or_else(|| panic!("{tool}: {r}")).clone();
        let image = content.get(1).map(|i| {
            assert_eq!((&i["type"], &i["mimeType"]), (&json!("image"), &json!("image/jpeg")));
            i["data"].as_str().unwrap().to_owned()
        });
        Answer { json: serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap(), image, error: r["result"]["isError"] == true }
    }

    fn ok(&mut self, tool: &str, arguments: Value) -> Value {
        let a = self.call(tool, arguments);
        assert!(!a.error, "{tool}: {}", a.json);
        a.json
    }

    /// Error code and message.
    fn refused(&mut self, tool: &str, arguments: Value) -> (String, String) {
        let a = self.call(tool, arguments);
        assert!(a.error && a.image.is_none(), "{tool}: {}", a.json);
        (a.json["error"].as_str().unwrap().into(), a.json["message"].as_str().unwrap().into())
    }

    /// Ends the session and checks what was said during it.
    fn stop(mut self) -> String {
        drop(self.stdin.take());
        let mut rest = String::new();
        std::io::Read::read_to_string(&mut self.out, &mut rest).unwrap();
        assert_eq!(rest, "");
        assert!(self.child.wait().unwrap().success());
        let escaped = self.root.replace('\\', "\\\\\\\\");
        for private in [self.root.as_str(), &escaped, "12.3456", "65.4321"] {
            assert!(!self.heard.contains(private), "{private} in {}", self.heard);
        }
        std::mem::take(&mut self.heard)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn allow(l: &Lab, f: impl FnOnce(&mut Assistant)) {
    let config = config_dir(&l.path("catalogue"));
    let mut a = Assistant::load(&config).unwrap();
    f(&mut a);
    a.save(&config).unwrap();
}

fn numbers(v: &Value) -> Vec<Id> {
    v.as_array().unwrap_or_else(|| panic!("{v}")).iter().map(|v| v.as_i64().unwrap()).collect()
}

const TOOLS: [&str; 24] = [
    "answer_reviews", "auto_edit", "change_collections", "delete_preset", "edit_history", "edit_photos", "export_photos", "get_photo",
    "import_photos", "library_status", "list_collections", "list_presets", "list_reviews", "maintain_library", "mark_photos",
    "measure_photos", "photo_statistics", "preview_photo", "read_journal", "save_preset", "search_photos", "style_summary",
    "suggest_edits", "undo",
];

#[test]
fn tools_are_described() {
    let l = Lab::new(&[]);
    let mut c = Client::start(&l);
    let r = c.request("tools/list", json!({}));
    let tools = r["result"]["tools"].as_array().unwrap();
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(names, TOOLS);
    for t in tools {
        let schema = &t["inputSchema"];
        assert_eq!(schema["type"], "object", "{t}");
        // Refused by the Claude API at the top level.
        assert!(["oneOf", "anyOf", "allOf"].iter().all(|k| schema.get(k).is_none()), "{t}");
        assert!(t["description"].as_str().unwrap().len() > 30 && t["annotations"].is_object(), "{t}");
    }
    let size = r.to_string().len();
    println!("tool list: {size} bytes");
    assert!(size < 45_000);
    // Each tool is called by a test of this file.
    for t in TOOLS {
        assert!([".ok(", ".call(", ".refused("].iter().any(|f| include_str!("mcp.rs").contains(&format!("{f}\"{t}\""))), "{t} is not tested");
    }
    // No permission can be changed from here.
    assert!(!r.to_string().contains("threshold\"") && c.request("tools/call", json!({"name": "allow_images", "arguments": {}}))["error"].is_object());
    c.stop();
}

#[test]
fn library_tools() {
    let l = Lab::new(&[1500, 1600, 1700]);
    let before = l.originals();
    let mut c = Client::start(&l);
    let r = c.ok("import_photos", json!({"folder": l.path("photos")}));
    assert_eq!((&r["added"], r.get("failed")), (&json!(3), None), "{r}");
    let p = numbers(&r["photos"]);
    let (code, message) = c.refused("import_photos", json!({"folder": l.path("absent")}));
    assert!(code == "failed" && message.contains("introuvable"), "{code} {message}");
    assert_eq!(c.refused("import_photos", json!({"folder": l.path("photos"), "copy": true})).0, "not_allowed");
    std::fs::create_dir_all(l.path("preferences")).unwrap();
    std::fs::write(l.path("preferences/preferences.json"), json!({"copy_to": l.path("copies"), "zoom": 1.5}).to_string()).unwrap();
    l.add("card", &[2000, 2100, 2200, 2300]);
    let card = tree(&l.path("card"));
    assert_eq!(c.ok("import_photos", json!({"folder": l.path("card"), "copy": true}))["added"], 4);
    assert_eq!(tree(&l.path("card")), card);
    assert_eq!(tree(&l.path("copies")).len(), 4);

    let r = c.ok("mark_photos", json!({"photos": {"photos": [p[0], p[1]]}, "rating": 4, "add_keywords": ["Mer"]}));
    assert_eq!(numbers(&r["photos"]), p[..2]);
    let entry = r["journal_entry"].clone();
    let r = c.ok("search_photos", json!({"filter": {"rating_min": 4}, "limit": 1, "sort": {"key": "name", "descending": true}}));
    assert_eq!((&r["total"], &r["next_offset"], &r["photos"][0]["name"]), (&json!(2), &json!(1), &json!("P1.DNG")));
    assert_eq!((&r["photos"][0]["shutter"], &r["photos"][0]["camera"]), (&json!("1/800"), &json!("Test Camera")));
    assert_eq!(c.refused("mark_photos", json!({"photos": {"photos": [999]}, "rating": 1})).0, "not_found");
    assert_eq!(c.refused("mark_photos", json!({"photos": {"photos": [p[0]]}, "rating": 9})).0, "invalid");

    let r = c.ok("library_status", json!({}));
    assert_eq!((&r["photos"], &r["keywords"]["Mer"]), (&json!(7), &json!(2)));
    assert_eq!(r["allowed"], json!({"images": false, "export": false, "import_by_copy": true}));

    // A collection from criteria, in a group that never holds photos itself.
    let change = |c: &mut Client, op: Value| c.ok("change_collections", json!({"operation": op}));
    let group = change(&mut c, json!({"action": "create_group", "name": "Vacances"}))["id"].clone();
    let sea = change(&mut c, json!({"action": "create_collection", "name": "Mer", "parent": group, "photos": {"filter": {"keywords": ["mer"]}}}))["id"].clone();
    let top = change(&mut c, json!({"action": "create_collection", "name": "Top", "photos": {"photos": [p[1]]}}))["id"].clone();
    change(&mut c, json!({"action": "order_photos", "collection": sea, "photos": [p[1]], "before": p[0]}));
    let by_entry = |c: &mut Client, descending: bool| {
        let r = c.ok("search_photos", json!({"sort": {"key": "added", "descending": descending}}));
        r["photos"].as_array().unwrap().iter().map(|p| p["id"].as_i64().unwrap()).collect::<Vec<_>>()
    };
    let (first, last) = (by_entry(&mut c, false), by_entry(&mut c, true));
    assert!(first.is_sorted() && first.len() > 1 && first.iter().rev().eq(&last), "{first:?} {last:?}");
    let r = c.ok("search_photos", json!({"filter": {"node": sea}, "sort": {"key": "manual"}}));
    assert_eq!((&r["photos"][0]["id"], &r["photos"][1]["id"]), (&json!(p[1]), &json!(p[0])));
    let (code, message) = c.refused("change_collections", json!({"operation": {"action": "add_photos", "collection": group, "photos": {"photos": [p[2]]}}}));
    assert!(code == "invalid" && message.contains("« Vacances » est un groupe"), "{message}");
    change(&mut c, json!({"action": "move", "node": top, "to": {"group": group}, "before": sea}));
    change(&mut c, json!({"action": "add_photos", "collection": top, "photos": {"photos": [p[2]]}}));
    change(&mut c, json!({"action": "remove_photos", "collection": sea, "photos": {"photos": [p[1]]}}));
    change(&mut c, json!({"action": "rename", "node": sea, "name": "Océan"}));
    let r = c.ok("list_collections", json!({}));
    assert_eq!(r["nodes"], json!([
        {"id": group, "kind": "group", "name": "Vacances", "photos": 3},
        {"id": top, "kind": "collection", "parent": group, "name": "Top", "photos": 2},
        {"id": sea, "kind": "collection", "parent": group, "name": "Océan", "photos": 1},
    ]));
    assert_eq!(c.ok("search_photos", json!({"filter": {"node": group}}))["total"], 3);
    let r = change(&mut c, json!({"action": "delete", "node": group}));
    assert!(r["collections"] == 2 && r["message"].as_str().unwrap().contains("restent dans la bibliothèque"), "{r}");
    change(&mut c, json!({"action": "delete", "node": group, "confirm": true}));
    assert_eq!(c.ok("list_collections", json!({}))["nodes"], json!([]));
    assert_eq!(c.refused("change_collections", json!({"operation": {"action": "rename", "node": 99, "name": "x"}})).0, "not_found");

    c.ok("undo", json!({"entry": entry}));
    assert_eq!(c.ok("search_photos", json!({"filter": {"rating_min": 1}}))["total"], 0);
    let r = c.ok("read_journal", json!({"limit": 100}));
    let labels: Vec<&str> = r["entries"].as_array().unwrap().iter().map(|e| e["label"].as_str().unwrap()).collect();
    assert_eq!((labels[0], *labels.last().unwrap()), ("Annulation : Note 4, Tag « Mer » (2 photos)", "Import de photos"));
    assert!(r["entries"].as_array().unwrap().iter().all(|e| e["origin"] == "mcp" && e["at"].as_str().unwrap().starts_with("20")));

    // Upkeep: a photo renamed outside, then found again; another one leaves.
    std::fs::rename(l.path("copies"), l.path("moved")).unwrap();
    let r = c.ok("maintain_library", json!({"operation": {"action": "refresh"}}));
    assert_eq!(numbers(&r["missing_files"]).len(), 4);
    let r = c.ok("maintain_library", json!({"operation": {"action": "relink_folder", "folder": l.path("moved")}}));
    assert_eq!((numbers(&r["found"]).len(), &r["still_missing"]), (4, &json!(0)));
    c.ok("maintain_library", json!({"operation": {"action": "remove_photos", "photos": {"photos": [p[2]]}, "confirm": true}}));
    c.ok("maintain_library", json!({"operation": {"action": "backup"}}));
    assert_eq!(c.ok("library_status", json!({}))["photos"], 6);
    assert_eq!(before, l.originals());
    c.stop();
}

/// The user changes it in the application while the server runs.
#[test]
fn the_place_of_the_edits_is_obeyed_and_cannot_be_changed() {
    let l = Lab::new(&[1500, 1500]);
    let mut app = l.app();
    let p = ids(&mut app);
    let mut c = Client::start(&l);
    assert_eq!(c.ok("library_status", json!({}))["edits_saved"], "beside_each_photo");
    let mark = |c: &mut Client, n: u8| c.ok("mark_photos", json!({"photos": {"photos": p}, "rating": n}));
    mark(&mut c, 2);
    let files = tree(&l.path("photos"));
    assert_eq!(files.len(), 4);
    app.execute(Request::ChangeStorage { to: Storage::Library }).unwrap();
    assert_eq!(c.ok("library_status", json!({}))["edits_saved"], "in_the_library_only");
    mark(&mut c, 4);
    let edits = json!([{"photos": {"photos": [p[0]]}, "changes": {"tone": {"exposure": 1.0}}}]);
    let r = c.ok("edit_photos", json!({"edits": edits, "user_request": "éclaircis d’un diaphragme"}));
    c.ok("undo", json!({"entry": r["journal_entry"]}));
    assert!(tree(&l.path("photos")) == files, "no file is touched any more");
    l.add("autres", &[900]);
    let r = c.ok("import_photos", json!({"folder": l.path("autres")}));
    mark(&mut c, 1);
    c.ok("mark_photos", json!({"photos": {"photos": r["photos"]}, "rating": 1}));
    assert_eq!(tree(&l.path("autres")).len(), 1);
    let r = c.ok("maintain_library", json!({"operation": {"action": "remove_photos", "photos": {"photos": [p[0]]}}}));
    assert_eq!(r["edits_lost"], 1, "{r}");
    assert!(!c.request("tools/list", json!({})).to_string().contains("change_storage"));
    app.execute(Request::ChangeStorage { to: Storage::Sidecars }).unwrap();
    assert_eq!(c.ok("library_status", json!({}))["edits_saved"], "beside_each_photo");
    assert_eq!(tree(&l.path("autres")).len(), 2);
    mark(&mut c, 3);
    assert!(std::fs::read_to_string(sidecar_path(&l.path("photos/P0.DNG"))).unwrap().contains("\"rating\": 3"));
    c.stop();
}

#[test]
fn paths_only_on_request() {
    let l = Lab::new(&[1500]);
    let p = ids(&mut l.app())[0];
    let mut c = Client::start(&l);
    assert!(c.ok("get_photo", json!({"photo": p})).get("path").is_none());
    // Messages of the system about files hide their folder.
    std::fs::write(sidecar_path(&l.path("photos/P0.DNG")), "{").unwrap();
    let r = c.ok("get_photo", json!({"photo": p}));
    assert!(r["warnings"][0].as_str().unwrap().contains("P0.DNG.cn.json"), "{r}");
    std::fs::write(l.path("photos/P0.DNG"), b"II*\0").unwrap();
    std::fs::remove_file(sidecar_path(&l.path("photos/P0.DNG"))).unwrap();
    for (tool, a) in [("photo_statistics", json!({"photo": p})), ("measure_photos", json!({"photos": {"photos": [p]}}))] {
        let r = c.call(tool, a).json.to_string();
        assert!(r.contains("message"), "{r}");
    }
    c.stop();
    let mut c = Client::start(&l);
    let r = c.ok("get_photo", json!({"photo": p, "include_path": true}));
    assert_eq!(r["path"], json!(l.path("photos/P0.DNG")));
    assert!(c.ok("search_photos", json!({"include_paths": true}))["photos"][0]["path"].is_string());
}

#[test]
fn edits_while_the_application_is_open() {
    let l = Lab::new(&[1500; 5]);
    let before = l.originals();
    let mut app = l.app();
    let p = ids(&mut app);
    set(&mut app, p[0], exposure(0.5));
    let mut c = Client::start(&l);
    app.changed_elsewhere();

    // No habits yet: everything waits, unless the user asked for these very settings.
    let edits = json!([{"photos": {"photos": p}, "changes": {"tone": {"exposure": 0.3}, "bands": {"blue": {"sat": -10}}}}]);
    let r = c.ok("edit_photos", json!({"edits": edits}));
    assert_eq!((&r["done"], &r["waiting"]), (&json!(0), &json!(5)));
    let r = c.ok("edit_photos", json!({"edits": edits, "user_request": "éclaircis tout de 0,3 et calme le bleu"}));
    assert_eq!((&r["done"], &r["waiting"], &r["waiting_photos"][0]["photo"]), (&json!(4), &json!(1), &json!(p[0])));
    let entry = r["journal_entry"].clone();
    assert!(app.changed_elsewhere());
    let (e, _, automatic) = get(&mut app, p[1]);
    assert_eq!((e.tone.exposure, e.bands[5].sat, automatic), (0.3, -10.0, true));
    assert_eq!(get(&mut app, p[0]), (exposure(0.5), true, false));
    let r = c.ok("get_photo", json!({"photo": p[1]}));
    assert_eq!((&r["settings"], &r["settings_from"]), (&json!({"tone": {"exposure": 0.3}, "bands": {"blue": {"sat": -10.0}}}), &json!("automatic edit")));

    // The user edits in the application; the server sees it, and protects it.
    set(&mut app, p[1], exposure(1.5));
    assert_eq!(c.ok("get_photo", json!({"photo": p[1]}))["settings"]["tone"]["exposure"], 1.5);
    assert_eq!(c.refused("undo", json!({"entry": entry})).0, "superseded");
    assert_eq!(get(&mut app, p[1]).0, exposure(1.5));

    // The queue: read, answered with the words of the user, undone.
    let r = c.ok("list_reviews", json!({}));
    let w = &r["waiting"][0];
    assert_eq!((&r["total"], &w["current"]["tone"]["exposure"], &w["proposed"]["tone"]["exposure"]), (&json!(1), &json!(0.5), &json!(0.3)));
    assert_eq!(w["doubts"], json!(["Photo déjà retouchée à la main."]));
    let answer = |decision: &str, words: &str| json!({"answers": [{"photo": p[0], "decision": decision}], "user_answer": words});
    assert_eq!(c.refused("answer_reviews", answer("accept", " ")).0, "invalid");
    assert_eq!(c.refused("answer_reviews", answer("change", "oui")).0, "invalid");
    let r = c.ok("answer_reviews", json!({
        "answers": [{"photo": p[0], "decision": "change", "changes": {"vibrance": 7}}], "user_answer": "oui, avec plus de vibrance"
    }));
    let (e, _, automatic) = get(&mut app, p[0]);
    assert_eq!((e.tone.exposure, e.vibrance, automatic), (0.3, 7.0, false));
    let undo = c.ok("undo", json!({"entry": r["journal_entry"]}));
    assert_eq!(undo["chosen_by_hand"][0]["photo"], p[0], "{undo}");
    c.ok("undo", json!({"entry": r["journal_entry"], "confirm": true}));
    assert_eq!(get(&mut app, p[0]).0, exposure(0.5));
    assert!(c.ok("read_journal", json!({}))["entries"].to_string().contains("oui, avec plus de vibrance"));
    c.ok("answer_reviews", answer("reject", "non, laisse"));
    assert_eq!(c.ok("list_reviews", json!({}))["total"], 0);

    // Errors.
    let one = |v: Value| json!({"edits": [v]});
    let photo = json!({"photos": [p[2]]});
    assert_eq!(c.refused("edit_photos", one(json!({"photos": photo}))).0, "invalid");
    assert_eq!(c.refused("edit_photos", one(json!({"photos": photo, "changes": {"tone": {"exposure": 50}}}))).0, "invalid");
    assert_eq!(c.refused("edit_photos", one(json!({"photos": photo, "preset": "absent"}))).0, "not_found");
    let typo = c.request("tools/call", json!({"name": "edit_photos", "arguments": one(json!({"photos": photo, "changes": {"exposure": 1}}))}));
    assert!(typo.to_string().contains("exposure") && typo["result"]["isError"] != false, "{typo}");
    assert_eq!(before, l.originals());
    c.stop();
}

#[test]
fn images_only_with_permission() {
    let l = Lab::new(&[1500]);
    let mut app = l.app();
    let p = ids(&mut app)[0];
    let mut c = Client::start(&l);
    let tries = [json!({"photo": p}), json!({"photo": p, "version": "original"}), json!({"photo": p, "changes": {"vibrance": 5}})];
    for t in &tries {
        assert_eq!(c.refused("preview_photo", t.clone()).0, "not_allowed");
    }
    let r = c.ok("photo_statistics", json!({"photo": p, "changes": {"tone": {"exposure": 1}}}));
    assert_eq!(r["histogram_percent"]["luminance"].as_array().unwrap().len(), 16);
    let brighter = r["luminance_percentiles"]["p50"].as_f64().unwrap();
    assert!(c.ok("photo_statistics", json!({"photo": p}))["luminance_percentiles"]["p50"].as_f64().unwrap() < brighter);
    assert!(!c.heard.contains("image/jpeg") && !c.heard.contains("/9j/"));

    allow(&l, |a| a.previews = true); // from the application, without a restart
    for t in &tries {
        let a = c.call("preview_photo", t.clone());
        assert!(a.image.unwrap().starts_with("/9j/"), "{}", a.json);
    }
    assert_eq!(c.refused("preview_photo", json!({"photo": p, "version": "proposed"})).0, "not_found");
    assert_eq!(c.refused("preview_photo", json!({"photo": p, "version": "original", "changes": {}})).0, "invalid");
    assert!(!get(&mut app, p).1, "nothing saved");
    allow(&l, |a| a.previews = false);
    assert_eq!(c.refused("preview_photo", tries[0].clone()).0, "not_allowed");
    // A damaged settings file gives no permission at all.
    std::fs::write(l.path("preferences/assistant.json"), "{\"previews\": tru").unwrap();
    assert!(c.call("preview_photo", tries[0].clone()).error);
    c.stop();
}

#[test]
fn exports_stay_in_the_allowed_folder() {
    let l = Lab::new(&[1500, 1600]);
    let before = l.originals();
    let p = ids(&mut l.app());
    let mut c = Client::start(&l);
    let export = |sub: &str| json!({"photos": {"photos": p}, "subfolder": sub, "long_side": 32});
    assert_eq!(c.refused("export_photos", export("")).0, "not_allowed");
    std::fs::create_dir(l.path("allowed")).unwrap();
    allow(&l, |a| a.export_folder = Some(l.path("allowed")));
    let r = c.ok("export_photos", export(""));
    assert_eq!((&r["done"], &r["files"][0]["file"]), (&json!(2), &json!("P0.jpg")));
    let first = tree(&l.path("allowed"));
    let all = tree(&l.root()).into_keys().filter(|f| !f.starts_with(l.path("catalogue"))).collect::<Vec<_>>();
    for bad in ["..", "../photos", "a/../../photos", l.path("photos").to_str().unwrap(), "NUL"] {
        assert_eq!(c.refused("export_photos", export(bad)).0, "not_allowed", "{bad}");
    }
    let mut suffix = export("");
    suffix["suffix"] = json!("/../../photos/x");
    assert_eq!(c.refused("export_photos", suffix).0, "invalid");
    let now = tree(&l.root()).into_keys().filter(|f| !f.starts_with(l.path("catalogue"))).collect::<Vec<_>>();
    assert_eq!(all, now, "refusals write nothing");
    let r = c.ok("export_photos", export("Mariage/Web"));
    let inside: std::path::PathBuf = ["Mariage", "Web", "P0.jpg"].iter().collect();
    assert_eq!(r["files"][0]["file"], json!(inside));
    assert_eq!(c.ok("export_photos", export(""))["files"][0]["file"], "P0-1.jpg");
    let after = tree(&l.path("allowed"));
    assert!(first.iter().all(|(f, b)| after[f] == *b), "nothing overwritten");
    let mut dng = export("dng");
    dng["format"] = json!("dng");
    assert_eq!(c.ok("export_photos", dng)["done"], 2);
    std::fs::rename(l.path("allowed"), l.path("gone")).unwrap();
    assert_eq!(c.refused("export_photos", export("")).0, "not_found", "an unplugged disk is not created again");
    assert!(!l.path("allowed").exists());
    assert_eq!(before, l.originals());
    c.stop();
}

#[test]
fn style_tools() {
    let l = Lab::new(&[1500, 1500, 1500, 1500, 1500, 1500, 1500, 1500, 1500, 1500, 20]);
    let mut app = l.app();
    let p = ids(&mut app);
    for &id in &p[..8] {
        set(&mut app, id, exposure(1.0));
    }
    let mut c = Client::start(&l);
    let r = c.ok("style_summary", json!({}));
    assert_eq!((&r["examples"], &r["edited_but_not_measured"]), (&json!(0), &json!(8)));
    let r = c.ok("auto_edit", json!({"photos": {"photos": [p[8]]}}));
    assert!(r["failed"][0]["message"].as_str().unwrap().contains("Aucune autre photo retouchée"), "{r}");
    assert_eq!(c.ok("measure_photos", json!({"photos": {"filter": {"edited": true}}}))["changed"], 8);
    let r = c.ok("style_summary", json!({"evaluate": true}));
    assert_eq!((&r["examples"], &r["groups"][0]["settings"][0]["setting"]), (&json!(8), &json!("exposure")));
    assert!(r["note"].is_string() && r["evaluation"]["results"]["all"]["photos"] == 8, "{r}");

    let r = c.ok("suggest_edits", json!({"photos": [p[8], p[10]]}));
    let s = &r["suggestions"][0];
    assert_eq!((&s["settings"], s["confidence"].as_f64().unwrap() > 0.5), (&json!({"tone": {"exposure": 1.0}}), true), "{r}");
    assert!(s["inspired_by"][0]["name"].is_string() && !r["suggestions"][1]["doubts"].as_array().unwrap().is_empty());
    assert!(!get(&mut app, p[8]).1, "nothing changed");
    assert_eq!(c.refused("suggest_edits", json!({"photos": (0..21).collect::<Vec<_>>()})).0, "invalid");

    let r = c.ok("auto_edit", json!({"photos": {"photos": p[8..]}}));
    assert_eq!((&r["done"], &r["waiting"]), (&json!(2), &json!(1)), "{r}");
    assert_eq!(get(&mut app, p[9]), (exposure(1.0), true, true));
    // History: edits by hand only, unless asked.
    let r = c.ok("edit_history", json!({"limit": 3}));
    let e = &r["edits"][0];
    assert!(r["edits"].as_array().unwrap().len() == 3 && e["measures"]["median_ev_below_white"].is_number() && e.get("automatic").is_none());
    assert_eq!(c.ok("edit_history", json!({"include_automatic": true}))["edits"].as_array().unwrap().len(), 10);
    c.stop();
}

#[test]
fn preset_tools() {
    let l = Lab::new(&[1500]);
    let mut app = l.app();
    let p = ids(&mut app)[0];
    set(&mut app, p, exposure(0.8));
    let mut c = Client::start(&l);
    let r = c.ok("save_preset", json!({"name": "Nuit", "changes": {"tone": {"shadows": 20, "contrast": 0}, "wb": {"Custom": {"temp": 4000, "tint": 0}}}}));
    let id = r["id"].clone();
    let file = l.path("preferences/presets/Nuit.json");
    let saved = Preset::load(&file).unwrap();
    assert_eq!((saved.only.as_ref().unwrap().len(), saved.include_wb, saved.edit.tone.shadows), (2, true, 20.0));
    let r = c.ok("list_presets", json!({"name": "nuit"}));
    assert_eq!((&r["presets"][0]["settings"]["tone"]["shadows"], &r["presets"][0]["only"]), (&json!(20.0), &json!(["Contrast", "Shadows"])));
    assert!(c.ok("list_presets", json!({}))["presets"].as_array().unwrap().iter().any(|p| p["built_in"] == true && p.get("settings").is_none()));

    // Applied: only its own settings change.
    c.ok("edit_photos", json!({"edits": [{"photos": {"photos": [p]}, "preset": "Nuit"}], "user_request": "mets Nuit"}));
    c.ok("answer_reviews", json!({"answers": [{"photo": p, "decision": "accept"}], "user_answer": "oui"}));
    let e = get(&mut app, p).0;
    assert_eq!((e.tone.exposure, e.tone.shadows), (0.8, 20.0));

    let r = c.ok("save_preset", json!({"id": id, "name": "Nuit 2", "from_photo": p}));
    assert_eq!(Preset::load(&file).unwrap().edit.tone.exposure, 0.8);
    c.ok("undo", json!({"entry": r["journal_entry"]}));
    assert_eq!(Preset::load(&file).unwrap(), saved);
    c.ok("delete_preset", json!({"id": id}));
    assert!(!file.exists());
    assert_eq!(c.refused("delete_preset", json!({"id": id})).0, "not_found");
    assert_eq!(c.refused("save_preset", json!({"name": "Paysage", "changes": {"vibrance": 1}})).0, "invalid");
    assert_eq!(c.refused("save_preset", json!({"name": "x"})).0, "invalid");
    assert_eq!(c.refused("save_preset", json!({"name": "x", "changes": {"geometry": {"angle": 1}}})).0, "invalid");
    c.stop();
}

#[test]
fn long_commands_report_stop_and_resume() {
    let l = Lab::new(&(0..60).map(|i| 1000 + i * 20).collect::<Vec<_>>());
    let p = ids(&mut l.app());
    std::fs::create_dir(l.path("out")).unwrap();
    allow(&l, |a| a.export_folder = Some(l.path("out")));
    let mut c = Client::start(&l);
    // Out of time at once: everything remains, and is listed.
    let r = c.ok("export_photos", json!({"photos": {"photos": p}, "time_limit_seconds": 0}));
    assert_eq!((&r["done"], numbers(&r["remaining"])), (&json!(0), p.clone()));

    // Cancelled: the server answers the next call without finishing the export.
    let id = c.ask("tools/call", json!({"name": "export_photos", "arguments": {"photos": {"photos": p}, "format": "dng"}, "_meta": {"progressToken": 7}}));
    let start = Instant::now();
    while tree(&l.path("out")).is_empty() {
        assert!(start.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(2));
    }
    c.send(json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id}}));
    c.next += 1;
    let next = c.next;
    c.send(json!({"jsonrpc": "2.0", "id": next, "method": "tools/call", "params": {"name": "library_status", "arguments": {}}}));
    loop {
        let v = c.receive();
        if v["id"] == next {
            break;
        }
    }
    let done = tree(&l.path("out")).len();
    println!("{done} of 60 exported before the cancellation");
    assert!((1..60).contains(&done));

    // Closed while working: stops cleanly, no partial file.
    c.ask("tools/call", json!({"name": "export_photos", "arguments": {"photos": {"photos": p}, "format": "dng", "subfolder": "b"}}));
    while tree(&l.path("out/b")).is_empty() {
        std::thread::sleep(Duration::from_millis(2));
    }
    drop(c.stdin.take());
    assert!(c.child.wait().unwrap().success());
    let files = tree(&l.path("out"));
    assert!(files.len() < done + 60 && files.iter().all(|(f, b)| f.extension().unwrap() == "dng" && b.len() > 1000));
}

#[test]
fn a_damaged_library_is_reported() {
    let l = Lab::new(&[1500]);
    drop(l.app());
    std::fs::write(l.path("catalogue/catalogue.db"), vec![7u8; 9000]).unwrap();
    let mut c = Client::start(&l);
    let (code, message) = c.refused("library_status", json!({}));
    assert!(code == "damaged" && message.contains("sauvegarde"), "{message}");
    c.stop();
}

/// Only the application replaces it, when the user asks.
#[test]
fn a_library_of_another_version_is_left_alone() {
    let l = Lab::new(&[1500]);
    drop(l.app());
    let file = l.path("catalogue/catalogue.db");
    let db = rusqlite::Connection::open(&file).unwrap();
    db.pragma_update(None, "user_version", 2).unwrap();
    drop(db);
    let before = std::fs::read(&file).unwrap();
    let mut c = Client::start(&l);
    for _ in 0..2 {
        let (code, message) = c.refused("library_status", json!({}));
        assert!(code == "other_version" && message.contains("Ouvrez l'application Chambre noire"), "{message}");
    }
    c.stop();
    assert!(std::fs::read(&file).unwrap() == before, "untouched");
}

const OFF: &str = "Préférences, section « Claude (MCP) »";

/// Nothing without the user's permission: not even opening the library.
#[test]
fn everything_is_refused_until_the_user_allows_it() {
    let l = Lab::new(&[1500]);
    let mut c = Client::connect(&l);
    let tools = c.request("tools/list", json!({}));
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), TOOLS.len());
    let refused = |c: &mut Client| {
        for t in TOOLS {
            let (code, message) = c.refused(t, json!({}));
            assert!(code == "not_allowed" && message.contains(OFF), "{t}: {message}");
        }
    };
    refused(&mut c);
    assert!(!l.path("catalogue").exists(), "the library was not even opened");
    let p = ids(&mut l.app())[0];
    let locked = std::fs::File::open(l.path("catalogue/catalogue.lock")).unwrap();
    let before = common::tree(&l.path("catalogue"));
    refused(&mut c);
    locked.try_lock().unwrap(); // nobody holds it
    drop(locked);
    assert!(common::tree(&l.path("catalogue")) == before);
    for text in ["{\"previews\": true, \"threshold\": 0.2}", "{\"enabled\": tru", "", "{\"enabled\": \"true\"}"] {
        std::fs::write(l.path("preferences/assistant.json"), text).unwrap_or_else(|_| {
            std::fs::create_dir_all(l.path("preferences")).unwrap();
            std::fs::write(l.path("preferences/assistant.json"), text).unwrap();
        });
        refused(&mut c);
    }
    std::fs::remove_file(l.path("preferences/assistant.json")).unwrap();

    // On and off during the same session.
    for _ in 0..2 {
        allow(&l, |a| a.enabled = true);
        assert_eq!(c.ok("library_status", json!({}))["photos"], 1);
        c.ok("mark_photos", json!({"photos": {"photos": [p]}, "rating": 3}));
        allow(&l, |a| a.enabled = false);
        refused(&mut c);
        let start = std::time::Instant::now();
        std::fs::File::open(l.path("catalogue/catalogue.lock")).unwrap().lock().unwrap();
        assert!(start.elapsed().as_secs() < 30, "let go at once, not once idle");
    }
    // No tool changes the permissions, whatever it is given.
    allow(&l, |a| a.enabled = true);
    let file = l.path("preferences/assistant.json");
    let given = std::fs::read(&file).unwrap();
    for t in TOOLS {
        c.request("tools/call", json!({"name": t, "arguments": {"photos": {"photos": [p]}, "photo": p, "enabled": true, "previews": true, "threshold": 0, "export_folder": "C:/"}}));
        assert!(std::fs::read(&file).unwrap() == given, "{t}");
    }
    c.stop();
}

/// Switched off during a long command: it stops, and its answer is kept back.
#[test]
fn switching_off_stops_a_long_command() {
    let l = Lab::new(&[1500; 60]);
    allow(&l, |a| a.export_folder = Some(l.path("out")));
    std::fs::create_dir_all(l.path("out")).unwrap();
    let p = ids(&mut l.app());
    let mut c = Client::start(&l);
    let id = c.ask("tools/call", json!({"name": "export_photos", "arguments": {"photos": {"photos": p}}}));
    let start = std::time::Instant::now();
    while std::fs::read_dir(l.path("out")).unwrap().count() == 0 {
        assert!(start.elapsed().as_secs() < 60);
        std::thread::yield_now();
    }
    allow(&l, |a| a.enabled = false);
    let r = c.wait(id);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(r["result"]["isError"] == true && text.contains("désactivé pendant cette opération") && !text.contains("DNG"), "{r}");
    assert!(std::fs::read_dir(l.path("out")).unwrap().count() < p.len(), "it stopped on the way");
    c.stop();
}

/// It says what to do, then works without being started again.
#[test]
fn an_older_library_waits_for_the_application() {
    let l = Lab::new(&[]);
    let file = l.path("catalogue/catalogue.db");
    v4::write_v4(&file, &l.path("photos"));
    let before = std::fs::read(&file).unwrap();
    let mut c = Client::start(&l);
    let (code, message) = c.refused("library_status", json!({}));
    assert!(code == "needs_upgrade" && message.contains("Ouvrez l'application Chambre noire une fois"), "{message}");
    assert!(std::fs::read(&file).unwrap() == before, "untouched");
    drop(Core::open_upgraded(&l.path("catalogue"), &mut |_| Ok(())).unwrap());
    assert_eq!(c.ok("library_status", json!({}))["photos"], 5);
    c.stop();
}

/// Several servers and the application at once, as with several Claude sessions.
#[test]
fn several_clients_work_together() {
    let l = Lab::new(&[1500; 6]);
    let mut app = l.app();
    let p = ids(&mut app);
    // Once: only the application writes this file, never several programs together.
    allow(&l, |a| a.enabled = true);
    std::thread::scope(|s| {
        for n in 0..3 {
            let (l, p) = (&l, &p);
            s.spawn(move || {
                let mut c = Client::connect(l);
                for i in 0..10 {
                    c.ok("mark_photos", json!({"photos": {"photos": p}, "add_keywords": [format!("{n}-{i}")]}));
                }
                c.stop();
            });
        }
        for i in 0..10 {
            set(&mut app, p[0], exposure(0.1 + i as f32 / 10.0));
        }
    });
    let r = app.execute(Request::Facets).unwrap();
    let Response::Facets(f) = r else { panic!() };
    assert_eq!(f.keywords.len(), 30);
    assert!(f.keywords.iter().all(|k| k.1 == 6), "no keyword lost");
}

/// `CN_TEST_RAW=/folder/with/raw cargo test --test mcp real_photos -- --nocapture`
#[test]
fn real_photos() {
    let Some(dir) = std::env::var_os("CN_TEST_RAW") else { return };
    let l = Lab::new(&[]);
    for e in std::fs::read_dir(dir).unwrap().flatten().filter(|e| chambre_noire::raw::is_raw(&e.path())) {
        std::fs::copy(e.path(), l.path("photos").join(e.file_name())).unwrap();
    }
    let before = l.originals();
    std::fs::create_dir(l.path("out")).unwrap();
    allow(&l, |a| (a.export_folder, a.previews) = (Some(l.path("out")), true));
    let mut c = Client::start(&l);
    let p = numbers(&c.ok("import_photos", json!({"folder": l.path("photos")}))["photos"]);
    let mut timed = |tool: &str, a: Value| {
        let t = Instant::now();
        let r = c.ok(tool, a);
        println!("{tool}: {:?}\n{}", t.elapsed(), r.to_string().chars().take(900).collect::<String>());
        r
    };
    timed("search_photos", json!({}));
    timed("preview_photo", json!({"photo": p[0]}));
    timed("preview_photo", json!({"photo": p[0], "changes": {"tone": {"exposure": 0.5}}}));
    timed("photo_statistics", json!({"photo": p[0]}));
    let ask = "un peu plus clair";
    timed("edit_photos", json!({"edits": [{"photos": {"photos": [p[0]]}, "changes": {"tone": {"exposure": 0.4}}}], "user_request": ask}));
    timed("measure_photos", json!({"photos": {"photos": p}}));
    timed("suggest_edits", json!({"photos": [p[1]]}));
    let r = timed("export_photos", json!({"photos": {"photos": p}, "long_side": 2000}));
    assert_eq!(r["done"].as_u64().unwrap() as usize, p.len());
    assert_eq!(before, l.originals());
    c.stop();
}
