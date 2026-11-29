//! The functional decomposition graph description against its case, recorded from the module (etalii.adp spec 035,
//! T132): the elements drawn at the sizes their attributes keep, a new element written with its type (FBL 0.8
//! `constant`), a connect gesture known by its wire id, a drag by a distance counted from an element's centre (ATD
//! §2.3 `moves`), a new comment written as a literal block, and a removed entry that leaves the comment above it (FBL
//! 0.28), apart from the differences listed here by name. `ETALII_ADP` runs it on another clone.

mod listed;

/// The differences of the case, by case.
const LISTED: &[(&str, &[&str])] = &[(
    "field-service",
    &[
        // At steps 11, 13, 14 and 15 the case records the recorder's note that the standalone host generated no id,
        // not a refusal of the tool's: the description makes two of those connections and refuses the other two in
        // its own words.
        "11:refused",
        "13:refused",
        "14:refused",
        "15:refused",
    ],
)];

#[test]
fn the_functional_decomposition_case_passes_but_for_what_is_listed() {
    let found = listed::differences(
        &listed::definitions("diagrams").join("functional-decomposition-graph.atd"),
        1,
    );
    listed::assert_listed(&found, LISTED);
}

/// SC-005: a name taken off the list fails the test above, and so does a difference not listed.
#[test]
fn its_list_is_held_both_ways() {
    listed::held_both_ways(LISTED, "field-service");
}
