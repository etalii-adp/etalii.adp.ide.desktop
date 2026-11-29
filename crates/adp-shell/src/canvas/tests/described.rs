//! The causal loop diagram run from its tool description beside its original (etalii.adp spec 094, tasks T004 to
//! T006): the described tool is built from the delivered description with every capability of this host, the choice
//! a person made switches the tool type to it, with the choice off every example opens with the original as before,
//! and with it on each opens with the described tool, shows the elements and findings the original shows and leaves
//! its folder byte for byte.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use adp_core::state::Settings;

use super::super::{DiagramHost, described_tool};
use super::{fixtures, vendor};

const ORIGIN: &str = adp_diagram_causal_loop::ORIGIN;

/// Every causal loop example the repository has with a registration: its folder, its registration and its body.
fn examples() -> Vec<(PathBuf, &'static str, &'static str)> {
    let parity = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parity/fixtures/systems/causal-loop-diagram");
    vec![
        (parity.join("reference"), "reference.adp", "reference.cld"),
        (parity.join("on-call"), "on-call.adp", "on-call.cld"),
        (
            fixtures("causal-loop-diagram/business-philosophy"),
            "business-philosophy.adp",
            "business-philosophy.cld",
        ),
    ]
}

fn switched() -> Settings {
    let mut settings = Settings::default();
    settings.run_from_description(ORIGIN, true);
    settings
}

/// Every file under `folder` with its bytes.
fn bytes_of(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(bytes_of(&path));
        } else {
            found.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
    found
}

/// What a diagram opened by `host` shows: whether its tool is a described one, its elements and its findings.
struct Shown {
    described: bool,
    elements: Vec<String>,
    findings: Vec<String>,
}

fn open(host: &mut DiagramHost, root: &Path, registration: &str) -> Shown {
    let tab = host.open(&root.join(registration), root).unwrap();
    let documents = host.workspace(root).documents();
    let document = documents.get(&tab.opened.body_path).expect("the document is open");
    let tool = std::rc::Rc::clone(document.tool());
    let mut elements: Vec<String> = document
        .elements()
        .into_iter()
        .map(|e| format!("{} {} {:?} {:?}", e.id, e.element_type, e.kind, e.parent))
        .collect();
    elements.sort();
    let mut findings: Vec<String> = tab
        .session
        .problems(documents)
        .into_iter()
        .map(|p| format!("{:?} {} {}", p.severity, p.rule_id, p.message))
        .collect();
    findings.sort();
    let body = tab.opened.body_path.clone();
    host.workspace(root).close(&body);
    Shown {
        described: host.tools.is_described(&tool),
        elements,
        findings,
    }
}

/// A copy of an example in a folder of its own.
fn copy_of(source: &Path, files: &[&str]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    for name in files {
        fs::copy(source.join(name), folder.path().join(name)).unwrap();
    }
    folder
}

#[test]
fn the_delivered_description_gives_a_tool_with_every_capability_it_needs() {
    let tool = described_tool(&vendor(), "causal-loop-diagram").expect("the described tool is built");
    assert_eq!(tool.origin, ORIGIN);

    let Err(missing) = described_tool(&vendor(), "no-such-diagram") else {
        panic!("a description that is not delivered gives no tool");
    };
    assert_eq!(
        missing,
        "The tool description no-such-diagram.atd is not delivered with this program."
    );
}

#[test]
fn the_choice_a_person_made_switches_the_tool_type_and_no_other() {
    let host = DiagramHost::with_vendor(&vendor());
    assert!(host.tools.has_described(ORIGIN) && !host.tools.is_switched(ORIGIN));

    let host = DiagramHost::with_settings(&vendor(), &switched());
    assert_eq!(host.tools.switched(), [ORIGIN]);

    // A choice for a tool type without a described tool, as a later version may have written, switches nothing.
    let mut settings = switched();
    settings.run_from_description("generic/timeline", true);
    let host = DiagramHost::with_settings(&vendor(), &settings);
    assert_eq!(host.tools.switched(), [ORIGIN]);
}

#[test]
fn with_the_choice_off_every_example_opens_with_the_original() {
    for (source, registration, body) in examples() {
        let folder = copy_of(&source, &[registration, body]);
        let mut host = DiagramHost::with_settings(&vendor(), &Settings::default());
        let shown = open(&mut host, folder.path(), registration);
        assert!(!shown.described, "{registration}");
        assert_eq!(host.tools.fell_back(ORIGIN), None);
    }
}

#[test]
fn another_tool_types_examples_open_as_before_whatever_the_choice_is() {
    let source = fixtures("dependency-graph/example-1");
    let files: Vec<String> = fs::read_dir(&source)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    let names: Vec<&str> = files.iter().map(String::as_str).collect();
    let registration = names
        .iter()
        .find(|n| n.ends_with(".adp"))
        .expect("the fixture has a registration");
    let mut shown = Vec::new();
    for settings in [Settings::default(), switched()] {
        let folder = copy_of(&source, &names);
        let mut host = DiagramHost::with_settings(&vendor(), &settings);
        let opened = open(&mut host, folder.path(), registration);
        assert!(!opened.described);
        shown.push((opened.elements, opened.findings));
    }
    assert_eq!(shown[0], shown[1]);
}

#[test]
fn with_the_choice_on_every_example_opens_with_the_described_tool_and_shows_what_the_original_shows() {
    for (source, registration, body) in examples() {
        let folder = copy_of(&source, &[registration, body]);
        let before = bytes_of(folder.path());

        let mut original = DiagramHost::with_vendor(&vendor());
        let by_original = open(&mut original, folder.path(), registration);
        let mut described = DiagramHost::with_settings(&vendor(), &switched());
        let by_described = open(&mut described, folder.path(), registration);

        assert!(by_described.described, "{registration}");
        assert_eq!(described.tools.fell_back(ORIGIN), None, "{registration}");
        assert_eq!(by_described.elements, by_original.elements, "{registration}");
        assert_eq!(by_described.findings, by_original.findings, "{registration}");
        assert_eq!(
            bytes_of(folder.path()),
            before,
            "{registration}: opening and closing writes nothing"
        );
    }
}
