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
use adp_diagram::ActionTarget;
use adp_theme::Kind;

use super::{Harness, fixtures, vendor};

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

/// An example on a canvas, with the original tool or the described one.
fn canvas(described: bool, source: &Path, registration: &str, body: &str) -> Harness {
    let settings = if described { switched() } else { Settings::default() };
    let harness = Harness::open_with(
        DiagramHost::with_settings(&vendor(), &settings),
        source,
        &[registration, body],
        registration,
        body,
    );
    assert_eq!(harness.tab.described, described);
    harness
}

/// `text` with every number rounded to a millionth of a unit: the two tools place by the same arithmetic in another
/// order, and differ in a number's last binary digit.
fn rounded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit()) {
        // A number is not the tail of a name.
        let named = rest[..start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '"');
        // Digits, a point, and an exponent with its sign.
        let bytes = rest.as_bytes();
        let mut end = start;
        while end < bytes.len()
            && (bytes[end].is_ascii_digit()
                || bytes[end] == b'.'
                || (bytes[end] == b'e'
                    && end + 1 < bytes.len()
                    && (bytes[end + 1] == b'-' || bytes[end + 1].is_ascii_digit()))
                || (bytes[end] == b'-' && bytes[end - 1] == b'e'))
        {
            end += 1;
        }
        out.push_str(&rest[..start]);
        match rest[start..end].parse::<f64>() {
            Ok(number) if !named && rest[start..end].contains('.') => {
                let number = (number * 1e6).round() / 1e6;
                out.push_str(&format!("{number:?}"));
            }
            _ => out.push_str(&rest[start..end]),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out.replace("-0.0,", "0.0,")
}

/// What a canvas shows and holds now: the scene it draws, and its registration's and its body's bytes.
fn state(harness: &mut Harness, registration: &str) -> (String, String, String) {
    harness.tab.changed();
    harness.settle();
    (
        rounded(&format!("{:#?}", harness.tab.scene().expect("a scene"))),
        fs::read_to_string(harness.root.join(registration)).unwrap(),
        fs::read_to_string(&harness.body).unwrap(),
    )
}

/// The canvas's causal loop scenario (`causal_loop.rs`), with what the canvas shows and holds after each step: opened
/// on its ring, a variable added on the canvas, a link's menu, the diagram arranged, and every edit undone.
fn scenario(described: bool) -> Vec<(&'static str, (String, String, String))> {
    let (source, registration, body) = examples().remove(0);
    let mut harness = canvas(described, &source, registration, body);
    let mut steps = vec![("opened", state(&mut harness, registration))];
    for (name, target, action) in [
        (
            "a variable added",
            ActionTarget::Canvas { x: 300.0, y: -200.0 },
            "causal-loop.add-variable",
        ),
        (
            "a link made negative",
            ActionTarget::Element("link:population|births".into()),
            "causal-loop.make-negative",
        ),
        (
            "arranged",
            ActionTarget::Canvas { x: 0.0, y: 0.0 },
            "causal-loop.arrange",
        ),
    ] {
        let (host, tab, root) = (&mut harness.host, &mut harness.tab, &harness.root);
        tab.run_action(host.workspace(root), target, action);
        steps.push((name, state(&mut harness, registration)));
    }
    for name in ["arranging undone", "the link's change undone", "the variable undone"] {
        assert!(harness.workspace().undo().is_done(), "{name}");
        steps.push((name, state(&mut harness, registration)));
    }
    steps
}

/// The first line two texts differ at, with both.
fn first_difference(original: &str, described: &str) -> String {
    let mut lines = original.lines().zip(described.lines()).enumerate();
    match lines.find(|(_, (a, b))| a != b) {
        Some((line, (a, b))) => format!("line {}:\n  original:  {a}\n  described: {b}", line + 1),
        None => format!(
            "{} lines against {}",
            original.lines().count(),
            described.lines().count()
        ),
    }
}

#[test]
fn the_canvas_scenario_gives_the_same_scene_and_bytes_with_the_described_tool() {
    let original = scenario(false);
    let described = scenario(true);
    for ((name, by_original), (_, by_described)) in original.iter().zip(&described) {
        assert_eq!(by_described.1, by_original.1, "{name}: the registration");
        assert_eq!(by_described.2, by_original.2, "{name}: the body");
        assert!(
            by_described.0 == by_original.0,
            "{name}: the scene differs at {}",
            first_difference(&by_original.0, &by_described.0)
        );
    }
    assert_eq!(original[0].1, original[6].1, "every edit is undone");
}

#[test]
fn every_example_is_drawn_the_same_by_both_tools_in_the_light_and_the_dark_theme() {
    for (source, registration, body) in examples() {
        let mut original = canvas(false, &source, registration, body);
        let mut described = canvas(true, &source, registration, body);
        for kind in [Kind::Dark, Kind::Light] {
            original.switch_theme(kind);
            described.switch_theme(kind);
            let by_original = state(&mut original, registration).0;
            let by_described = state(&mut described, registration).0;
            assert!(
                by_described == by_original,
                "{registration} in the {kind:?} theme differs at {}",
                first_difference(&by_original, &by_described)
            );
        }
    }
}

/// The timings of the record (etalii.adp spec 094, SC-006): the first and a later opening of the largest example with
/// each tool, and an edit to its new drawing. A measurement, not a check; run with
/// `cargo test -p adp-shell --lib timings_of_the_two_tools -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement for the record, not a check"]
fn timings_of_the_two_tools() {
    use std::time::Instant;
    let (source, registration, body) = examples().remove(2);
    for described in [false, true] {
        let settings = if described { switched() } else { Settings::default() };
        let mut first = Vec::new();
        let mut later = Vec::new();
        let mut edit = Vec::new();
        for _ in 0..5 {
            let folder = copy_of(&source, &[registration, body]);
            let started = Instant::now();
            let mut host = DiagramHost::with_settings(&vendor(), &settings);
            let tab = host.open(&folder.path().join(registration), folder.path()).unwrap();
            first.push(started.elapsed());
            let opened_body = tab.opened.body_path.clone();
            drop(tab);
            host.workspace(folder.path()).close(&opened_body);
            let started = Instant::now();
            let tab = host.open(&folder.path().join(registration), folder.path()).unwrap();
            later.push(started.elapsed());
            drop(tab);

            let mut harness = canvas(described, &source, registration, body);
            harness.settle();
            let started = Instant::now();
            let (host, tab, root) = (&mut harness.host, &mut harness.tab, &harness.root);
            tab.run_action(
                host.workspace(root),
                ActionTarget::Canvas { x: 300.0, y: -200.0 },
                "causal-loop.add-variable",
            );
            harness.tab.changed();
            harness.frame(Vec::new());
            edit.push(started.elapsed());
        }
        let median = |times: &mut Vec<std::time::Duration>| {
            times.sort();
            times[times.len() / 2].as_secs_f64() * 1000.0
        };
        println!(
            "{}: first opening {:.1} ms, later opening {:.1} ms, an edit to its drawing {:.1} ms",
            if described { "described" } else { "original" },
            median(&mut first),
            median(&mut later),
            median(&mut edit)
        );
    }
}
