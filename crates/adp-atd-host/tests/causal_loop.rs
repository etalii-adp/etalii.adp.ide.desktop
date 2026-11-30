//! A described tool for a host that draws, over the causal loop diagram (etalii.adp spec 095, T006): the description
//! loaded from its files as text, and a document's findings, toolbox, rows and actions from its text, in the shapes
//! a host's frame holds them (`contracts/described-tool.md`).

use std::fs;
use std::path::Path;

use adp_atd_host::Host;
use serde_json::{Value as Json, json};

fn root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The description's files by name, as a host that is delivered with them hands them over.
fn description() -> Json {
    let folder = root().join("vendor/etalii.adp/definitions/diagrams");
    let mut files = serde_json::Map::new();
    for name in [
        "causal-loop-diagram.atd",
        "causal-loop-diagram.cld.atd",
        "causal-loop-diagram.notation.atd",
    ] {
        files.insert(name.to_owned(), json!(fs::read_to_string(folder.join(name)).unwrap()));
    }
    json!({ "root": "causal-loop-diagram.atd", "files": files })
}

fn source(example: &str) -> Json {
    let folder = root().join("parity/fixtures/systems/causal-loop-diagram").join(example);
    json!({
        "fileName": format!("{example}.cld"),
        "text": fs::read_to_string(folder.join(format!("{example}.cld"))).unwrap(),
        "registration": fs::read_to_string(folder.join(format!("{example}.adp"))).unwrap(),
    })
}

fn loaded(host: &mut Host) -> String {
    let answer = host.load(&description());
    assert_eq!(answer.get("error"), None, "{answer}");
    answer["tool"]["handle"].as_str().expect("a handle").to_owned()
}

#[test]
fn a_description_loads_from_its_files_and_says_what_it_is() {
    let mut host = Host::default();
    let answer = host.load(&description());
    let tool = &answer["tool"];
    assert_eq!(tool["origin"], "systems/causal-loop-diagram");
    assert_eq!(tool["kind"], "diagram");
    assert_eq!(tool["page"], "canvas");
    assert_eq!(tool["displayName"], "Causal loop diagram");
    assert_eq!(tool["missing"], json!([]), "every capability it requires is provided");
    // Loaded once: the same files give the same handle.
    assert_eq!(host.load(&description())["tool"]["handle"], tool["handle"]);
}

#[test]
fn a_description_that_does_not_check_gives_a_sentence_and_no_tool() {
    let mut host = Host::default();
    let answer = host.load(&json!({ "root": "broken.atd", "files": { "broken.atd": "atd 0.1\ndiagram {" } }));
    assert!(answer.get("tool").is_none(), "{answer}");
    assert!(
        answer["error"].as_str().is_some_and(|e| e.contains("broken.atd")),
        "{answer}"
    );
    let answer = host.load(&json!({ "root": "nowhere.atd", "files": {} }));
    assert!(answer["error"].as_str().is_some(), "{answer}");
}

#[test]
fn the_toolbox_is_the_descriptions() {
    let mut host = Host::default();
    let tool = loaded(&mut host);
    let toolbox = host.toolbox(&tool, &source("reference"));
    assert_eq!(
        toolbox,
        json!([
            { "id": "causal-loop.toolbox.variable", "label": "Variable", "icon": "mdi-circle-outline",
              "description": "Drop on the canvas to declare a quantity the system has." },
            { "id": "causal-loop.toolbox.link", "label": "Causal link", "icon": "mdi-arrow-right-thin",
              "description": "Drop on a variable to state that it affects another. It arrives stating the same direction; change it to the opposite from the link's own menu." },
            { "id": "causal-loop.toolbox.loop", "label": "Feedback loop", "icon": "mdi-sync",
              "description": "Drop on a variable to claim the loop that runs through it. Whether it reinforces or balances is counted from the links rather than taken from the label." }
        ])
    );
}

#[test]
fn the_findings_are_located_by_a_zero_based_line_and_name_their_element() {
    let mut host = Host::default();
    let tool = loaded(&mut host);
    let clean = host.findings(&tool, &source("on-call"));
    assert!(clean.as_array().is_some(), "{clean}");
    // A rule is named by its own code, as every host names it.
    let reference = host.findings(&tool, &source("reference"));
    let rules: Vec<&str> = reference
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["rule"].as_str())
        .collect();
    assert_eq!(rules, ["causal-loop.label-disagrees", "causal-loop.undecidable-loop"]);
    // A link to a variable that is not there: reported on its line, counted from 0.
    let mut broken = source("on-call");
    let text = format!("{}link toil -> nowhere +\n", broken["text"].as_str().unwrap());
    let line = text.lines().count() - 1;
    broken["text"] = json!(text);
    let findings = host.findings(&tool, &broken);
    let found = findings
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["message"].as_str().is_some_and(|m| m.contains("nowhere")))
        .unwrap_or_else(|| panic!("a finding names the missing variable: {findings}"));
    assert_eq!(found["line"], json!(line), "{found}");
    assert!(
        matches!(found["severity"].as_str(), Some("error" | "warning")),
        "{found}"
    );
    assert!(found["rule"].as_str().is_some_and(|r| !r.is_empty()), "{found}");
}

#[test]
fn the_rows_of_a_selection_are_its_fields() {
    let mut host = Host::default();
    let tool = loaded(&mut host);
    let fields = host.fields(&tool, &source("reference"), &json!(["link:population|births"]));
    let by_id = |id: &str| {
        fields
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == id)
            .unwrap_or_else(|| panic!("{id} in {fields}"))
            .clone()
    };
    let polarity = by_id("causal-loop.link-polarity");
    assert_eq!(polarity["control"], "choice");
    assert!(
        polarity["options"].as_array().is_some_and(|o| o.len() >= 2),
        "{polarity}"
    );
    assert_eq!(polarity.get("readOnly"), None, "{polarity}");
    let weight = by_id("causal-loop.link-weight");
    assert_eq!(weight["control"], "text");
    assert_eq!(weight["value"], "1.4");
    // A row that cannot be edited says why.
    let rows = host.fields(&tool, &source("reference"), &json!(["loop:R3"]));
    let computed = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == "causal-loop.loop-computed")
        .expect("the computed polarity");
    assert!(
        computed["readOnly"]
            .as_str()
            .is_some_and(|r| r.contains("Counted from")),
        "{computed}"
    );
    // No selection: the diagram's own rows.
    let own = host.fields(&tool, &source("reference"), &json!([]));
    assert!(own.as_array().is_some_and(|rows| !rows.is_empty()), "{own}");
}

#[test]
fn the_actions_of_a_selection_and_of_the_diagram_are_offered_flat() {
    let mut host = Host::default();
    let tool = loaded(&mut host);
    let of_link = host.actions(
        &tool,
        &source("reference"),
        &json!(["link:population|births"]),
        &json!({}),
    );
    let ids: Vec<&str> = of_link
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["id"].as_str())
        .collect();
    for id in [
        "causal-loop.make-negative",
        "causal-loop.toggle-delay",
        "causal-loop.remove-link",
    ] {
        assert!(ids.contains(&id), "{id} in {ids:?}");
    }
    for action in of_link.as_array().unwrap() {
        assert!(action["label"].as_str().is_some_and(|l| !l.is_empty()), "{action}");
        assert!(action["enabled"].is_boolean(), "{action}");
    }
    let of_diagram = host.actions(&tool, &source("reference"), &json!([]), &json!({}));
    let ids: Vec<&str> = of_diagram
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["id"].as_str())
        .collect();
    assert!(
        ids.contains(&"causal-loop.add-variable") && ids.contains(&"causal-loop.arrange"),
        "{ids:?}"
    );
}

#[test]
fn a_tool_that_was_not_loaded_and_a_source_without_text_answer_with_an_error() {
    let mut host = Host::default();
    assert!(host.toolbox("nothing", &source("reference"))["error"].is_string());
    let tool = loaded(&mut host);
    assert!(host.findings(&tool, &json!({ "fileName": "x.cld" }))["error"].is_string());
}
