//! What the native crate answers to the calls of `tests/calls.json`, over the causal loop diagram's delivered
//! description and its reference example, as a JSON array on standard output: what the WebAssembly export is held
//! to (`crates/adp-atd-lsp/tests/wasm/host.mjs`; etalii.adp spec 095, T010).
//!
//!     cargo run -p adp-atd-host --example answers -- <the repository's root>

use std::fs;
use std::path::Path;

use adp_atd_host::Host;
use serde_json::{Value as Json, json};

fn main() {
    let root = std::env::args().nth(1).expect("the repository's root");
    let root = Path::new(&root);
    let read = |path: &str| fs::read_to_string(root.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
    let definitions = "vendor/etalii.adp/definitions/diagrams";
    let mut files = serde_json::Map::new();
    for name in [
        "causal-loop-diagram.atd",
        "causal-loop-diagram.cld.atd",
        "causal-loop-diagram.notation.atd",
    ] {
        files.insert(name.to_owned(), json!(read(&format!("{definitions}/{name}"))));
    }
    let example = "parity/fixtures/systems/causal-loop-diagram/reference";
    let source = json!({
        "fileName": "reference.cld",
        "text": read(&format!("{example}/reference.cld")),
        "registration": read(&format!("{example}/reference.adp")),
    });
    let mut host = Host::default();
    let loaded = host.call("load", &json!([{ "root": "causal-loop-diagram.atd", "files": files }]));
    let tool = loaded["tool"]["handle"].clone();
    let calls: Json = serde_json::from_str(&read("crates/adp-atd-host/tests/calls.json")).expect("the calls");
    let mut answers = vec![loaded];
    for call in calls.as_array().expect("a list of calls") {
        let arguments: Vec<Json> = call["arguments"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|argument| match argument.as_str() {
                Some("$tool") => tool.clone(),
                Some("$source") => source.clone(),
                _ => argument.clone(),
            })
            .collect();
        answers.push(host.call(call["method"].as_str().unwrap_or_default(), &Json::Array(arguments)));
    }
    println!("{}", Json::Array(answers));
}
