//! The capabilities each tool of the Visual Studio Code host requires of its description's runtime, against what
//! this crate provides by itself (etalii.adp spec 095, T009, research R4): a tool whose description loads with
//! nothing missing can be offered as its Definition version by a host that ships this crate alone.

use std::fs;
use std::path::Path;

use adp_atd_host::Host;
use serde_json::{Value as Json, json};

/// The twelve tools of the Visual Studio Code host, by the folder and the name of their description.
const TOOLS: &[(&str, &str)] = &[
    ("diagrams", "agent-activity-diagram"),
    ("diagrams", "agent-behavior-modelling"),
    ("diagrams", "causal-loop-diagram"),
    ("diagrams", "dependency-graph"),
    ("diagrams", "gartner-hype-cycle-graph"),
    ("designers", "hierarchical-requirement"),
    ("designers", "knowledge"),
    ("diagrams", "mindmap"),
    ("diagrams", "openslo-slo"),
    ("designers", "post-incident-review"),
    ("diagrams", "timeline"),
    ("diagrams", "value-stream-map"),
];

/// The tools whose description does not load whole here, each with words of what loading it says: what is missing,
/// or why it does not load. Every other tool loads with nothing missing. A change of this list is a change of what
/// a host can offer.
const NOT_WHOLE: &[(&str, &str)] = &[
    // The description's notation calls a function of DISL 0.9 the desktop host's evaluator does not have: no
    // desktop tool has needed it.
    ("value-stream-map", "The function 'formatDuration' is not supported"),
];

/// A description's files as a host is delivered with them: the root, its parts, and the files of the folder of its
/// name, by their names relative to the root's folder.
fn files_of(kind: &str, name: &str) -> Json {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../vendor/etalii.adp/definitions")
        .join(kind);
    let mut files = serde_json::Map::new();
    for entry in fs::read_dir(&folder).unwrap() {
        let path = entry.unwrap().path();
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        let part = file == format!("{name}.atd") || (file.starts_with(&format!("{name}.")) && file.ends_with(".atd"));
        if path.is_file() && part {
            files.insert(file, json!(fs::read_to_string(&path).unwrap()));
        }
    }
    let beside = folder.join(name);
    if beside.is_dir() {
        for entry in fs::read_dir(&beside).unwrap() {
            let path = entry.unwrap().path();
            if let (true, Ok(text)) = (path.is_file(), fs::read_to_string(&path)) {
                files.insert(
                    format!("{name}/{}", path.file_name().unwrap().to_string_lossy()),
                    json!(text),
                );
            }
        }
    }
    json!({ "root": format!("{name}.atd"), "files": files })
}

#[test]
fn every_tool_of_the_visual_studio_code_host_loads_with_what_this_crate_provides() {
    let mut host = Host::default();
    let mut found = Vec::new();
    for (kind, name) in TOOLS {
        let answer = host.load(&files_of(kind, name));
        let said = match answer["error"].as_str() {
            Some(error) => Some(error.to_owned()),
            None => {
                let missing: Vec<&str> = answer["tool"]["missing"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Json::as_str)
                    .collect();
                (!missing.is_empty()).then(|| missing.join("; "))
            }
        };
        if let Some(said) = said {
            found.push((*name, said));
        }
    }
    let names = |list: &[(&str, String)]| list.iter().map(|(name, _)| name.to_string()).collect::<Vec<_>>();
    let listed: Vec<(&str, String)> = NOT_WHOLE
        .iter()
        .map(|(name, said)| (*name, (*said).to_owned()))
        .collect();
    assert_eq!(
        names(&found),
        names(&listed),
        "the tools that do not load whole: {found:?}"
    );
    for ((name, said), (_, words)) in found.iter().zip(&listed) {
        assert!(said.contains(words.as_str()), "{name}: {said}");
    }
}
