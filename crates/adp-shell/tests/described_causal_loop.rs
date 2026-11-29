//! The causal loop diagram run from its tool description, held to what the original does (etalii.adp spec 094,
//! tasks T012, T013, T016 and T017).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use adp_core::state::Settings;
use adp_diagram::{ActionOutcome, ActionTarget, DiagramSession, DiagramTools, DiagramWorkspace};
use adp_parity::{Case, Verdict, replay_with};

const ORIGIN: &str = "systems/causal-loop-diagram";

fn vendor() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor")
}

fn switched() -> Settings {
    let mut settings = Settings::default();
    settings.run_from_description(ORIGIN, true);
    settings
}

/// The parity scripts of the tool type, replayed with the described tool against the goldens recorded from the
/// standalone host: every step as recorded, undo and redo among them, and every file byte for byte.
#[test]
fn the_parity_scripts_replay_with_the_described_tool_to_their_goldens() {
    for name in [
        "systems/causal-loop-diagram/reference",
        "systems/causal-loop-diagram/on-call",
    ] {
        let case = Case::load(name).unwrap();
        let mut described = None;
        let tools = tools(true);
        let verdict = replay_with(&case, tools, &mut |observed| {
            described.get_or_insert(observed.step);
        })
        .unwrap();
        assert!(described.is_some(), "{name} opened");
        assert!(
            matches!(verdict, Verdict::Replayed { .. }) && verdict.matches(),
            "{name} does not match its golden with the described tool:\n{verdict}"
        );
    }
}

/// Every causal loop example the repository has with a registration: its folder, its registration and its body.
fn examples() -> Vec<(PathBuf, &'static str, &'static str)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let parity = root.join("parity/fixtures/systems/causal-loop-diagram");
    vec![
        (parity.join("reference"), "reference.adp", "reference.cld"),
        (parity.join("on-call"), "on-call.adp", "on-call.cld"),
        (
            root.join("crates/adp-diagram/tests/fixtures/causal-loop-diagram/business-philosophy"),
            "business-philosophy.adp",
            "business-philosophy.cld",
        ),
    ]
}

fn copy_of(source: &Path, files: &[&str]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    for name in files {
        fs::copy(source.join(name), folder.path().join(name)).unwrap();
    }
    folder
}

/// The tool types with the causal loop diagram's original (`described` false) or its described tool.
fn tools(described: bool) -> DiagramTools {
    let settings = if described { switched() } else { Settings::default() };
    let mut tools = adp_shell::diagram_tools(&vendor(), &settings);
    let tool = tools.get(ORIGIN).unwrap();
    assert_eq!(tools.is_described(&tool), described, "{:?}", tools.fell_back(ORIGIN));
    tools
}

/// Every part of the tool a person meets over one example, by a name of the part: the toolbox's entries, the canvas's
/// menu, the diagram's own rows, and each element's menu and property rows, with their labels.
fn parts(described: bool, source: &Path, registration: &str, body: &str) -> BTreeMap<String, String> {
    let folder = copy_of(source, &[registration, body]);
    let mut tools = tools(described);
    let mut workspace = DiagramWorkspace::new(folder.path());
    let (_, mut session) = workspace.open(&mut tools, &folder.path().join(registration)).unwrap();
    session.baseline(workspace.documents()).unwrap();
    let documents = workspace.documents();
    let mut parts = BTreeMap::new();
    for item in session.toolbox(documents) {
        parts.insert(format!("toolbox {}", item.id), format!("{item:?}"));
    }
    let menu = |target: ActionTarget| {
        let mut lines = Vec::new();
        for (group, actions) in session.actions(documents, &target).iter().enumerate() {
            for action in &actions.actions {
                lines.push((format!("{group} {}", action.id), format!("{action:?}")));
            }
        }
        lines
    };
    for (id, action) in menu(ActionTarget::Canvas { x: 0.0, y: 0.0 }) {
        parts.insert(format!("canvas menu {id}"), action);
    }
    for row in session.diagram_properties(documents) {
        parts.insert(format!("diagram row {}", row.id), format!("{row:?}"));
    }
    for element in session.delivered() {
        for (id, action) in menu(ActionTarget::Element(element.id.clone())) {
            parts.insert(format!("{} menu {id}", element.id), action);
        }
        for row in session.properties(documents, &[&element.id]) {
            parts.insert(format!("{} row {}", element.id, row.id), format!("{row:?}"));
        }
    }
    parts
}

/// The toolbox, every menu and every property row, entry by entry with its labels: the same from both tools over
/// every example (SC-005).
#[test]
fn the_toolbox_the_menus_and_the_property_rows_are_the_same_from_both_tools() {
    let mut differences = Vec::new();
    for (source, registration, body) in examples() {
        let original = parts(false, &source, registration, body);
        let described = parts(true, &source, registration, body);
        assert!(original.len() > 20, "{registration}: {} parts", original.len());
        let names: std::collections::BTreeSet<&String> = original.keys().chain(described.keys()).collect();
        for name in names {
            if original.get(name) != described.get(name) {
                differences.push(format!(
                    "{registration}: {name}\n  original:  {:?}\n  described: {:?}",
                    original.get(name),
                    described.get(name)
                ));
            }
        }
    }
    assert!(
        differences.is_empty(),
        "{} differ:\n{}",
        differences.len(),
        differences.join("\n")
    );
}

/// One edit a person makes.
enum Edit {
    /// An entry of a menu, its question answered with the value.
    Act(ActionTarget, &'static str, Option<&'static str>),
    /// A row of the property grid.
    Row(&'static str, &'static str, &'static str),
    /// A drag to a place.
    Move(&'static str, f64, f64),
}

/// Twenty edits of the reference example: renames, a link's menu and rows, a variable added and linked, loops
/// renamed, removed and claimed, drags, and the diagram arranged.
fn twenty_edits() -> Vec<Edit> {
    let element = |id: &str| ActionTarget::Element(id.to_owned());
    let link = "link:population|births";
    vec![
        Edit::Act(
            element("variable:population"),
            "causal-loop.rename-variable",
            Some("People"),
        ),
        Edit::Row("variable:births", "causal-loop.variable-label", "Births per year"),
        Edit::Act(element(link), "causal-loop.make-negative", None),
        Edit::Act(element(link), "causal-loop.toggle-delay", None),
        Edit::Act(element(link), "causal-loop.flip-curvature", None),
        Edit::Row(link, "causal-loop.link-weight", "2.5"),
        Edit::Row(link, "causal-loop.link-label", "fewer births"),
        Edit::Act(
            ActionTarget::Canvas { x: 300.0, y: -200.0 },
            "causal-loop.add-variable",
            None,
        ),
        Edit::Row("variable:variable1", "causal-loop.variable-label", "Migration"),
        Edit::Move("variable:crowding", 120.0, -60.0),
        Edit::Act(
            element("variable:variable1"),
            "causal-loop.add-link",
            Some("population"),
        ),
        Edit::Act(
            element("variable:population"),
            "causal-loop.add-link",
            Some("variable1"),
        ),
        Edit::Act(element("loop:R3"), "causal-loop.rename-loop", Some("Mortality loop")),
        Edit::Row("loop:R3", "causal-loop.loop-identifier", "B3"),
        Edit::Act(element("link:sanitation|deaths"), "causal-loop.remove-link", Some("")),
        Edit::Row("link:foodPerCapita|births", "causal-loop.link-polarity", "+"),
        Edit::Act(element("loop:B2"), "causal-loop.remove-loop", Some("")),
        Edit::Act(element("variable:sanitation"), "causal-loop.add-loop", Some("B9")),
        Edit::Move("variable:variable1", 320.0, -180.0),
        Edit::Act(ActionTarget::Canvas { x: 0.0, y: 0.0 }, "causal-loop.arrange", None),
    ]
}

/// Ids for what an edit creates; a causal loop's elements are named by their statements, so none is written.
struct Counted(std::cell::Cell<usize>);

impl adp_disl::IdSource for Counted {
    fn next(&self, type_name: &str) -> Result<String, String> {
        self.0.set(self.0.get() + 1);
        Ok(format!("{type_name}:{}", self.0.get()))
    }
}

/// Opens the reference example in `folder` with `tools`, as a tab opens it; its findings, then `edit` made.
fn opened_and_edited(tools: &mut DiagramTools, folder: &Path, edit: &Edit) -> Vec<String> {
    let mut workspace = DiagramWorkspace::new(folder);
    let (_, mut session): (_, DiagramSession) = workspace.open(tools, &folder.join("reference.adp")).unwrap();
    session.baseline(workspace.documents()).unwrap();
    let mut findings: Vec<String> = session
        .problems(workspace.documents())
        .into_iter()
        .map(|p| format!("{:?} {} {}", p.severity, p.rule_id, p.message))
        .collect();
    findings.sort();
    let ids = Counted(std::cell::Cell::new(0));
    let outcome = match edit {
        Edit::Act(target, action, answer) => match session.execute(&mut workspace, target, action, &ids) {
            ActionOutcome::Prompt(_) => {
                let answer = answer.unwrap_or_else(|| panic!("{action} asks, and the edit has no answer"));
                match session.answer_with_ids(&mut workspace, target, action, answer, &ids) {
                    ActionOutcome::Done => Ok(()),
                    other => Err(format!("{other:?}")),
                }
            }
            ActionOutcome::Done => Ok(()),
            other => Err(format!("{other:?}")),
        },
        Edit::Row(element, row, value) => session.set_property(&mut workspace, &[element], row, value),
        Edit::Move(element, x, y) => session.move_element_to(&mut workspace, element, *x, *y),
    };
    outcome.unwrap_or_else(|reason| panic!("an edit was refused: {reason}"));
    findings
}

fn files(folder: &Path) -> BTreeMap<String, String> {
    ["reference.adp", "reference.cld"]
        .into_iter()
        .map(|name| (name.to_owned(), fs::read_to_string(folder.join(name)).unwrap()))
        .collect()
}

/// One diagram edited twenty times, by the two tools in turn, beside a copy edited by the original alone: each tool
/// opens what the other wrote with the findings the original alone has there, and after every edit the files are
/// the original's byte for byte (SC-004).
#[test]
fn a_diagram_edited_by_the_two_tools_in_turn_is_the_one_the_original_alone_gives() {
    let (source, registration, body) = examples().remove(0);
    let alone = copy_of(&source, &[registration, body]);
    let in_turn = copy_of(&source, &[registration, body]);
    let mut original = tools(false);
    let mut described = tools(true);
    let edits = twenty_edits();
    assert_eq!(edits.len(), 20);
    for (index, edit) in edits.iter().enumerate() {
        let expected = opened_and_edited(&mut original, alone.path(), edit);
        let turn = if index % 2 == 0 { &mut described } else { &mut original };
        let found = opened_and_edited(turn, in_turn.path(), edit);
        assert_eq!(found, expected, "edit {}: the findings on opening", index + 1);
        assert_eq!(files(in_turn.path()), files(alone.path()), "edit {}", index + 1);
    }
    assert_ne!(files(alone.path()), files(&source), "the edits changed the diagram");
}

/// What the host reads of a causal loop diagram from outside its tool, for links to its elements from a table and
/// for an element added from one: the same with either tool.
#[test]
fn the_elements_a_link_may_name_are_the_same_with_either_tool() {
    for (source, registration, body) in examples() {
        let folder = copy_of(&source, &[registration, body]);
        let seen = |described: bool| {
            let diagrams = adp_diagram::element_creation::diagrams_under(&mut tools(described), folder.path());
            format!("{diagrams:#?}")
        };
        assert_eq!(seen(true), seen(false), "{registration}");
    }
}
