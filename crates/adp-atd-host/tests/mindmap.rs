//! What a tree asks of the described tools for a host that draws (etalii.adp spec 095): the mind map, whose nodes a
//! layout places, whose root stays, and whose branches a viewer folds.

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
    for name in ["mindmap.atd", "mindmap.freeplane.atd", "mindmap.notation.atd"] {
        files.insert(name.to_owned(), json!(fs::read_to_string(folder.join(name)).unwrap()));
    }
    let answer = host.load(&json!({ "root": "mindmap.atd", "files": files }));
    assert_eq!(answer.get("error"), None, "{answer}");
    answer["tool"]["handle"].as_str().expect("a handle").to_owned()
}

fn source() -> Json {
    let text = "<map version=\"freeplane 1.9.13\">\n<node ID=\"root\" TEXT=\"Root\">\n<node ID=\"a\" TEXT=\"A\" POSITION=\"right\">\n<node ID=\"a1\" TEXT=\"A one\"/>\n</node>\n<node ID=\"b\" TEXT=\"B\" POSITION=\"left\"/>\n</node>\n</map>\n";
    json!({ "fileName": "small.mm", "text": text })
}

fn node<'a>(scene: &'a Json, id: &str) -> Option<&'a Json> {
    scene["nodes"].as_array().unwrap().iter().find(|n| n["id"] == id)
}

#[test]
fn a_node_a_layout_places_is_not_moved_the_root_stays_and_a_branch_can_be_folded() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let scene = host.view(&tool, &source(), &json!({}));
    assert_eq!(scene.get("error"), None, "{scene}");
    let (root, a, a1) = (
        node(&scene, "root").unwrap(),
        node(&scene, "a").unwrap(),
        node(&scene, "a1").unwrap(),
    );
    assert_eq!(a["movable"], json!({ "x": false, "y": false }), "the layout places it");
    assert_eq!(root["deletable"], false, "the root stays");
    assert_eq!(a["deletable"], true);
    assert_eq!(a["fold"], "unfolded");
    assert_eq!(root["fold"], "unfolded");
    assert_eq!(a1.get("fold"), None, "a leaf has nothing to fold");

    // Folded by this viewer: what lies under it is not drawn, and nothing of the document changes.
    let folded = host.view(&tool, &source(), &json!({ "collapsed": { "a": true } }));
    assert_eq!(node(&folded, "a").unwrap()["fold"], "folded");
    assert!(node(&folded, "a1").is_none(), "{folded}");
    assert!(node(&folded, "b").is_some());
}

#[test]
fn a_key_is_told_by_the_name_a_menu_shows_it_by() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let actions = host.actions(&tool, &source(), &json!(["a"]), &json!({}));
    let fold = actions
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "mindmap.toggle-fold")
        .unwrap_or_else(|| panic!("{actions}"));
    assert_eq!(fold["shortcut"], "Space");
}
