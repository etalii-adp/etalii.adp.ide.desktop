//! What a second tool asks of the described tools for a host that draws (etalii.adp spec 095): the dependency
//! graph, whose nodes are placed by a row and a rounded box, and whose edits take several steps.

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
        "dependency-graph.atd",
        "dependency-graph.dgr.atd",
        "dependency-graph.notation.atd",
    ] {
        files.insert(name.to_owned(), json!(fs::read_to_string(folder.join(name)).unwrap()));
    }
    let answer = host.load(&json!({ "root": "dependency-graph.atd", "files": files }));
    assert_eq!(answer.get("error"), None, "{answer}");
    answer["tool"]["handle"].as_str().expect("a handle").to_owned()
}

fn services() -> Json {
    let folder = root().join("crates/adp-diagram/tests/fixtures/dependency-graph/example-1");
    json!({
        "fileName": "services.dgr",
        "text": fs::read_to_string(folder.join("services.dgr")).unwrap(),
        "registration": fs::read_to_string(folder.join("services.adp")).unwrap(),
    })
}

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
fn a_rounded_box_is_told_with_its_corners_as_curves() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let scene = host.view(&tool, &services(), &json!({}));
    let node = &scene["nodes"][0];
    let commands = node["shape"]["commands"].as_array().expect("a path");
    assert_eq!(
        commands.iter().filter(|c| c["op"] == "C").count(),
        4,
        "four corners: {commands:?}"
    );
    assert!(
        commands.len() <= 10,
        "and its sides as lines, not as points along them: {}",
        commands.len()
    );
    assert_eq!(node["anchors"].as_array().map(Vec::len), Some(2), "{node}");
}

#[test]
fn an_edit_of_several_steps_is_told_as_the_splices_of_each_place_it_changes() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let source = services();
    let request = json!({ "kind": "action", "action": "dependencies.add-after", "id": "checkout-web" });
    let outcome = host.edit(&tool, &source, &request, &json!({}), false);
    let splices = outcome["splices"].as_array().expect("splices");
    assert_eq!(
        splices.len(),
        2,
        "the new node among the elements, and its relation among the relations: {outcome}"
    );
    for splice in splices {
        assert_eq!(splice["length"], 0, "nothing that was there is written again: {splice}");
    }
    let text = spliced(&source, &outcome);
    assert!(
        text.contains("label: New node") && text.contains("from: checkout-web"),
        "{text}"
    );
    assert_eq!(text.matches("- id: checkout-web").count(), 1);
}

#[test]
fn a_drop_is_made_at_the_point_of_the_canvas_and_the_row_is_the_descriptions_to_count() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let source = services();
    let toolbox = host.toolbox(&tool, &source);
    let request = json!({ "kind": "drop", "entry": toolbox[0]["id"], "x": 700, "y": 300 });
    let outcome = host.edit(&tool, &source, &request, &json!({}), false);
    let text = spliced(&source, &outcome);
    assert!(text.contains("x: 700\r\n    row: 5"), "sixty units a row: {outcome}");
    assert_eq!(
        outcome.get("registration"),
        None,
        "its place is the body's to keep: {outcome}"
    );
}

#[test]
fn an_entry_that_edits_a_label_asks_it_in_place_and_a_rename_writes_it() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let source = services();
    let rename = json!({ "kind": "action", "action": "dependencies.rename", "id": "checkout-web" });
    assert_eq!(
        host.edit(&tool, &source, &rename, &json!({}), false),
        json!({ "kind": "editInPlace", "id": "checkout-web", "multiline": false })
    );
    let renamed = json!({ "kind": "rename", "id": "checkout-web", "text": "Shop" });
    let outcome = host.edit(&tool, &source, &renamed, &json!({}), false);
    assert!(spliced(&source, &outcome).contains("label: Shop"));
    // A relation's label is edited in place too.
    let relabelled = json!({ "kind": "rename", "id": "r-gateway-identity", "text": "checks tokens with" });
    let outcome = host.edit(&tool, &source, &relabelled, &json!({}), false);
    assert!(
        spliced(&source, &outcome).contains("label: checks tokens with"),
        "{outcome}"
    );
}

#[test]
fn a_line_drawn_out_of_the_side_its_edge_maps_to_the_target_runs_towards_the_node_it_was_drawn_out_of() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let source = services();
    let drawn =
        |anchor: &str| json!({ "kind": "connect", "from": "payment-service", "to": "orders-db", "fromAnchor": anchor });
    let right = spliced(&source, &host.edit(&tool, &source, &drawn("right"), &json!({}), false));
    assert!(right.contains("from: payment-service\r\n    to: orders-db"), "{right}");
    let left = spliced(&source, &host.edit(&tool, &source, &drawn("left"), &json!({}), false));
    assert!(left.contains("from: orders-db\r\n    to: payment-service"), "{left}");
    // Let go over the empty canvas, the node that is made is the relation's other end.
    let empty = json!({
        "kind": "connect", "from": "orders-db", "to": "", "fromAnchor": "left", "toPoint": { "x": 900, "y": 420 },
    });
    let outcome = host.edit(&tool, &source, &empty, &json!({}), false);
    let made = outcome["select"].as_str().expect("the new node");
    let text = spliced(&source, &outcome);
    assert!(text.contains(&format!("from: {made}\r\n    to: orders-db")), "{text}");
    assert!(text.contains("x: 900\r\n    row: 7"), "{text}");
}
