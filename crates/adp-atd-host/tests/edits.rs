//! Edits of a described tool for a host that draws (etalii.adp spec 095, T007): a request answered with splices of
//! the text it was given, a refusal, a confirmation or a question; the same request made again with its answer; and
//! nothing kept between requests, so that the host's text document and its undo are the only state.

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
    let answer = host.load(&json!({ "root": "causal-loop-diagram.atd", "files": files }));
    answer["tool"]["handle"].as_str().expect("a handle").to_owned()
}

/// A document as a host holds it: its texts, changed only by the splices it is given.
struct Document {
    text: String,
    registration: Option<String>,
}

impl Document {
    fn reference() -> Document {
        let folder = root().join("parity/fixtures/systems/causal-loop-diagram/reference");
        Document {
            text: fs::read_to_string(folder.join("reference.cld")).unwrap(),
            registration: Some(fs::read_to_string(folder.join("reference.adp")).unwrap()),
        }
    }

    fn source(&self) -> Json {
        let mut source = json!({ "fileName": "reference.cld", "text": self.text });
        if let Some(registration) = &self.registration {
            source["registration"] = json!(registration);
        }
        source
    }

    /// Applies an applied outcome as a host does: the splices, ranges of UTF-8 bytes of the text the request was
    /// made on, from the last to the first, and the registration's new text where the outcome names one.
    fn apply(&mut self, outcome: &Json) {
        assert_eq!(outcome["kind"], "applied", "{outcome}");
        let mut splices: Vec<(usize, usize, String)> = outcome["splices"]
            .as_array()
            .expect("splices")
            .iter()
            .map(|s| {
                (
                    s["offset"].as_u64().unwrap() as usize,
                    s["length"].as_u64().unwrap() as usize,
                    s["text"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        splices.sort_by_key(|s| std::cmp::Reverse(s.0));
        let mut bytes = self.text.clone().into_bytes();
        for (offset, length, text) in splices {
            bytes.splice(offset..offset + length, text.into_bytes());
        }
        self.text = String::from_utf8(bytes).expect("the splices keep the text UTF-8");
        match outcome.get("registration") {
            Some(Json::String(text)) => self.registration = Some(text.clone()),
            Some(Json::Null) => self.registration = None,
            _ => {}
        }
    }
}

fn edit(host: &mut Host, tool: &str, document: &Document, request: Json, confirmed: bool) -> Json {
    host.edit(tool, &document.source(), &request, &json!({}), confirmed)
}

#[test]
fn an_action_is_answered_with_the_splices_of_its_lines_only() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let mut document = Document::reference();
    let before = document.text.clone();
    let outcome = edit(
        &mut host,
        &tool,
        &document,
        json!({ "kind": "action", "action": "causal-loop.make-negative", "id": "link:population|births" }),
        false,
    );
    document.apply(&outcome);
    assert!(
        document
            .text
            .contains("link population -> births - weight=1.4 \"more people, more births\"")
    );
    // One line changed, and the splices say no more than that.
    let changed: Vec<(&str, &str)> = before
        .lines()
        .zip(document.text.lines())
        .filter(|(a, b)| a != b)
        .collect();
    assert_eq!(changed.len(), 1, "{changed:?}");
    let spliced: u64 = outcome["splices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["length"].as_u64().unwrap())
        .sum();
    assert!(spliced <= 80, "the splices cover the link's line at most: {outcome}");
    assert_eq!(outcome.get("registration"), None, "the registration did not change");
}

#[test]
fn a_property_row_is_set_and_one_that_cannot_be_is_refused() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let mut document = Document::reference();
    let outcome = edit(
        &mut host,
        &tool,
        &document,
        json!({ "kind": "setField", "id": "variable:births", "field": "causal-loop.variable-label", "value": "Births per year" }),
        false,
    );
    document.apply(&outcome);
    assert!(document.text.contains("variable births \"Births per year\""));

    let refused = edit(
        &mut host,
        &tool,
        &document,
        json!({ "kind": "setField", "id": "loop:R3", "field": "causal-loop.loop-computed", "value": "balancing" }),
        false,
    );
    assert_eq!(refused["kind"], "refused", "{refused}");
    assert!(refused["sentence"].as_str().is_some_and(|s| !s.is_empty()));
}

#[test]
fn an_action_that_asks_is_answered_by_the_same_request_with_its_value() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let mut document = Document::reference();
    let request = json!({ "kind": "action", "action": "causal-loop.add-link", "id": "variable:deaths" });
    let asked = edit(&mut host, &tool, &document, request.clone(), false);
    assert_eq!(asked["kind"], "ask", "{asked}");
    let field = &asked["fields"][0];
    assert!(
        field["param"].as_str().is_some() && field["label"].as_str().is_some(),
        "{asked}"
    );
    // Asking wrote nothing, and kept nothing: another request in between is answered on its own.
    let between = edit(
        &mut host,
        &tool,
        &document,
        json!({ "kind": "action", "action": "causal-loop.toggle-delay", "id": "link:births|population" }),
        false,
    );
    assert_eq!(between["kind"], "applied");
    let mut answered = request;
    answered["params"] = json!({ field["param"].as_str().unwrap(): "sanitation" });
    let outcome = edit(&mut host, &tool, &document, answered, false);
    document.apply(&outcome);
    assert!(document.text.contains("link deaths -> sanitation"), "{}", document.text);
    assert!(
        !document.text.contains("link births -> population + delayed"),
        "the request in between was not applied here"
    );
}

#[test]
fn a_removal_that_asks_first_is_made_when_confirmed() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let mut document = Document::reference();
    let request = json!({ "kind": "action", "action": "causal-loop.remove-variable", "id": "variable:deaths" });
    let asked = edit(&mut host, &tool, &document, request.clone(), false);
    assert_eq!(asked["kind"], "confirm", "{asked}");
    for member in ["title", "message", "confirmLabel"] {
        assert!(
            asked[member].as_str().is_some_and(|s| !s.is_empty()),
            "{member}: {asked}"
        );
    }
    assert!(asked["danger"].is_boolean());
    let outcome = edit(&mut host, &tool, &document, request, true);
    document.apply(&outcome);
    assert!(!document.text.contains("variable deaths"), "the variable is gone");
    assert!(!document.text.contains("-> deaths"), "and the links that named it");
}

#[test]
fn an_action_on_the_canvas_adds_at_its_point_and_names_what_to_select() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let mut document = Document::reference();
    let outcome = edit(
        &mut host,
        &tool,
        &document,
        json!({ "kind": "action", "action": "causal-loop.add-variable", "x": 300, "y": -200 }),
        false,
    );
    document.apply(&outcome);
    assert!(document.text.contains("variable variable1 \"Variable 1\""));
    assert_eq!(
        document.registration.as_deref(),
        Some("systems/causal-loop-diagram\nlayout:\r\n  variable:variable1: 300 -200\r\n"),
        "its place is kept in the registration, whose new text the outcome gives"
    );
    assert_eq!(outcome["select"], "variable:variable1", "{outcome}");
}

#[test]
fn an_action_that_is_not_offered_is_refused_and_a_request_of_no_known_kind_is_an_error() {
    let mut host = Host::default();
    let tool = tool(&mut host);
    let document = Document::reference();
    let refused = edit(
        &mut host,
        &tool,
        &document,
        json!({ "kind": "action", "action": "causal-loop.no-such-action", "id": "variable:deaths" }),
        false,
    );
    assert_eq!(refused["kind"], "refused", "{refused}");
    let unknown = edit(&mut host, &tool, &document, json!({ "kind": "teleport" }), false);
    assert!(unknown["error"].is_string(), "{unknown}");
}
