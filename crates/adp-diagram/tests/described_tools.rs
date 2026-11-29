//! Two tools for one tool type (etalii.adp spec 094, T001 and T002): a described tool held beside the original for an
//! origin, given for an origin switched to it and not otherwise; a tool already given stays what it was when the
//! switch changes; and a described tool that cannot be built gives the original with the reason.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use adp_core::Catalogue;
use adp_diagram::tool::{DiagramTool, DiagramTools};
use adp_disl::DislPluginFunctions;

const ORIGIN: &str = "systems/causal-loop-diagram";
const OTHER: &str = "generic/timeline";

fn catalogue() -> Catalogue {
    Catalogue::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor"))
}

/// A stand-in for a tool built from a description: the same tool type loaded apart, so it is another tool.
fn stand_in() -> Result<Rc<DiagramTool>, String> {
    let catalogue = catalogue();
    let tool_type = catalogue.by_origin(ORIGIN).ok_or("no such tool type")?;
    DiagramTool::load(tool_type, &DislPluginFunctions::none()).map(Rc::new)
}

fn tools() -> DiagramTools {
    DiagramTools::new(catalogue(), |_| DislPluginFunctions::none()).with_described(ORIGIN, stand_in)
}

#[test]
fn the_original_is_given_until_the_origin_is_switched() {
    let mut tools = tools();
    let original = tools.get(ORIGIN).unwrap();
    assert!(!tools.is_described(&original));
    assert!(tools.has_described(ORIGIN) && !tools.is_switched(ORIGIN));

    tools.switch(ORIGIN, true);
    let described = tools.get(ORIGIN).unwrap();

    assert!(tools.is_described(&described));
    assert!(!Rc::ptr_eq(&original, &described));
    // The one given before is what it was, and is given again when the switch goes back.
    assert!(!tools.is_described(&original));
    tools.switch(ORIGIN, false);
    assert!(Rc::ptr_eq(&original, &tools.get(ORIGIN).unwrap()));
    // And the described one is built once.
    tools.switch(ORIGIN, true);
    assert!(Rc::ptr_eq(&described, &tools.get(ORIGIN).unwrap()));
}

#[test]
fn a_switch_is_of_its_own_origin_only() {
    let mut tools = tools();
    let before = tools.get(OTHER).unwrap();
    tools.switch(ORIGIN, true);
    // An origin without a described tool cannot be switched.
    tools.switch(OTHER, true);
    assert!(!tools.is_switched(OTHER));
    let after = tools.get(OTHER).unwrap();
    assert!(Rc::ptr_eq(&before, &after) && !tools.is_described(&after));
}

#[test]
fn a_described_tool_that_cannot_be_built_gives_the_original_and_says_why() {
    let asked = Rc::new(Cell::new(0));
    let counted = Rc::clone(&asked);
    let mut tools = DiagramTools::new(catalogue(), |_| DislPluginFunctions::none()).with_described(ORIGIN, move || {
        counted.set(counted.get() + 1);
        Err("The description does not check.".to_owned())
    });
    tools.switch(ORIGIN, true);

    let given = tools.get(ORIGIN).unwrap();
    let again = tools.get(ORIGIN).unwrap();

    assert!(!tools.is_described(&given) && Rc::ptr_eq(&given, &again));
    assert_eq!(tools.fell_back(ORIGIN), Some("The description does not check."));
    assert_eq!(asked.get(), 1, "the loader is asked once");
    // With the switch off nothing fell back.
    tools.switch(ORIGIN, false);
    assert_eq!(tools.fell_back(ORIGIN), None);
}
