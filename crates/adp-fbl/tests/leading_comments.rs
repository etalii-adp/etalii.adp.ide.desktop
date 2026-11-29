//! *(FBL 0.28)* Whether the comment lines directly above a removed entry go with it (FBL section 6.2,
//! `remove.leadingComments`): they go by default, as the entry's line span has them, and stay with `keep`, as a line
//! splicer that knows no comments leaves them. And a one-line string of style `literal` written as a block (FBL
//! section 6.3). The supply chain binding of the specification's examples.

use std::path::Path;
use std::rc::Rc;

use adp_cel::{Map, Value};
use adp_fbl::documents;
use adp_fbl::{FblOptions, ModelChange, OpenBody, PlanResult};

const BODY: &str = "supply-chain: 1\r\ngroups: []\r\nnodes:\r\n  - id: mine\r\n    type: source\r\n    name: Mine\r\n  # The plants.\r\n  - id: mill\r\n    type: transform\r\n    name: Mill\r\n  - id: plant\r\n    type: transform\r\n    name: Plant\r\nflows: []\r\n";

fn body(change: impl Fn(&mut serde_json::Value)) -> OpenBody {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/etalii.adp/specifications/fbl/supply-chain.fbl");
    let mut json: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    for rule in json["bindings"]["supply"]["elements"].as_array_mut().unwrap() {
        change(rule);
    }
    let (problems, document) = documents::load(json.to_string().as_bytes());
    let document = document.unwrap_or_else(|| panic!("{problems:?}"));
    let binding = document.binding("supply").unwrap().clone();
    OpenBody::open(
        BODY.as_bytes().to_vec(),
        Rc::new(binding),
        Rc::new(FblOptions::default()),
    )
}

fn text(body: &OpenBody) -> String {
    String::from_utf8(body.bytes().to_vec()).unwrap()
}

fn remove_mill(body: &mut OpenBody) {
    let planned = body.change(&ModelChange::Remove { id: "mill".into() });
    assert!(matches!(planned, PlanResult::Planned(_)), "{planned:?}");
}

const MILL: &str = "  - id: mill\r\n    type: transform\r\n    name: Mill\r\n";

#[test]
fn the_comment_above_a_removed_entry_goes_with_it_by_default() {
    let mut body = body(|_| {});
    remove_mill(&mut body);
    assert_eq!(BODY.replace(&format!("  # The plants.\r\n{MILL}"), ""), text(&body));
}

#[test]
fn it_stays_with_leading_comments_keep() {
    let mut body = body(|rule| {
        if rule.get("remove").is_some() {
            rule["remove"]["leadingComments"] = serde_json::json!("keep");
        }
    });
    remove_mill(&mut body);
    assert_eq!(BODY.replace(MILL, ""), text(&body));
}

#[test]
fn a_one_line_string_of_style_literal_is_written_as_a_block() {
    let mut body = body(|rule| {
        if let Some(description) = rule["attributes"].get_mut("description") {
            description["style"] = serde_json::json!("literal");
        }
    });
    let mut attributes = Map::default();
    attributes.insert("description".to_owned(), Value::from("Copper."));
    let planned = body.change(&ModelChange::Set {
        id: "mine".into(),
        attributes,
    });
    assert!(matches!(planned, PlanResult::Planned(_)), "{planned:?}");
    assert!(
        text(&body).contains("    description: |-\r\n      Copper.\r\n"),
        "{}",
        text(&body)
    );
}
