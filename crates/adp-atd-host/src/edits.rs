//! One request applied to a document (`contracts/described-tool.md`, Edits): what the session of the desktop canvas
//! does for the same gesture, answered as the frame's `EditOutcome`.

use std::cell::RefCell;
use std::collections::HashSet;

use adp_context::Prompt;
use adp_diagram::document::EditedFile;
use adp_diagram::{ActionOutcome, ActionTarget};
use adp_disl::IdSource;
use adp_disl::behavior::ids;
use serde_json::{Value as Json, json};

use adp_scene::{Point, Rect};

use crate::scene::{self, Drawn};
use crate::{Reading, error};

/// Ids for what a gesture creates where the specification's own strategy cannot be minted without the model: the
/// type's name and the first number no element has yet, as the desktop canvas hands them out.
struct FreshIds {
    taken: HashSet<String>,
    issued: RefCell<HashSet<String>>,
}

impl IdSource for FreshIds {
    fn next(&self, type_name: &str) -> Result<String, String> {
        let stem: String = type_name
            .chars()
            .enumerate()
            .flat_map(|(i, c)| {
                let lower = c.to_lowercase().collect::<Vec<_>>();
                if c.is_uppercase() && i > 0 {
                    std::iter::once('-').chain(lower).collect::<Vec<_>>()
                } else {
                    lower
                }
            })
            .collect();
        let mut issued = self.issued.borrow_mut();
        let id = (1..)
            .map(|n| format!("{stem}-{n}"))
            .find(|id| !self.taken.contains(id) && !issued.contains(id))
            .expect("some number is free");
        issued.insert(id.clone());
        Ok(id)
    }
}

fn ids_of(reading: &Reading) -> Box<dyn IdSource> {
    let document = reading.workspace.documents().get(&reading.body_path);
    let minted = document.and_then(|d| ids::of(d.tool().definition.specification()).ok());
    match minted {
        Some(uuids) => Box::new(uuids),
        None => Box::new(FreshIds {
            taken: document
                .map(|d| d.model().diagram.elements().iter().map(|e| e.id()).collect())
                .unwrap_or_default(),
            issued: RefCell::default(),
        }),
    }
}

fn node_ids(reading: &Reading) -> HashSet<String> {
    reading
        .workspace
        .documents()
        .get(&reading.body_path)
        .map(|d| d.model().diagram.nodes().iter().map(|n| n.id()).collect())
        .unwrap_or_default()
}

fn refused(sentence: impl Into<String>) -> Json {
    json!({ "kind": "refused", "sentence": sentence.into() })
}

/// The first value of a request's `params`, and its name: the answer to the one question an action asks.
fn answer_of(request: &Json) -> Option<&str> {
    request["params"].as_object()?.values().next()?.as_str()
}

pub(crate) fn run(reading: &mut Reading, request: &Json, confirmed: bool) -> Json {
    let before = node_ids(reading);
    reading.workspace.take_executed();
    let result = match request["kind"].as_str() {
        Some("action") => return action(reading, request, confirmed, &before),
        Some("setField") => set_field(reading, request),
        Some("move") => placed(reading, request, moved),
        Some("rename") => placed(reading, request, renamed),
        Some("connect") => placed(reading, request, connected),
        Some("drop") => return dropped(reading, request, confirmed, &before),
        Some(other) => return error(format!("A request of the kind '{other}' is not known.")),
        None => return error("The request has no kind."),
    };
    match result {
        Ok(()) => applied(reading, &before),
        Err(sentence) => refused(sentence),
    }
}

fn set_field(reading: &mut Reading, request: &Json) -> Result<(), String> {
    let field = request["field"].as_str().unwrap_or_default();
    let value = request["value"].as_str().unwrap_or_default();
    let id = request["id"].as_str().filter(|id| !id.is_empty());
    // A row that is shown and not edited says why, to a request that tries all the same.
    let documents = reading.workspace.documents();
    let rows = match id {
        Some(id) => reading.session.properties(documents, &[id]),
        None => reading.session.diagram_properties(documents),
    };
    if let Some(row) = rows.iter().find(|row| row.id == field)
        && !row.read_only_reason.is_empty()
    {
        return Err(row.read_only_reason.clone());
    }
    match id {
        Some(id) => reading
            .session
            .set_property(&mut reading.workspace, &[id], field, value),
        None => reading
            .session
            .set_diagram_property(&mut reading.workspace, field, value),
    }
}

/// A gesture that reads where things are drawn: made on the document as it is drawn now.
fn placed(
    reading: &mut Reading,
    request: &Json,
    gesture: fn(&mut Reading, &Drawn, &Json) -> Result<(), String>,
) -> Result<(), String> {
    let drawn = scene::draw(reading, &Json::Null)?;
    gesture(reading, &drawn, request)
}

/// An element dropped with its top-left corner at a point of the canvas: where its notation keeps its place, in
/// the units it keeps it in.
fn moved(reading: &mut Reading, drawn: &Drawn, request: &Json) -> Result<(), String> {
    let id = request["id"].as_str().unwrap_or_default();
    let rect = drawn.placed.rects.get(id).ok_or("There is no such element to move.")?;
    let mapping = drawn.placed.mappings.get(id).copied().unwrap_or_default();
    let (x, y) = (
        request["x"].as_f64().unwrap_or(rect.x),
        request["y"].as_f64().unwrap_or(rect.y),
    );
    let (x, y) = mapping.to_domain(Rect::new(x, y, rect.width, rect.height));
    reading
        .session
        .move_elements(&mut reading.workspace, &[(id.to_owned(), x, y)])
}

/// Text edited in place: the first label the element draws.
fn renamed(reading: &mut Reading, drawn: &Drawn, request: &Json) -> Result<(), String> {
    let id = request["id"].as_str().unwrap_or_default();
    // A node's label by its id, as the scene draws it; a relation's first, as its notation names it.
    let of_relation = || {
        let type_name = reading
            .session
            .delivered()
            .iter()
            .find(|e| e.id == id && e.kind == adp_diagram::ElementKind::Relation)?
            .element_type
            .clone();
        let labels = drawn
            .definition
            .specification
            .root()
            .get("notation")?
            .get("edges")?
            .get(&type_name)?
            .get("labels")?;
        let first = labels.as_array()?.first()?;
        Some(first.get("id").and_then(Json::as_str).unwrap_or("label").to_owned())
    };
    let label = drawn
        .first_label(id)
        .or_else(of_relation)
        .ok_or("This has no label to rename here.")?;
    let text = request["text"].as_str().unwrap_or_default();
    reading.session.edit_label(&mut reading.workspace, id, &label, text)
}

/// A relation drawn from one element to another, or let go over the empty canvas: the first relation type the two
/// admit, as the desktop canvas chooses it. The element the line was drawn out of is the relation's source, or its
/// target where the edge's `connect.from` maps the anchor it was drawn out of to that end (DISL section 6.10).
fn connected(reading: &mut Reading, drawn: &Drawn, request: &Json) -> Result<(), String> {
    let pressed = request["from"].as_str().unwrap_or_default();
    let released = request["to"].as_str().filter(|to| !to.is_empty());
    let anchor = request["fromAnchor"].as_str();
    let documents = reading.workspace.documents();
    // Whether a line of `relation` drawn out of the anchor starts at the relation's target.
    let from_target = |relation: &str| {
        let edge = drawn
            .definition
            .specification
            .root()
            .get("notation")?
            .get("edges")?
            .get(relation)?;
        Some(edge.get("connect")?.get("from")?.get(anchor?)?.as_str()? == "target")
    };
    let ids = ids_of(reading);
    match released {
        Some(released) => {
            // The types that run from the pressed element to the released one, then those that run the other way
            // and are drawn out of an anchor that says so.
            let forward = reading
                .session
                .relation_types_between(documents, pressed, Some(released))
                .into_iter()
                .filter(|t| from_target(t) != Some(true))
                .map(|t| (t, false));
            let backward = reading
                .session
                .relation_types_between(documents, released, Some(pressed))
                .into_iter()
                .filter(|t| from_target(t) == Some(true))
                .map(|t| (t, true));
            let (relation, turned) = backward
                .chain(forward)
                .find(|(t, _)| {
                    released != pressed
                        || drawn
                            .definition
                            .relation_type(t)
                            .is_some_and(|r| r.endpoints.allow_self)
                })
                .ok_or("Nothing in this diagram connects these two.")?;
            let (source, target) = if turned {
                (released, pressed)
            } else {
                (pressed, released)
            };
            reading
                .session
                .connect(&mut reading.workspace, &relation, source, target, ids.as_ref())
        }
        None => {
            // Only a relation that declares the release on empty canvas meaningful makes its other end there.
            let relation = reading
                .session
                .relation_types_between(documents, pressed, None)
                .into_iter()
                .find(|t| drawn.definition.relation_type(t).is_some_and(|r| r.empty_release))
                .ok_or("Nothing in this diagram is drawn to an empty place.")?;
            let new_end = if from_target(&relation) == Some(true) {
                "source"
            } else {
                "target"
            };
            // A described tool's operations read the point of the canvas itself.
            let at = Point::new(
                request["toPoint"]["x"].as_f64().unwrap_or(0.0),
                request["toPoint"]["y"].as_f64().unwrap_or(0.0),
            );
            reading.session.connect_to_new_end(
                &mut reading.workspace,
                &relation,
                pressed,
                new_end,
                at.x,
                at.y,
                ids.as_ref(),
            )
        }
    }
}

/// A toolbox entry dropped at a point: one that runs an operation runs it on the node it lands on, else on the
/// first selected one, as that node's menu runs it; one that makes an element makes it at the point.
fn dropped(reading: &mut Reading, request: &Json, confirmed: bool, before: &HashSet<String>) -> Json {
    let drawn = match scene::draw(reading, &Json::Null) {
        Ok(drawn) => drawn,
        Err(reason) => return refused(reason),
    };
    let entry = request["entry"].as_str().unwrap_or_default();
    let at = Point::new(
        request["x"].as_f64().unwrap_or(0.0),
        request["y"].as_f64().unwrap_or(0.0),
    );
    if let Some(operation) = reading.session.tool_operation(reading.workspace.documents(), entry) {
        let landed = drawn.node_at(at).or_else(|| {
            request["selected"]
                .as_array()
                .and_then(|s| s.first())
                .and_then(Json::as_str)
                .map(str::to_owned)
        });
        let Some(element) = landed else {
            return refused("Drop this on the element it is for.");
        };
        // The entry of the element's menu that runs the tool's operation, asked and answered as any action is.
        let target = ActionTarget::Element(element.clone());
        let menu = reading.session.actions(reading.workspace.documents(), &target);
        let offered = reading
            .session
            .toolbox(reading.workspace.documents())
            .into_iter()
            .find(|item| item.id == entry)
            .map(|item| item.drop_action_id)
            .filter(|action| !action.is_empty());
        let _ = (operation, menu);
        let Some(action_id) = offered else {
            return refused("This cannot be dropped on an element.");
        };
        let mut as_action = request.clone();
        as_action["action"] = json!(action_id);
        as_action["id"] = json!(element);
        return action(reading, &as_action, confirmed, before);
    }
    // A described tool's operations read the point of the canvas itself.
    let ids = ids_of(reading);
    match reading
        .session
        .drop_tool(&mut reading.workspace, entry, at.x, at.y, ids.as_ref())
    {
        Ok(()) => applied(reading, before),
        Err(sentence) => refused(sentence),
    }
}

fn action(reading: &mut Reading, request: &Json, confirmed: bool, before: &HashSet<String>) -> Json {
    let Some(action_id) = request["action"].as_str() else {
        return error("The request names no action.");
    };
    let target = match request["id"].as_str().filter(|id| !id.is_empty()) {
        Some(id) => ActionTarget::Element(id.to_owned()),
        None => ActionTarget::Canvas {
            x: request["x"].as_f64().unwrap_or(0.0),
            y: request["y"].as_f64().unwrap_or(0.0),
        },
    };
    // An entry that edits a label asks its text in place over the element, and is then made as a rename.
    if answer_of(request).is_none()
        && let ActionTarget::Element(id) = &target
        && reading
            .session
            .edits_label(reading.workspace.documents(), &target, action_id)
    {
        return json!({ "kind": "editInPlace", "id": id, "multiline": false });
    }
    let ids = ids_of(reading);
    let outcome = reading
        .session
        .execute(&mut reading.workspace, &target, action_id, ids.as_ref());
    let outcome = match outcome {
        ActionOutcome::Prompt(prompt) => {
            // The same request made again with its answer: the question is asked anew here, and answered at once.
            let answer = match &prompt {
                Prompt::Confirm { .. } if confirmed => Some(String::new()),
                Prompt::Confirm { .. } => None,
                Prompt::Closed { .. } => None,
                _ => answer_of(request).map(str::to_owned),
            };
            match answer {
                Some(answer) => {
                    reading
                        .session
                        .answer_with_ids(&mut reading.workspace, &target, action_id, &answer, ids.as_ref())
                }
                None => return asked(&prompt, &target),
            }
        }
        other => other,
    };
    match outcome {
        ActionOutcome::Done => applied(reading, before),
        ActionOutcome::Refused(sentence) => refused(sentence),
        ActionOutcome::Open { path, element_id } => {
            let mut open = json!({ "kind": "openLinked", "path": path.to_string_lossy() });
            if let Some(element) = element_id {
                open["select"] = json!(element);
            }
            open
        }
        ActionOutcome::Prompt(prompt) => asked(&prompt, &target),
    }
}

/// A question as the frame asks it: a confirmation, or the one value an operation asks for.
fn asked(prompt: &Prompt, target: &ActionTarget) -> Json {
    let _ = target;
    match prompt {
        Prompt::Confirm {
            title,
            message,
            confirm_label,
            danger,
            ..
        } => json!({
            "kind": "confirm", "title": title, "message": message, "confirmLabel": confirm_label, "danger": danger,
        }),
        Prompt::Input {
            title,
            icon,
            label,
            initial_value,
            confirm_label,
        } => {
            let mut ask = json!({
                "kind": "ask", "title": title, "confirmLabel": confirm_label,
                "fields": [{ "param": "value", "label": label, "initial": initial_value }],
            });
            if !icon.is_empty() {
                ask["icon"] = json!(icon);
            }
            ask
        }
        Prompt::Choice {
            title,
            icon,
            confirm_label,
            ..
        }
        | Prompt::File {
            title,
            icon,
            confirm_label,
            ..
        } => {
            let mut ask = json!({
                "kind": "ask", "title": title, "confirmLabel": confirm_label,
                "fields": [{ "param": "value", "label": title, "initial": "" }],
            });
            if !icon.is_empty() {
                ask["icon"] = json!(icon);
            }
            ask
        }
        Prompt::Closed { message } => refused(message.clone()),
    }
}

/// What the edits just executed changed, as an applied outcome: the body's splices as ranges of the text the
/// request was made on, the registration's new text where it changed, and the one node the edit added, to select.
fn applied(reading: &mut Reading, before: &HashSet<String>) -> Json {
    let executed = reading.workspace.take_executed();
    let Some(document) = reading.workspace.documents().get(&reading.body_path) else {
        return error("The document is no longer open.");
    };
    let after = document.body_bytes();
    // One step's splices are ranges of the text as it was: they are the frame's as they are. Several steps each
    // start from what the one before left, so together they are given as the one range they change.
    let body_steps: Vec<&adp_diagram::document::EditStep> = executed
        .iter()
        .flat_map(|edit| &edit.steps)
        .filter(|step| step.file == EditedFile::Body)
        .collect();
    let splices: Vec<Json> = match body_steps.as_slice() {
        [] => changed_range(reading.text.as_bytes(), after).into_iter().collect(),
        steps => composed(reading.text.len(), steps),
    };
    let mut outcome = json!({ "kind": "applied", "splices": splices });
    let registration = document
        .registration_bytes()
        .map(|b| String::from_utf8_lossy(b).into_owned());
    if registration != reading.registration {
        outcome["registration"] = match registration {
            Some(text) => json!(text),
            None => Json::Null,
        };
    }
    let added: Vec<String> = node_ids(reading)
        .into_iter()
        .filter(|id| !before.contains(id))
        .collect();
    if let [one] = added.as_slice() {
        outcome["select"] = json!(one);
    }
    outcome
}

/// A stretch of a text as its steps leave it: bytes of the text as it was, or text a step put in.
enum Piece {
    Kept { start: usize, end: usize },
    Put(String),
}

impl Piece {
    fn len(&self) -> usize {
        match self {
            Piece::Kept { start, end } => end - start,
            Piece::Put(text) => text.len(),
        }
    }

    /// The piece cut at `at` bytes into it.
    fn cut(self, at: usize) -> (Piece, Piece) {
        match self {
            Piece::Kept { start, end } => (
                Piece::Kept { start, end: start + at },
                Piece::Kept { start: start + at, end },
            ),
            Piece::Put(text) => {
                let (head, tail) = text.split_at(at);
                (Piece::Put(head.to_owned()), Piece::Put(tail.to_owned()))
            }
        }
    }
}

/// The splices of several steps as splices of the text as it was before the first: each step's splices are ranges
/// of what the step before left, so the text is followed as pieces of the original and of what was put in, and
/// what lies between two kept stretches is one splice.
fn composed(length: usize, steps: &[&adp_diagram::document::EditStep]) -> Vec<Json> {
    let mut pieces = vec![Piece::Kept { start: 0, end: length }];
    for step in steps {
        // From the last to the first, so that a splice does not move the ranges of those before it.
        let mut splices: Vec<_> = step.splices.iter().collect();
        splices.sort_by_key(|s| std::cmp::Reverse(s.start));
        for splice in splices {
            let mut next = Vec::with_capacity(pieces.len() + 2);
            let mut at = 0;
            let mut put = false;
            for piece in pieces {
                let (from, to) = (at, at + piece.len());
                at = to;
                if to <= splice.start || from >= splice.end {
                    // Wholly outside the range; the new text goes in before the first piece at or after its start.
                    if !put && from >= splice.start {
                        next.push(Piece::Put(splice.text.clone()));
                        put = true;
                    }
                    next.push(piece);
                    continue;
                }
                let head = splice.start.saturating_sub(from);
                let tail = to.saturating_sub(splice.end);
                let (before, rest) = piece.cut(head);
                if before.len() > 0 {
                    next.push(before);
                }
                if !put {
                    next.push(Piece::Put(splice.text.clone()));
                    put = true;
                }
                let kept = rest.len() - tail;
                let (_, after) = rest.cut(kept);
                if after.len() > 0 {
                    next.push(after);
                }
            }
            if !put {
                next.push(Piece::Put(splice.text.clone()));
            }
            pieces = next;
        }
    }
    // What lies between two kept stretches, and what was put there, is one splice of the original.
    let mut splices = Vec::new();
    let mut origin = 0;
    let mut text = String::new();
    let flush = |from: usize, to: usize, text: &mut String, splices: &mut Vec<Json>| {
        if to > from || !text.is_empty() {
            splices.push(json!({ "offset": from, "length": to - from, "text": std::mem::take(text) }));
        }
    };
    for piece in &pieces {
        match piece {
            Piece::Kept { start, end } => {
                if end > start {
                    flush(origin, *start, &mut text, &mut splices);
                    origin = *end;
                }
            }
            Piece::Put(put) => text.push_str(put),
        }
    }
    flush(origin, length, &mut text, &mut splices);
    splices
}

/// The one range in which `before` and `after` differ, as a splice of `before`, on character boundaries; none when
/// they are the same.
fn changed_range(before: &[u8], after: &[u8]) -> Option<Json> {
    if before == after {
        return None;
    }
    let boundary = |bytes: &[u8], at: usize| at == bytes.len() || (bytes[at] & 0xC0) != 0x80;
    let mut start = before.iter().zip(after).take_while(|(a, b)| a == b).count();
    while !boundary(before, start) {
        start -= 1;
    }
    let mut tail = before[start..]
        .iter()
        .rev()
        .zip(after[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while !boundary(before, before.len() - tail) {
        tail -= 1;
    }
    Some(json!({
        "offset": start,
        "length": before.len() - tail - start,
        "text": String::from_utf8_lossy(&after[start..after.len() - tail]),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_that_changed_in_one_place_is_one_splice_on_character_boundaries() {
        let range = changed_range("aé b".as_bytes(), "aè b".as_bytes()).unwrap();
        assert_eq!(range, json!({ "offset": 1, "length": 2, "text": "è" }));
        assert!(changed_range(b"same", b"same").is_none());
    }
}
