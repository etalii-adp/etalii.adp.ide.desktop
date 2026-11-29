//! A document's scene for a host that draws, and the gestures made on it (etalii.adp spec 095, T007 and T008): the
//! causal loop diagram's reference example as nodes and edges in the frame's shapes, and a drag, a drop, a drawn
//! link and a rename in place answered from where things are drawn.

use std::fs;
use std::path::Path;

use adp_atd_host::Host;
use serde_json::{Value as Json, json};

fn root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn tool(host: &mut Host) -> String {
    let folder = root().join("vendor/etalii.adp/definitions/diagrams");
    let mut files = serde_json::Map::new();
    for name in [
        "causal-loop-diagram.atd",
        "causal-loop-diagram.cld.atd",
        "causal-loop-diagram.notation.atd",
    ] {
        files.insert(name.to_owned(), json!(fs::read_to_string(folder.join(name)).unwrap()));
    }
    host.load(&json!({ "root": "causal-loop-diagram.atd", "files": files }))["tool"]["handle"]
        .as_str()
        .expect("a handle")
        .to_owned()
}

fn reference() -> Json {
    let folder = root().join("parity/fixtures/systems/causal-loop-diagram/reference");
    json!({
        "fileName": "reference.cld",
        "text": fs::read_to_string(folder.join("reference.cld")).unwrap(),
        "registration": fs::read_to_string(folder.join("reference.adp")).unwrap(),
    })
}

fn node<'a>(scene: &'a Json, id: &str) -> &'a Json {
    scene["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == id)
        .unwrap_or_else(|| panic!("{id} is drawn"))
}

/// The text of `source` with an applied outcome's splices made.
fn spliced(source: &Json, outcome: &Json) -> String {
    assert_eq!(outcome["kind"], "applied", "{outcome}");
    let mut bytes = source["text"].as_str().unwrap().as_bytes().to_vec();
    let mut splices: Vec<&Json> = outcome["splices"].as_array().unwrap().iter().collect();
    splices.sort_by_key(|s| std::cmp::Reverse(s["offset"].as_u64().unwrap()));
    for splice in splices {
        let (offset, length) = (
            splice["offset"].as_u64().unwrap() as usize,
            splice["length"].as_u64().unwrap() as usize,
        );
        bytes.splice(offset..offset + length, splice["text"].as_str().unwrap().bytes());
    }
    String::from_utf8(bytes).unwrap()
}

#[test]
fn the_scene_has_every_variable_and_loop_as_a_node_with_its_box_shape_and_label() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let scene = host.view(&tool, &reference(), &json!({}));
    assert_eq!(scene.get("error"), None, "{scene}");
    let population = node(&scene, "variable:population");
    assert_eq!(population["type"], "Variable");
    let area = &population["box"];
    let centre = area["x"].as_f64().unwrap() + area["width"].as_f64().unwrap() / 2.0;
    assert!(
        centre.abs() < 1e-6,
        "the first variable of the ring is at its top: {area}"
    );
    assert!(area["y"].as_f64().unwrap() < 0.0, "{area}");
    assert_eq!(population["shape"]["kind"], "path");
    assert!(population["shape"]["commands"].as_array().is_some_and(|c| c.len() >= 4));
    assert_eq!(population["labels"][0]["text"], "Population");
    assert_eq!(population["labels"][0]["editText"], "Population");
    assert_eq!(population["labels"][0]["editable"], "inline");
    assert_eq!(population["movable"], json!({ "x": true, "y": true }));
    assert_eq!(population["connectable"], true);
    // The label is held about the node's middle.
    let label = &population["labels"][0]["box"];
    let middle = label["x"].as_f64().unwrap() + label["width"].as_f64().unwrap() / 2.0;
    assert!((middle - centre).abs() < 1.0, "{label}");
    // Six variables, and every loop identifier.
    let nodes = scene["nodes"].as_array().unwrap();
    assert_eq!(nodes.iter().filter(|n| n["type"] == "Variable").count(), 6);
    let a_loop = nodes
        .iter()
        .find(|n| n["id"] == "loop:R1")
        .expect("the loops are drawn");
    assert_eq!(a_loop["connectable"], false, "no relation leaves a loop");
    assert!(scene["bounds"]["width"].as_f64().is_some_and(|w| w > 100.0));
}

#[test]
fn the_scene_has_every_link_as_an_edge_with_its_line_its_ends_and_its_marks() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let scene = host.view(&tool, &reference(), &json!({}));
    let edges = scene["edges"].as_array().unwrap();
    let edge = |id: &str| {
        edges
            .iter()
            .find(|e| e["id"] == id)
            .unwrap_or_else(|| panic!("{id} is drawn"))
    };
    let births = edge("link:population|births");
    assert_eq!(births["source"], "variable:population");
    assert_eq!(births["target"], "variable:births");
    assert!(
        births["path"]
            .as_array()
            .is_some_and(|p| p.len() >= 2 && p[0]["op"] == "M"),
        "{births}"
    );
    assert_eq!(births["targetMarker"], "arrowFilled");
    assert_eq!(births["sourceMarker"], "none");
    assert!(births["stroke"]["width"].as_f64().is_some_and(|w| w > 0.0));
    let texts: Vec<&str> = births["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| l["text"].as_str())
        .collect();
    assert!(
        texts.iter().any(|t| t.contains('+')),
        "its polarity is written beside it: {texts:?}"
    );
    // A delayed link carries its strokes across the line.
    let delayed = edge("link:crowding|sanitation");
    assert!(
        delayed["midMarkers"].as_array().is_some_and(|m| !m.is_empty()),
        "{delayed}"
    );
    assert_eq!(births.get("midMarkers"), None);
    // A colour that is the theme's is told by its token, with the token's value in each mode.
    let tokens = scene["tokens"].as_object().unwrap();
    assert!(!tokens.is_empty());
    for (token, modes) in tokens {
        assert!(modes.is_object(), "{token}: {modes}");
    }
}

#[test]
fn a_drag_keeps_the_place_in_the_registration_and_the_scene_draws_it_there() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let mut source = reference();
    let scene = host.view(&tool, &source, &json!({}));
    let area = node(&scene, "variable:crowding")["box"].clone();
    let request = json!({ "kind": "move", "id": "variable:crowding", "x": 100, "y": -80 });
    let outcome = host.edit(&tool, &source, &request, &json!({}), false);
    assert_eq!(outcome["kind"], "applied", "{outcome}");
    assert_eq!(outcome["splices"], json!([]), "the body is not touched");
    let registration = outcome["registration"].as_str().expect("the registration's new text");
    // The registration keeps the centre of the element.
    let (cx, cy) = (
        100.0 + area["width"].as_f64().unwrap() / 2.0,
        -80.0 + area["height"].as_f64().unwrap() / 2.0,
    );
    assert!(
        registration.contains(&format!("variable:crowding: {cx} {cy}")),
        "{registration}"
    );
    source["registration"] = json!(registration);
    let moved = host.view(&tool, &source, &json!({}));
    let now = &node(&moved, "variable:crowding")["box"];
    assert_eq!(
        (now["x"].as_f64(), now["y"].as_f64()),
        (Some(100.0), Some(-80.0)),
        "{now}"
    );
}

#[test]
fn a_toolbox_entry_dropped_on_the_canvas_makes_its_element_there() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let source = reference();
    let request = json!({ "kind": "drop", "entry": "causal-loop.toolbox.variable", "x": 300, "y": -200 });
    let outcome = host.edit(&tool, &source, &request, &json!({}), false);
    assert!(spliced(&source, &outcome).contains("variable variable1 \"Variable 1\""));
    assert!(
        outcome["registration"]
            .as_str()
            .is_some_and(|r| r.contains("variable:variable1: 300 -200")),
        "{outcome}"
    );
    assert_eq!(outcome["select"], "variable:variable1");
}

#[test]
fn a_toolbox_entry_that_runs_an_operation_runs_it_on_the_element_it_lands_on() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let source = reference();
    let scene = host.view(&tool, &source, &json!({}));
    let area = &node(&scene, "variable:deaths")["box"];
    let (x, y) = (area["x"].as_f64().unwrap() + 5.0, area["y"].as_f64().unwrap() + 5.0);
    let mut request = json!({ "kind": "drop", "entry": "causal-loop.toolbox.link", "x": x, "y": y });
    let asked = host.edit(&tool, &source, &request, &json!({}), false);
    assert_eq!(asked["kind"], "ask", "{asked}");
    request["params"] = json!({ "value": "sanitation" });
    let outcome = host.edit(&tool, &source, &request, &json!({}), false);
    assert!(spliced(&source, &outcome).contains("link deaths -> sanitation"));
    // Over the empty canvas there is no element for it.
    let nowhere = json!({ "kind": "drop", "entry": "causal-loop.toolbox.link", "x": 5000, "y": 5000 });
    assert_eq!(
        host.edit(&tool, &source, &nowhere, &json!({}), false)["kind"],
        "refused"
    );
}

#[test]
fn a_line_drawn_from_one_variable_to_another_is_a_link_and_a_rename_in_place_is_its_label() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let source = reference();
    let connect = json!({ "kind": "connect", "from": "variable:deaths", "to": "variable:sanitation" });
    let outcome = host.edit(&tool, &source, &connect, &json!({}), false);
    assert!(spliced(&source, &outcome).contains("link deaths -> sanitation"));

    let rename = json!({ "kind": "rename", "id": "variable:births", "text": "Births per year" });
    let outcome = host.edit(&tool, &source, &rename, &json!({}), false);
    assert!(spliced(&source, &outcome).contains("variable births \"Births per year\""));
}
