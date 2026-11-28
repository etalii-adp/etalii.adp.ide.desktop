//! Validation of a tool description against its conformance fixtures (etalii.adp spec 035, T127, FR-041; ATD §2.3).
//!
//! A case is replayed through the description's runtime on working copies held in memory: its inputs opened from
//! their bytes, each step's gesture made with the ids the reference host generated, in that order. After the reading
//! and after each step, what the runtime gives is compared with what the case states: the bytes, byte for byte, the
//! splices, the reading, the findings, the refusal and the drawing (as ATD §2.4 defines its equality). Each
//! difference is reported with its step, its part, the expected and the actual value, for bytes the first line that
//! differs, and the construct of the description that produced the value (`attribution`). A case recorded from a module
//! that opens its own documents states its reading and its drawing in that module's terms, and they are compared by what
//! they mean (`meaning`). Nothing is read from or written to the file system.

pub mod attribution;
pub mod cases;
pub mod editor;
pub mod meaning;
pub mod parts;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adp_atd_check::Description;
use adp_atd_runtime::RuntimeTool;
use adp_context::Prompt;
use adp_diagram::ElementKind;
use adp_diagram::document::EditedFile;
use adp_diagram::session::{ActionOutcome, ActionTarget, DiagramSession};
use adp_diagram::tool::DiagramTool;
use adp_diagram::workspace::DiagramWorkspace;
use adp_disl::{HostAction, IdSource};
use adp_history::Outcome;
pub use attribution::{At, Constructs};
pub use cases::{CaseResult, case_of, cases_of, read_case, validate_description};
use serde_json::{Value as Json, json};

/// A case: its fixture (`conformance.json`) and its files by their names in the fixture, all in memory.
#[derive(Debug, Clone)]
pub struct Case {
    pub name: String,
    pub fixture: Json,
    pub files: BTreeMap<String, Vec<u8>>,
}

/// One difference between what the runtime gives and what the case states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    /// The step, from 1; none for the reading.
    pub step: Option<usize>,
    /// `bytes`, `splices`, `reading`, `findings`, `refused` or `drawing`.
    pub part: &'static str,
    pub expected: String,
    pub actual: String,
    /// The construct of the description that produced the value, when one is known.
    pub at: Option<At>,
}

impl Difference {
    /// The difference without its construct: its step, its part, what was expected and what was given.
    pub fn what(&self) -> String {
        let place = match self.step {
            Some(step) => format!("step {step}, {}", self.part),
            None => format!("read, {}", self.part),
        };
        format!("{place}: expected {}, got {}", self.expected, self.actual)
    }
}

impl std::fmt::Display for Difference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.what())?;
        match &self.at {
            Some(at) => write!(f, " ({at})"),
            None => Ok(()),
        }
    }
}

/// Where the case's files are named: under a root that is never read.
const ROOT: &str = "/case";

/// The ids the reference host generated in a step, handed out in order.
#[derive(Default)]
struct StepIds {
    ids: RefCell<VecDeque<String>>,
    /// The strategy of the description's ids, by type (DISL section 11.5.1): a case gives no id for what a tool creates
    /// under one that reads it back from the keys its binding writes (`natural`) or computes it (`derived`), since no
    /// host generated one and none is ever written.
    tool: Option<Rc<DiagramTool>>,
    stood_in: Cell<usize>,
}

impl IdSource for StepIds {
    fn next(&self, type_name: &str) -> Result<String, String> {
        if let Some(id) = self.ids.borrow_mut().pop_front() {
            return Ok(id);
        }
        let computed = self.tool.as_ref().is_some_and(|tool| {
            let rule = tool.definition.specification().id_rule_of(type_name);
            matches!(rule.strategy.as_str(), "natural" | "derived")
        });
        if !computed {
            return Err("The case gives no further id for this step.".to_owned());
        }
        self.stood_in.set(self.stood_in.get() + 1);
        Ok(format!("{type_name}:stands-in-{}", self.stood_in.get()))
    }
}

/// Replays `case` through `runtime`, the tool of `description`, and every difference from what it states.
/// The files of a folder subject's case, by their paths in the case: every input the case names (FBL section 10), and
/// so the files a file body's reader capability is handed beside the body (ATD's reader input `files`: a solution's
/// project files). None for a file body read by its declared rules.
pub fn folder_of(runtime: &RuntimeTool, case: &Case) -> Option<BTreeMap<String, Vec<u8>>> {
    if !runtime.tool.binding.body.is_folder && runtime.tool.binding.plugin.is_none() {
        return None;
    }
    Some(
        case.fixture["inputs"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(_, name)| name.as_str())
            .filter_map(|name| Some((name.to_owned(), case.files.get(name)?.clone())))
            .collect(),
    )
}

pub fn validate(runtime: &RuntimeTool, description: &Description, case: &Case) -> Vec<Difference> {
    let constructs = Constructs::of(description, &runtime.loaded.json);
    let mut differences = Vec::new();
    let inputs = &case.fixture["inputs"];
    let Some(body_name) = inputs["body"].as_str() else {
        differences.push(Difference {
            step: None,
            part: "reading",
            expected: "a body among the inputs".into(),
            actual: "none".into(),
            at: None,
        });
        return differences;
    };
    let body_path = Path::new(ROOT).join(body_name);
    let registration_name = inputs["registration"].as_str();
    let registration_path = registration_name.map(|r| Path::new(ROOT).join(r));
    let mut workspace = DiagramWorkspace::in_memory(ROOT);
    let session = workspace.open_bytes_in_folder(
        runtime.tool.clone(),
        &body_path,
        registration_path.as_deref(),
        case.files.get(body_name).cloned().unwrap_or_default(),
        registration_name.and_then(|r| case.files.get(r).cloned()),
        &|path| {
            // A file beside the body is named by its absolute path, which on Windows has a drive before the root.
            let root = std::path::absolute(ROOT).unwrap_or_else(|_| PathBuf::from(ROOT));
            let name = path.strip_prefix(root).ok()?.to_str()?.replace('\\', "/");
            case.files.get(&name).cloned()
        },
        folder_of(runtime, case),
    );
    let mut replay = Replay {
        tool: runtime.tool.clone(),
        workspace,
        session,
        body_path,
        ids: StepIds {
            tool: Some(runtime.tool.clone()),
            ..StepIds::default()
        },
        selection: None,
        designer: description.kind() == Some("designer"),
        files: case.files.clone(),
        inputs: inputs
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(_, name)| name.as_str().map(str::to_owned))
            .collect(),
    };

    // The reading: a designer's as its model holds it, in its surface's order (ATD §2.3).
    let designer = replay.designer;
    let surface_types = surface_types(description);
    let elements = replay.session.render(replay.workspace.documents()).unwrap_or_default();
    let (nodes, relations) = if designer {
        let document = replay.workspace.documents().get(&replay.body_path);
        (
            document
                .map(|d| parts::designer_reading(d, &surface_types))
                .unwrap_or_default(),
            Vec::new(),
        )
    } else {
        parts::reading(&elements)
    };
    let findings_of = |replay: &Replay| {
        if designer {
            parts::designer_findings(&replay.session, replay.workspace.documents())
        } else {
            parts::findings(&replay.session, replay.workspace.documents())
        }
    };
    let read = &case.fixture["read"];
    let read_by = |item: &Json| constructs.rule(item["type"].as_str());
    let found_by = |item: &Json| constructs.code(item["rule"].as_str().or_else(|| item["code"].as_str()));
    let from_module = case.fixture["recordedFrom"] == "module";
    let chrome = chrome_ids(runtime.tool.definition.specification().root());
    let (nodes, relations) = (Json::Array(nodes), Json::Array(relations));
    if from_module {
        let case_draws = drawing_of(case, &case.fixture["drawing"]).map(|drawing| meaning::drawn_ids(&drawing));
        let description_draws = replay.drawing().ok().map(|drawing| meaning::drawn_ids(&drawing));
        let stated = meaning::stated_by(read);
        let elements = without_chrome(&read["elements"], &chrome);
        for (expected, actual) in [(&elements, &nodes), (&read["relations"], &relations)] {
            let reading = meaning::Reading {
                expected,
                actual,
                case_draws: case_draws.as_ref(),
                description_draws: description_draws.as_ref(),
                stated: &stated,
                recorded: &description.recorded_names,
            };
            let specification = runtime.tool.definition.specification();
            for (want, got, id) in meaning::reading_differences(specification, &reading) {
                let read_as = actual
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|item| item["id"] == id.as_str());
                differences.push(Difference {
                    step: None,
                    part: "reading",
                    expected: want,
                    actual: got,
                    at: read_as.and_then(read_by),
                });
            }
        }
    } else {
        compare(&mut differences, (None, "reading"), &read["elements"], &nodes, &read_by);
        compare(
            &mut differences,
            (None, "reading"),
            &read["relations"],
            &relations,
            &read_by,
        );
    }
    let findings = at_lines(&replay, &read["findings"], findings_of(&replay), from_module);
    compare(
        &mut differences,
        (None, "findings"),
        &read["findings"],
        &Json::Array(findings),
        &found_by,
    );
    if let Some(expected) = drawing_of(case, &case.fixture["drawing"]) {
        replay.compare_drawing(&mut differences, None, &expected, &constructs, from_module);
    }

    // The steps.
    for (index, step) in case.fixture["steps"].as_array().into_iter().flatten().enumerate() {
        let number = Some(index + 1);
        *replay.ids.ids.borrow_mut() = step["ids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Json::as_str)
            .map(str::to_owned)
            .collect();
        let element = step["select"][0]
            .as_str()
            .map(str::to_owned)
            .or_else(|| replay.selection.clone());
        let element = ["property", "move"]
            .iter()
            .find_map(|gesture| step[gesture]["element"].as_str().map(str::to_owned))
            .or_else(|| step["delete"][0].as_str().map(str::to_owned))
            .or(element);
        // A gesture on chrome a module sends as an element (ATD §2.3) is refused, whatever the sentence.
        let on_chrome = from_module && element.as_ref().is_some_and(|id| chrome.contains(id));
        let element_type = element.and_then(|id| replay.types().remove(&id));
        let element_type = element_type.as_deref();
        let _ = replay.workspace.take_executed();
        let outcome = replay.step(step);
        let executed = replay.workspace.take_executed();
        let expected_refusal = step["refused"]["reason"].as_str();
        let refused_at = |actual: Option<&str>| {
            let reasons: Vec<&str> = expected_refusal.into_iter().chain(actual).collect();
            constructs.refusal(step, &reasons, element_type)
        };
        match (&outcome, expected_refusal) {
            (Ok(()), None) => {}
            (Err(actual), Some(expected)) if same_refusal(expected, actual) || on_chrome => {}
            (Err(actual), expected) => differences.push(Difference {
                step: number,
                part: "refused",
                expected: expected.map_or("the gesture made".to_owned(), |e| format!("refused: {e}")),
                actual: format!("refused: {actual}"),
                at: refused_at(Some(actual)),
            }),
            (Ok(()), Some(expected)) => differences.push(Difference {
                step: number,
                part: "refused",
                expected: format!("refused: {expected}"),
                actual: "the gesture made".into(),
                at: refused_at(None),
            }),
        }
        if let Some(expected) = step.get("splices") {
            let splices: Vec<Json> = executed
                .iter()
                .filter(|edit| edit.body_path == replay.body_path)
                .flat_map(|edit| &edit.steps)
                .filter(|edit_step| edit_step.file == EditedFile::Body)
                .flat_map(|edit_step| &edit_step.splices)
                .map(|splice| serde_json::to_value(splice).expect("a splice writes"))
                .collect();
            let made_by = |_: &Json| constructs.gesture(step, element_type);
            compare(
                &mut differences,
                (number, "splices"),
                expected,
                &Json::Array(splices),
                &made_by,
            );
        }
        let expected_bytes = match (step.get("expectFile").and_then(Json::as_str), step.get("expect")) {
            (Some(file), _) => case.files.get(file).cloned(),
            (None, Some(Json::String(text))) => Some(text.as_bytes().to_vec()),
            _ => None,
        };
        if let Some(expected) = expected_bytes
            && let Some((expected, actual)) = first_difference(&expected, &replay.bytes())
        {
            differences.push(Difference {
                step: number,
                part: "bytes",
                expected,
                actual,
                at: constructs.gesture(step, element_type),
            });
        }
        if let Some(expected) = step.get("findings") {
            let findings = at_lines(&replay, expected, findings_of(&replay), from_module);
            compare(
                &mut differences,
                (number, "findings"),
                expected,
                &Json::Array(findings),
                &found_by,
            );
        }
        if let Some(expected) = step.get("drawing").and_then(|d| drawing_of(case, d)) {
            replay.compare_drawing(&mut differences, number, &expected, &constructs, from_module);
        }
    }
    differences
}

/// `findings` with each one at an element stated at the line that element is written on, where the case, recorded
/// from a module, states that finding there (ATD §2.3, Peter's choice of 2026-11-23): a finding at an element and one
/// at its line are at the same place.
fn at_lines(replay: &Replay, expected: &Json, findings: Vec<Json>, from_module: bool) -> Vec<Json> {
    if !from_module {
        return findings;
    }
    let Some(document) = replay.workspace.documents().get(&replay.body_path) else {
        return findings;
    };
    let expected = expected.as_array().cloned().unwrap_or_default();
    findings
        .into_iter()
        .map(|finding| {
            let Some(id) = finding["element"].as_str() else {
                return finding;
            };
            // An element the binding reads under an id of its own (a Sankey flow, whose id the description derives) is
            // found by the model's id.
            let line = document
                .fbl()
                .elements
                .iter()
                .find(|e| e.id == id)
                .map(|e| e.line)
                .or_else(|| {
                    document
                        .model()
                        .diagram
                        .element_by_id(id)
                        .and_then(|e| e.line())
                        .and_then(|l| usize::try_from(l).ok())
                });
            let Some(line) = line else {
                return finding;
            };
            let mut at_line = finding.clone();
            if let Some(object) = at_line.as_object_mut() {
                object.remove("element");
                let message = object.remove("message");
                object.insert("line".into(), json!(line));
                if let Some(message) = message {
                    object.insert("message".into(), message);
                }
            }
            if expected.contains(&at_line) { at_line } else { finding }
        })
        .collect()
}

/// The ids the description's wire-id blocks (`x-<prefix>.elements`) give pieces of chrome a module sends as elements
/// (ATD §2.3): the SPARQL header band's `header:query`.
fn chrome_ids(specification: &Json) -> BTreeSet<String> {
    specification
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, _)| key.starts_with("x-"))
        .filter_map(|(_, block)| block.get("elements")?.as_object())
        .flat_map(|elements| elements.values().filter_map(Json::as_str).map(str::to_owned))
        .collect()
}

/// Whether the description's wire-id block says the module's moves by a distance start at a node's centre (`x-<prefix>`
/// with `moves: { from: centre }`, ATD §2.3): a Sankey module gives a node's place as its centre and reads the place a
/// move gives as its top left.
fn moves_from_centre(specification: &Json) -> bool {
    specification
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, _)| key.starts_with("x-"))
        .any(|(_, block)| block["moves"]["from"] == "centre")
}

/// A case's list of elements without those that stand for chrome.
fn without_chrome(elements: &Json, chrome: &BTreeSet<String>) -> Json {
    match elements.as_array() {
        Some(items) => Json::Array(
            items
                .iter()
                .filter(|item| !item["id"].as_str().is_some_and(|id| chrome.contains(id)))
                .cloned()
                .collect(),
        ),
        None => elements.clone(),
    }
}

/// A case's drawing without the elements that stand for chrome.
fn drawn_without_chrome(drawing: &Json, chrome: &BTreeSet<String>) -> Json {
    let mut drawing = drawing.clone();
    if drawing.get("elements").is_some() {
        drawing["elements"] = without_chrome(&drawing["elements"], chrome);
    }
    drawing
}

/// Whether two reasons a gesture was refused with are the same refusal (ATD §2.3, spec 067, FR-011): both tools refuse
/// the step, and a reason compares exactly, unless the case's is the host's own sentence that the gesture is not offered,
/// which says nothing a description could have written: the description's own reason then counts as that sentence, as
/// the host's does.
fn same_refusal(expected: &str, actual: &str) -> bool {
    expected == actual || not_offered(expected)
}

/// Whether `reason` is one of the host's "not offered" sentences, a closed set (ATD §2.3).
fn not_offered(reason: &str) -> bool {
    // What the host names in its sentence is an action's id: one word, in quotes it does not itself hold.
    let an_id = |id: &str| !id.is_empty() && !id.contains(|c: char| c == '\'' || c.is_whitespace());
    reason == "That action is not available for this item."
        || reason
            .strip_prefix('\'')
            .and_then(|r| r.strip_suffix("' cannot be edited on this selection."))
            .is_some_and(an_id)
        || reason
            .strip_prefix("Unknown action '")
            .and_then(|r| r.strip_suffix("'."))
            .is_some_and(an_id)
        || reason
            .strip_prefix('\'')
            .and_then(|r| r.strip_suffix("' does not apply to this selection."))
            .is_some_and(an_id)
}

/// A case's drawing: inline, or `{"$ref": "<file>"}` beside the case.
fn drawing_of(case: &Case, drawing: &Json) -> Option<Json> {
    match drawing.get("$ref").and_then(Json::as_str) {
        Some(file) => serde_json::from_slice(case.files.get(file)?).ok(),
        None => drawing.is_object().then(|| drawing.clone()),
    }
}

/// The first difference between two drawings, as ATD §2.4 defines their equality: their elements and their edges as
/// sets keyed by `id`, their chrome, and their `order`; with the type of the element or edge that differs.
fn drawing_difference(expected: &Json, actual: &Json) -> Option<(String, String, Option<String>)> {
    for part in ["elements", "edges"] {
        let keyed = |drawing: &Json| -> BTreeMap<String, Json> {
            drawing[part]
                .as_array()
                .into_iter()
                .flatten()
                .map(|item| (item["id"].as_str().unwrap_or_default().to_owned(), item.clone()))
                .collect()
        };
        let (want, got) = (keyed(expected), keyed(actual));
        for id in want.keys().chain(got.keys()) {
            match (want.get(id), got.get(id)) {
                (Some(w), Some(g)) if w == g => {}
                (w, g) => {
                    let show = |v: Option<&Json>| v.map_or("nothing".to_owned(), Json::to_string);
                    let type_name = w.or(g).and_then(|item| item["type"].as_str()).map(str::to_owned);
                    return Some((
                        format!("{part} {id}: {}", show(w)),
                        format!("{part} {id}: {}", show(g)),
                        type_name,
                    ));
                }
            }
        }
    }
    for part in ["chrome", "order"] {
        if expected[part] != actual[part] {
            return Some((
                format!("{part}: {}", expected[part]),
                format!("{part}: {}", actual[part]),
                None,
            ));
        }
    }
    None
}

/// Compares two lists; a difference is attributed by `attribute` to the construct of the first item that differs.
fn compare(
    differences: &mut Vec<Difference>,
    (step, part): (Option<usize>, &'static str),
    expected: &Json,
    actual: &Json,
    attribute: &dyn Fn(&Json) -> Option<At>,
) {
    let expected = if expected.is_null() {
        json!([])
    } else {
        expected.clone()
    };
    if &expected != actual {
        let (want, got) = (expected.as_array(), actual.as_array());
        let length = want.map_or(0, Vec::len).max(got.map_or(0, Vec::len));
        let first = (0..length).find_map(|i| {
            let (w, g) = (want.and_then(|l| l.get(i)), got.and_then(|l| l.get(i)));
            (w != g).then(|| w.or(g)).flatten()
        });
        differences.push(Difference {
            step,
            part,
            expected: expected.to_string(),
            actual: actual.to_string(),
            at: first.and_then(attribute),
        });
    }
}

/// The first line at which two texts differ, as `line N: …` of each; none when they are equal.
fn first_difference(expected: &[u8], actual: &[u8]) -> Option<(String, String)> {
    if expected == actual {
        return None;
    }
    let (expected, actual) = (String::from_utf8_lossy(expected), String::from_utf8_lossy(actual));
    let mut a = expected.split_inclusive('\n');
    let mut b = actual.split_inclusive('\n');
    let mut line = 1;
    loop {
        match (a.next(), b.next()) {
            (Some(x), Some(y)) if x == y => line += 1,
            (x, y) => {
                let show = |l: Option<&str>| l.map_or("(the end)".to_owned(), |l| format!("{l:?}"));
                return Some((format!("line {line}: {}", show(x)), format!("line {line}: {}", show(y))));
            }
        }
    }
}

struct Replay {
    tool: Rc<DiagramTool>,
    workspace: DiagramWorkspace,
    session: DiagramSession,
    body_path: PathBuf,
    ids: StepIds,
    selection: Option<String>,
    /// Whether the tool type is a designer, whose steps with nothing selected are made on the document.
    designer: bool,
    /// The case's files by their name under its folder, with the documents `hierarchy.add` added.
    files: BTreeMap<String, Vec<u8>>,
    /// The names of the case's input files, those in its folders included.
    inputs: BTreeSet<String>,
}

impl Replay {
    /// The drawing the description's notation draws now, recorded as a case records it.
    fn drawing(&self) -> Result<Json, String> {
        let documents = self.workspace.documents();
        let elements = self.session.render(documents)?;
        let scene = adp_drawing::notation_scene(&self.session, documents, &elements)?;
        Ok(adp_drawing::record(&scene, &elements, "canvas"))
    }

    fn compare_drawing(
        &self,
        differences: &mut Vec<Difference>,
        step: Option<usize>,
        expected: &Json,
        constructs: &Constructs,
        from_module: bool,
    ) {
        let difference = match self.drawing() {
            Ok(actual) if from_module => meaning::drawing_difference(
                &drawn_without_chrome(expected, &chrome_ids(self.tool.definition.specification().root())),
                &actual,
            )
            .map(|(want, got, id)| {
                let type_of =
                    |item: &Json| (item["id"] == id.as_str()).then(|| item["type"].as_str().map(str::to_owned));
                let drawn = ["elements", "edges"]
                    .iter()
                    .flat_map(|part| actual[*part].as_array().into_iter().flatten())
                    .find_map(type_of)
                    .flatten();
                (want, got, drawn)
            }),
            Ok(actual) => drawing_difference(expected, &actual),
            Err(reason) => Some(("a drawing".to_owned(), format!("none: {reason}"), None)),
        };
        if let Some((expected, actual, type_name)) = difference {
            differences.push(Difference {
                step,
                part: "drawing",
                expected,
                actual,
                at: constructs.drawn(type_name.as_deref()),
            });
        }
    }

    /// Each element's type, by its id, as the document reads now.
    fn types(&self) -> BTreeMap<String, String> {
        self.session
            .render(self.workspace.documents())
            .unwrap_or_default()
            .into_iter()
            .map(|element| (element.id, element.element_type))
            .collect()
    }

    /// The body's bytes; a folder subject's body is its registration (FBL section 10), whose bytes a step writes.
    fn bytes(&self) -> Vec<u8> {
        self.workspace
            .documents()
            .get(&self.body_path)
            .map(|d| {
                if d.tool().binding.body.is_folder {
                    d.registration_bytes().unwrap_or_else(|| d.body_bytes()).to_vec()
                } else {
                    d.body_bytes().to_vec()
                }
            })
            .unwrap_or_default()
    }

    /// One gesture of a case (ATD §2.3), made as the reference host's recorder made it.
    fn step(&mut self, step: &Json) -> Result<(), String> {
        if let Some(action) = step.get("action").and_then(Json::as_str)
            && let Some(made) = self.module_gesture(action, step.get("select"))
        {
            return made;
        }
        if let Some(select) = step.get("select") {
            self.select(select)?;
        }
        let args = step.get("args").unwrap_or(&Json::Null);
        if let Some(action) = step.get("action").and_then(Json::as_str) {
            if action == "hierarchy.add" {
                return self.add(args);
            }
            let target = self.target(args)?;
            return self.action(&target, action, args);
        }
        // A connect that ends on empty canvas states that new end as the `create` of its step.
        if let Some(connect) = step.get("connect") {
            return self.connect(connect, step.get("create"), args);
        }
        if let Some(create) = step.get("create") {
            return self.create(create, args);
        }
        if let Some(delete) = step.get("delete") {
            return self.delete(delete);
        }
        if let Some(property) = step.get("property") {
            return self.property(property);
        }
        if let Some(movement) = step.get("move") {
            return self.movement(movement);
        }
        if let Some(outside) = step.get("outside") {
            return self.outside(outside);
        }
        if step.get("undo").is_some() {
            return history(self.workspace.undo());
        }
        if step.get("redo").is_some() {
            return history(self.workspace.redo());
        }
        Err(format!("The runner knows no step {step}."))
    }

    /// A module's gesture on a group heading or on the diagram as a whole, as the description's wire-id block names it
    /// (ATD §2.3, spec 087): `headings.collapse` and `headings.expand` on a selection `<element>#<key>` fold and unfold
    /// that group, and a gesture of `filters` on the element `elements.diagram` names sets the filters it lists. None
    /// for any other gesture.
    fn module_gesture(&mut self, action: &str, select: Option<&Json>) -> Option<Result<(), String>> {
        let selected = match select.and_then(Json::as_array).map(Vec::as_slice) {
            Some([one]) => one.as_str()?.to_owned(),
            _ => return None,
        };
        let specification = self.tool.definition.specification().root().clone();
        let blocks: Vec<&Json> = specification
            .as_object()?
            .iter()
            .filter(|(key, _)| key.starts_with("x-"))
            .map(|(_, block)| block)
            .collect();
        for block in blocks {
            let heading = |gesture: &str| block.pointer(&format!("/headings/{gesture}")).and_then(Json::as_str);
            let folded = if heading("collapse") == Some(action) {
                Some(true)
            } else if heading("expand") == Some(action) {
                Some(false)
            } else {
                None
            };
            if let Some(folded) = folded {
                let Some((element, key)) = selected.split_once('#') else {
                    return Some(Err(format!("nothing has the id '{selected}'")));
                };
                return Some(self.session.fold_group(&mut self.workspace, element, key, folded));
            }
            let diagram = block.pointer("/elements/diagram").and_then(Json::as_str);
            if let Some(filters) = block
                .pointer("/filters")
                .and_then(|f| f.get(action))
                .and_then(Json::as_object)
            {
                if diagram != Some(selected.as_str()) {
                    return Some(Err(format!("nothing has the id '{selected}'")));
                }
                for (filter, value) in filters {
                    let value = match value {
                        Json::Bool(on) => adp_cel::Value::Bool(*on),
                        Json::String(text) => adp_cel::Value::String(text.clone()),
                        Json::Number(n) => adp_cel::Value::Double(n.as_f64().unwrap_or_default()),
                        _ => adp_cel::Value::Null,
                    };
                    if let Err(refusal) = self.session.set_filter(&mut self.workspace, filter, &value) {
                        return Some(Err(refusal));
                    }
                }
                return Some(Ok(()));
            }
        }
        None
    }

    /// `hierarchy.add` (ATD §2.3): the explorer's add of a document of the case's own tool type, named `args.text`, into
    /// the folder of the case named `args.entry`, written as its binding's template (FBL section 13). A file of that
    /// name that the binding's marker claims is that document already, and nothing is written.
    fn add(&mut self, args: &Json) -> Result<(), String> {
        let entry = args["entry"].as_str().ok_or("An add names its entry.")?;
        let value = args["value"].as_str().unwrap_or_default();
        let text = args["text"].as_str().unwrap_or_default().trim();
        let (origin, extension) = value.split_once('@').unwrap_or((value, ""));
        let binding = &self.tool.binding;
        let extension = if extension.is_empty() {
            binding.claims.extensions.first().cloned().unwrap_or_default()
        } else {
            extension.to_owned()
        };
        if origin != self.tool.origin || !binding.claims.extensions.contains(&extension) {
            return Err(format!(
                "The runner adds only a document of {}, not {value}.",
                self.tool.origin
            ));
        }
        let folder = self.folder_named(entry).ok_or_else(|| format!("no folder '{entry}'"))?;
        let base = text.strip_suffix(extension.as_str()).unwrap_or(text);
        if base.is_empty() {
            return Err("A document needs a name.".to_owned());
        }
        let name = format!("{folder}{base}{extension}");
        if self.inputs.contains(&name) && !self.files.contains_key(&name) {
            return Err(format!(
                "An item named '{base}{extension}' already exists in this folder."
            ));
        }
        if let Some(bytes) = self.files.get(&name) {
            let claimed = binding
                .claims
                .marker
                .as_ref()
                .is_some_and(|marker| adp_fbl::routing::marker_matches(marker, bytes));
            return if claimed {
                Ok(())
            } else {
                Err(format!(
                    "An item named '{base}{extension}' already exists in this folder."
                ))
            };
        }
        let new_id = |type_name: &str| self.ids.next(type_name).unwrap_or_default();
        let bytes = adp_fbl::routing::produce(binding, Some(origin), &name, &new_id).ok_or_else(|| {
            format!(
                "A {} document cannot be created: its binding has no template.",
                self.tool.display_name
            )
        })?;
        self.files.insert(name, bytes);
        Ok(())
    }

    /// The case's first folder named `name`, breadth first in name order, as the explorer's entry is looked up; as the
    /// prefix of the names of the files under it.
    fn folder_named(&self, name: &str) -> Option<String> {
        let mut folders: Vec<String> = self
            .files
            .keys()
            .chain(&self.inputs)
            .flat_map(|file| {
                let parts: Vec<&str> = file.split('/').collect();
                (1..parts.len()).map(move |n| parts[..n].join("/"))
            })
            .collect();
        folders.sort_by_key(|folder| (folder.matches('/').count(), folder.clone()));
        folders
            .into_iter()
            .find(|folder| folder.rsplit('/').next() == Some(name))
            .map(|folder| format!("{folder}/"))
    }

    /// An `outside` step (ATD §2.3): the body written as another program writes it, the first occurrence of `from`
    /// replaced by `to`, and the host told, as its watcher tells it; the history starts afresh.
    fn outside(&mut self, outside: &Json) -> Result<(), String> {
        let file = outside["file"].as_str().ok_or("An outside step names its file.")?;
        let from = outside["replace"]["from"]
            .as_str()
            .ok_or("An outside step says what it replaces.")?;
        let to = outside["replace"]["to"].as_str().unwrap_or_default();
        if self.body_path.file_name().and_then(|n| n.to_str()) != Some(file) {
            return Err(format!("The runner writes only the body from outside, not {file}."));
        }
        let text = String::from_utf8_lossy(&self.bytes()).into_owned();
        if !text.contains(from) {
            return Err(format!("'{from}' is not in {file}"));
        }
        let reason = format!(
            "{file} was changed by another program, so the edits made to it before that can no longer be undone."
        );
        let body_path = self.body_path.clone();
        self.workspace
            .changed_outside(&body_path, text.replacen(from, to, 1).into_bytes(), &reason)
    }

    fn select(&mut self, select: &Json) -> Result<(), String> {
        let refs = select.as_array().ok_or("A selection is a list.")?;
        match refs.as_slice() {
            [] => {
                self.selection = None;
                Ok(())
            }
            // A designer's step on the document selects `document` (ATD §2.3), as its toolbar acts on it.
            [one] if self.designer && one.as_str() == Some("document") => {
                self.selection = None;
                Ok(())
            }
            [one] => {
                let id = one.as_str().ok_or("An element is named by a string.")?.to_owned();
                // A designer's gesture names its entry by id: one the file no longer has is the page's drift.
                if self.designer && self.session.select(self.workspace.documents(), &id).is_none() {
                    return Err(DRIFTED.to_owned());
                }
                if self.session.select(self.workspace.documents(), &id).is_none() {
                    return Err(format!("nothing has the id '{id}'"));
                }
                self.selection = Some(id);
                Ok(())
            }
            _ => Err("A selection carries one element.".to_owned()),
        }
    }

    /// What an action is made on: the canvas at `args.at`, the element `args.target`, else the selection.
    fn target(&self, args: &Json) -> Result<ActionTarget, String> {
        if let Some(at) = args.get("at") {
            let (x, y) = point_of(at)?;
            return Ok(ActionTarget::Canvas { x, y });
        }
        match args.get("target").and_then(Json::as_str) {
            Some(target) => Ok(ActionTarget::Element(target.to_owned())),
            // A designer's step with nothing selected is made on the document, as its toolbar's actions are.
            None if self.designer && self.selection.is_none() => Ok(ActionTarget::Canvas { x: 0.0, y: 0.0 }),
            None => self
                .selection
                .clone()
                .map(ActionTarget::Element)
                .ok_or_else(|| "nothing is selected, and the document's entry offers no diagram action".to_owned()),
        }
    }

    /// A create gesture on the description's own tool: the entry of its toolbox that `type` names, by its id or by the
    /// element type it creates, dropped at `at`. An entry that names an action runs it on the canvas there, its prompt
    /// answered from `args`, as a toolbox drop and the canvas's menu share one implementation.
    fn create(&mut self, create: &Json, args: &Json) -> Result<(), String> {
        let type_name = create["type"].as_str().ok_or("A create names its type.")?;
        if create.get("parent").is_some() || create.get("attributes").is_some() {
            return Err(format!("The runner knows no step {create}."));
        }
        let (x, y) = point_of(&create["at"])?;
        let tools = self.session.toolbox(self.workspace.documents());
        let creating = self.tool_creating(type_name);
        let Some(tool) = tools
            .iter()
            .find(|tool| tool.id == type_name || creating.as_deref() == Some(tool.id.as_str()))
        else {
            return Err(format!("Unknown action '{type_name}'."));
        };
        if tool.drop_action_id.is_empty() {
            return self.session.drop_tool(&mut self.workspace, &tool.id, x, y, &self.ids);
        }
        // A drop whose action is a module's, which the description has no entry for, creates what its tool creates.
        let not_an_entry = format!("'{}' does not apply to this selection.", tool.drop_action_id);
        match self.action(&ActionTarget::Canvas { x, y }, &tool.drop_action_id, args) {
            Err(refusal) if refusal == not_an_entry => {
                self.session.drop_tool(&mut self.workspace, &tool.id, x, y, &self.ids)
            }
            outcome => outcome,
        }
    }

    /// The id of the toolbox's first tool that creates the element type `type_name`.
    fn tool_creating(&self, type_name: &str) -> Option<String> {
        let groups = self
            .tool
            .definition
            .specification()
            .root()
            .get("toolbox")?
            .get("groups")?;
        let tool = groups
            .as_array()?
            .iter()
            .filter_map(|group| group.get("tools")?.as_array())
            .flatten()
            .find(|tool| tool.get("creates").and_then(|c| c.as_str()) == Some(type_name))?;
        Some(self.tool.definition.ids().tool_id(tool.get("id")?.as_str()?))
    }

    /// A connect gesture on the description's own tool: a relation of the type `type` names; else the entry of that id
    /// in the menu of a connection between the two ends, as a finished connect gesture runs it. With the `create` of
    /// its step, the gesture is released on empty canvas at that create's `at`, and the tool makes the new end.
    fn connect(&mut self, connect: &Json, created: Option<&Json>, args: &Json) -> Result<(), String> {
        let name = connect["type"].as_str().ok_or("A connect names its type.")?;
        let source = connect["source"].as_str().ok_or("A connect names its source.")?;
        let end = connect["target"].as_str().ok_or("A connect names its target.")?;
        let relations = self
            .session
            .relation_types_between(self.workspace.documents(), source, None);
        // A relation type by its name, else by the wire id the description's connect entry gives it (`connect:
        // "fdg.connect.<relation>"`, ATD §2.3).
        let ids = self.tool.definition.ids();
        let wire = |relation: &String| {
            let mut bindings = adp_cel::Map::default();
            bindings.insert("relation".to_owned(), adp_cel::Value::from(relation.as_str()));
            let id = ids.action_id(&[], "connect", None, &bindings);
            // Without a wire id of its own a connect entry is named `connect`, which is the host's generic gesture.
            id != "connect" && id == name
        };
        let named = relations
            .iter()
            .find(|relation| *relation == name)
            .or_else(|| relations.iter().find(|relation| wire(relation)));
        let name = named.cloned().unwrap_or_else(|| name.to_owned());
        let name = name.as_str();
        if let Some(created) = created {
            let (x, y) = point_of(&created["at"])?;
            let relation = named
                .or(relations.first())
                .ok_or_else(|| format!("no relation leaves '{source}' towards empty canvas"))?;
            return self
                .session
                .connect_to_new(&mut self.workspace, relation, source, x, y, &self.ids);
        }
        if named.is_some() {
            return self.session.connect(&mut self.workspace, name, source, end, &self.ids);
        }
        let connection = ActionTarget::Connection {
            source: Some(source.to_owned()),
            target: Some(end.to_owned()),
        };
        let offered = self
            .session
            .actions(self.workspace.documents(), &connection)
            .into_iter()
            .flat_map(|group| group.actions)
            .any(|action| action.id == name);
        // A derived relation type is drawn by the operation its `edits.connect` names (DISL section 4.11.4), which a
        // reference host's connect tool names by that operation's wire id, where a connection's menu offers no entry
        // of that id.
        if !offered && let Some(derived) = self.derived_connecting(&relations, name) {
            return self
                .session
                .connect(&mut self.workspace, &derived, source, end, &self.ids);
        }
        // A host's own connect gesture, which names no relation type, draws the one the pair allows, either way round;
        // a pair that allows none is refused as the relation from the source would be.
        if !offered && name == "connect" {
            let documents = self.workspace.documents();
            if let Some(relation) = self
                .session
                .relation_types_between(documents, source, Some(end))
                .first()
            {
                return self
                    .session
                    .connect(&mut self.workspace, relation, source, end, &self.ids);
            }
            if let Some(relation) = self
                .session
                .relation_types_between(documents, end, Some(source))
                .first()
            {
                return self
                    .session
                    .connect(&mut self.workspace, relation, end, source, &self.ids);
            }
            if let Some(relation) = relations.first() {
                return self
                    .session
                    .connect(&mut self.workspace, relation, source, end, &self.ids);
            }
        }
        self.action(&connection, name, args)
    }

    /// The derived relation type among `relations` whose `edits.connect` names the operation of wire id `name`.
    fn derived_connecting(&self, relations: &[String], name: &str) -> Option<String> {
        let specification = self.tool.definition.specification();
        let ids = self.tool.definition.ids();
        relations
            .iter()
            .find(|relation| {
                let operation = specification
                    .metamodel()
                    .type_of(relation)
                    .and_then(|t| t.derived())
                    .and_then(|derived| derived.pointer("/edits/connect"))
                    .and_then(|o| o.as_str());
                operation.is_some_and(|operation| {
                    ids.action_id(
                        std::slice::from_ref(*relation),
                        "operation",
                        Some(operation),
                        &adp_cel::Map::default(),
                    ) == name
                })
            })
            .cloned()
    }

    /// A delete gesture on the description's own tool: the elements named, as one command, by the deletion each one's
    /// menu offers; the step states that it was made, so whatever the tool would ask first is confirmed.
    fn delete(&mut self, delete: &Json) -> Result<(), String> {
        let ids: Vec<String> = delete
            .as_array()
            .ok_or("A delete is a list.")?
            .iter()
            .map(|id| id.as_str().map(str::to_owned).ok_or("An element is named by a string."))
            .collect::<Result<_, _>>()?;
        let documents = self.workspace.documents();
        let deletion = ids.first().and_then(|id| {
            let element = ActionTarget::Element(id.clone());
            self.session
                .actions(documents, &element)
                .into_iter()
                .flat_map(|group| group.actions)
                .map(|action| action.id)
                .find(|action| self.session.is_deletion(documents, &element, action))
        });
        let deletion = deletion.unwrap_or_default();
        match self.session.delete_elements(&mut self.workspace, &ids, &deletion, true) {
            ActionOutcome::Refused(reason) => Err(reason),
            _ => Ok(()),
        }
    }

    /// An action of `target`'s menu, its prompt answered with `args.value` or `args.confirm`. An operation that asks
    /// nothing and ends by editing a label inline takes `args.value` as the text typed into it.
    fn action(&mut self, target: &ActionTarget, action: &str, args: &Json) -> Result<(), String> {
        let value = args.get("value").and_then(Json::as_str).filter(|_| !self.designer);
        let _ = self.session.take_host_actions();
        // What a step's `args` name besides the prompt's answer are the operation's parameters, as a form of several
        // fields answers them.
        let answered: adp_cel::Map = args
            .as_object()
            .into_iter()
            .flatten()
            // A designer's gesture states the operation's parameters in `args` (ATD §2.3), `value` among them.
            .filter(|(name, _)| {
                !matches!(name.as_str(), "confirm" | "target" | "at") && (self.designer || name.as_str() != "value")
            })
            .map(|(name, value)| (name.clone(), cel_of(value)))
            .collect();
        let answered = (!answered.is_empty()).then_some(&answered);
        let prompt = match self
            .session
            .execute_given(&mut self.workspace, target, action, answered, &self.ids)
        {
            ActionOutcome::Done => {
                let Some(value) = value else { return Ok(()) };
                let edited = self.session.take_host_actions().into_iter().find_map(|a| match a {
                    HostAction::EditLabel { element_id, label } => Some((element_id, label)),
                    _ => None,
                });
                let Some((element, label)) = edited else {
                    return Err(format!(
                        "it ran without asking, so the answer '{value}' the reference host's prompt took was not given"
                    ));
                };
                return self.edit_label(&element, label.as_deref(), value);
            }
            ActionOutcome::Refused(reason) => return Err(reason),
            // Opening another document changes nothing of this one.
            ActionOutcome::Open { .. } => return Ok(()),
            ActionOutcome::Prompt(prompt) => prompt,
        };
        let answer = match prompt {
            // A designer's gesture names the operation it made (ATD §2.3): what the tool asks first is confirmed.
            Prompt::Confirm { .. } => {
                let confirm = args.get("confirm").and_then(Json::as_bool);
                (confirm == Some(true) || (self.designer && confirm.is_none())).then(String::new)
            }
            Prompt::Closed { message } => return Err(format!("the prompt closed: {message}")),
            _ => value.map(str::to_owned),
        };
        let Some(answer) = answer else {
            // Dismissed, as Escape dismisses it.
            return Ok(());
        };
        match self
            .session
            .answer_with_ids(&mut self.workspace, target, action, &answer, &self.ids)
        {
            ActionOutcome::Done | ActionOutcome::Open { .. } => Ok(()),
            ActionOutcome::Refused(reason) => Err(reason),
            ActionOutcome::Prompt(_) => Err("the answer asked again".to_owned()),
        }
    }

    /// The inline editor of `element`'s label committed with `value`: the property the label shows set to it.
    fn edit_label(&mut self, element: &str, label: Option<&str>, value: &str) -> Result<(), String> {
        let rows = self.session.properties(self.workspace.documents(), &[element]);
        let attribute = label.unwrap_or("text");
        let row = rows
            .iter()
            .find(|r| r.id.rsplit(['.', ':']).next() == Some(attribute))
            .or_else(|| rows.first())
            .map(|r| r.id.clone())
            .ok_or_else(|| format!("'{element}' has no label to edit"))?;
        self.session.set_property(&mut self.workspace, &[element], &row, value)
    }

    /// A property row set, named by its id or by its label as the grid shows it.
    fn property(&mut self, property: &Json) -> Result<(), String> {
        let row = property
            .get("attribute")
            .and_then(Json::as_str)
            .ok_or("A property step names its row.")?;
        let value = property
            .get("value")
            .and_then(Json::as_str)
            .ok_or("A property step gives a value.")?;
        let id = match property.get("element").and_then(Json::as_str) {
            Some(id) => id.to_owned(),
            None => self.selection.clone().ok_or("nothing is selected")?,
        };
        let rows = self.session.properties(self.workspace.documents(), &[id.as_str()]);
        let row_id = rows
            .iter()
            .find(|r| r.id == row)
            .or_else(|| rows.iter().find(|r| r.label == row))
            .map(|r| r.id.clone())
            .ok_or_else(|| format!("'{id}' has no property row '{row}'"))?;
        self.session
            .set_property(&mut self.workspace, &[id.as_str()], &row_id, value)
    }

    /// A move: a re-parent, or a place.
    fn movement(&mut self, movement: &Json) -> Result<(), String> {
        let id = movement
            .get("element")
            .and_then(Json::as_str)
            .ok_or("A move names its element.")?;
        if let Some(parent) = movement.get("parent").and_then(Json::as_str) {
            let index = movement.get("index").and_then(Json::as_i64).unwrap_or(-1);
            return self.session.move_element(&mut self.workspace, id, Some(parent), index);
        }
        // A move by a distance goes from where the element is drawn, as the reference host's drag did.
        if movement.get("dx").is_some() || movement.get("dy").is_some() {
            let distance = |key: &str| movement.get(key).and_then(Json::as_f64).unwrap_or(0.0);
            let elements = self.session.render(self.workspace.documents())?;
            let element = elements
                .iter()
                .find(|e| e.id == id && e.kind == ElementKind::Node)
                .ok_or_else(|| format!("no node '{id}' is on the diagram"))?;
            // Where it is drawn: a drawing rounds its bounds, and a laid out element's place need not be its corner.
            let drawing = self.drawing()?;
            let bounds = drawing["elements"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|drawn| drawn["id"] == id)
                .map(|drawn| drawn["bounds"].clone())
                .unwrap_or_default();
            // The drawing rounds; the element's own place is exact, its corner or, for a tool that places by the
            // centre, its centre less half its size.
            let corner = |key: &str, size: &str, place: f64| match bounds[key].as_f64() {
                Some(drawn) => {
                    let half = bounds[size].as_f64().unwrap_or(0.0) / 2.0;
                    [place, place - half]
                        .into_iter()
                        .find(|exact| (drawn - exact).abs() < 0.01)
                        .unwrap_or(drawn)
                }
                None => place,
            };
            // A module whose distance moves start at a node's centre, as its wire-id block says (`moves: { from:
            // centre }`), took the drop that far from there (ATD §2.3).
            let half = |size: &str| {
                if moves_from_centre(self.tool.definition.specification().root()) {
                    bounds[size].as_f64().unwrap_or(0.0) / 2.0
                } else {
                    0.0
                }
            };
            let (x, y) = (
                corner("x", "w", element.x) + half("w") + distance("dx"),
                corner("y", "h", element.y) + half("h") + distance("dy"),
            );
            return self.session.move_element_to(&mut self.workspace, id, x, y);
        }
        let x = movement.get("x").and_then(Json::as_f64).ok_or("A place has x.")?;
        let y = movement.get("y").and_then(Json::as_f64).ok_or("A place has y.")?;
        self.session.move_element_to(&mut self.workspace, id, x, y)
    }
}

/// A place as a step writes it: `x` and `y`.
fn point_of(at: &Json) -> Result<(f64, f64), String> {
    let x = at.get("x").and_then(Json::as_f64).ok_or("A place has x.")?;
    let y = at.get("y").and_then(Json::as_f64).ok_or("A place has y.")?;
    Ok((x, y))
}

fn history(outcome: Outcome) -> Result<(), String> {
    match outcome {
        Outcome::Refused(refusal) => Err(refusal.0),
        _ => Ok(()),
    }
}

/// The types of a designer's surface, in the order it names them (ATD §9): the order its reading lists elements in.
fn surface_types(description: &Description) -> Vec<String> {
    let mut types = Vec::new();
    for surface in description
        .members()
        .filter(|m| m["kind"].as_str().is_some_and(|k| k.ends_with("Surface")))
    {
        for member in surface["members"].as_array().into_iter().flatten() {
            // Levels and entries are one tree, read in document order: they share the first place.
            let tree = matches!(member["kind"].as_str(), Some("levels" | "entries"));
            let named = member["type"]["name"]["text"]
                .as_str()
                .map(|t| if tree { format!("tree:{t}") } else { t.to_owned() })
                .or_else(|| {
                    member["settings"].as_array()?.iter().find(|s| s["key"] == "options")?["value"]["settings"]
                        .as_array()?
                        .iter()
                        .find(|s| s["key"] == "type")?["value"]["literal"]
                        .as_str()
                        .map(str::to_owned)
                });
            types.extend(named);
        }
    }
    types
}

/// What a designer's page answers a gesture on an entry the file no longer has (the reference host's sentence).
const DRIFTED: &str =
    "The file changed while you were editing, so this change was not written. The page now shows the file as it is.";

/// A step's JSON value as the value an operation's parameter takes.
fn cel_of(value: &Json) -> adp_cel::Value {
    use adp_cel::Value;
    match value {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => match n.as_i64() {
            Some(i) => Value::Int(i),
            None => Value::Double(n.as_f64().unwrap_or_default()),
        },
        Json::String(s) => Value::String(s.clone()),
        Json::Array(items) => Value::List(std::rc::Rc::new(items.iter().map(cel_of).collect())),
        Json::Object(fields) => Value::Map(std::rc::Rc::new(
            fields.iter().map(|(k, v)| (k.clone(), cel_of(v))).collect(),
        )),
    }
}
