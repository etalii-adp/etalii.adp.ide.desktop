//! The open diagram documents of a project, every edit of them as a command on the project's history, and a body
//! changed on disk reconciled with them (etalii.adp spec 030, FR-016, FR-023, FR-031 to FR-033; data-model.md,
//! Document, Command and History, Splice, Registration).
//!
//! Ported from what the standalone host's modules shared at `8b6ccfc`: the document store each module registered
//! (`LifecycleDocumentStore`, one document per path, shared by every view of it), the body read and written through
//! an FBL binding (`DependencyGraphBody`, `TimelineBody`), `EtAlii.Adp.Diagram.Modules/FblBodyEdits.cs`, the
//! registration's layout command (`SetRegistrationLayoutCommand`), and the history's restore command that undid an
//! edit by putting the text back.
//!
//! Every write is a model change the FBL library plans as splices, in the body's own conventions, so a body keeps
//! its comments, unknown keys and blank lines because no splice touches them; an authored position is an edit of the
//! registration, never of a body another tool owns (FR-033). An edit is planned once, where the gesture happens,
//! against a copy of the document, change after change as one transaction; the [`DocumentEdit`] that results
//! carries the splices of each step, so applying it again on redo writes exactly the same bytes, and its inverse is
//! the splices that put the replaced bytes back. A step is applied only to the bytes it was planned against: on any
//! other it is refused with FBL section 7.2's sentence and nothing is written. Several elements changed by one
//! gesture are one edit, so one undo.

use std::any::Any;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adp_cel::Value;
use adp_disl::behavior::write;
use adp_disl::model::{builder, natural_ids};
use adp_disl::{DislChange, DislDiagram, DislElement, DislModel};
use adp_documents::SelfWriteGuard;
use adp_fbl::history::{DRIFT_UNDO, apply_in_order, inverse};
use adp_fbl::model::{SourceLocation, codes};
use adp_fbl::plugins::{FolderBody, PluginBody};
use adp_fbl::registration::document::DocumentFiles;
use adp_fbl::registration::legacy_sidecar::LegacySidecar;
use adp_fbl::{
    FblModel, FblOptions, Finding, FindingSeverity, ModelChange, OpenBody, OpenDocument, OpenRegistration, PlanResult,
    RegistrationDocument, Splice,
};
use adp_history::{Applied, Command, Refusal};

use crate::change_handler::same_path;
use crate::element::{DiagramElement, ElementKind};
use crate::memo::RecentBodies;
use crate::sizing::{Extent, Length, SizeSource, SizeSources};
use crate::tool::DiagramTool;

/// The refusal of a position for a diagram opened without a registration, as the standalone host words it.
pub const NO_REGISTRATION: &str = "This diagram was opened without a registration, so there is nowhere to store a position. Register the file to arrange it.";

/// The refusal of an edit to a diagram that is not open.
pub const NOT_OPEN: &str = "The diagram is not open.";

/// Which file of a document a step of an edit writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditedFile {
    Body,
    Registration,
    /// The legacy layout beside the body (FBL section 8.7), while the registration has no `layout:` block.
    LegacyLayout,
    /// The legacy identities beside the body (FBL 0.12 section 8.7), while the registration has no `identities:` block.
    LegacyIdentities,
}

/// The length and hash of the bytes a step was planned against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fingerprint {
    length: usize,
    hash: u64,
}

impl Fingerprint {
    fn of(bytes: &[u8]) -> Self {
        let mut hasher = DefaultHasher::new();
        bytes.hash(&mut hasher);
        Fingerprint {
            length: bytes.len(),
            hash: hasher.finish(),
        }
    }
}

/// One step of an edit: the splices of one model change, in body order, offsets into the file before the step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditStep {
    pub file: EditedFile,
    pub splices: Vec<Splice>,
    before: Fingerprint,
}

/// One edit of one document, as one entry of the project's history: its steps in the order they apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentEdit {
    pub label: String,
    pub body_path: PathBuf,
    pub steps: Vec<EditStep>,
}

impl DocumentEdit {
    /// Whether the edit writes nothing: a change to what a document already holds.
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// Whether any step writes `file`.
    pub fn writes(&self, file: EditedFile) -> bool {
        self.steps.iter().any(|s| s.file == file)
    }
}

impl Command<DiagramDocuments> for DocumentEdit {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn apply(&self, documents: &mut DiagramDocuments) -> Result<Applied<DiagramDocuments>, Refusal> {
        documents.apply(self).map(Applied::undoable)
    }
}

/// One change of a transaction, before it is planned.
#[derive(Debug, Clone)]
pub enum DiagramChange {
    /// A change in the specification's terms, written through `persistence.typeMap`; a create made at a point also
    /// stores that point in the registration, in the same step of the history.
    Disl(DislChange),
    /// A change in the binding's terms.
    Body(ModelChange),
    /// An authored position, stored in the registration's `layout:`.
    Place { id: String, x: f64, y: f64 },
}

/// What reading a body gives, shared by every view of it.
#[derive(Debug)]
pub struct Reading {
    pub fbl: FblModel,
    pub model: DislModel,
    pub registration: Option<RegistrationDocument>,
    /// What a legacy layout holds for the view the registration selects, by the keys it writes them under, while it
    /// stands in for the `layout:` block (FBL section 8.7).
    legacy_positions: Option<BTreeMap<String, (f64, f64)>>,
}

/// A file a binding keeps beside the body (FBL section 8.7): where it is and its bytes.
#[derive(Debug, Clone)]
struct LegacyFile {
    path: PathBuf,
    bytes: Rc<[u8]>,
}

/// The files of one document beside its body.
#[derive(Debug, Clone, Default)]
struct Beside {
    layout: Option<LegacyFile>,
    identities: Option<LegacyFile>,
    /// The files of a folder subject held in memory, by their relative, `/`-separated paths (etalii.adp spec 035,
    /// T132): what a case of a conformance suite hands its folder body. None for a file body, and for a folder read
    /// from disk.
    folder: Option<Rc<BTreeMap<String, Vec<u8>>>>,
}

impl Beside {
    /// What the binding of `tool` names beside `body_path`, as `read` gives each file's bytes.
    fn of(tool: &DiagramTool, body_path: &Path, read: &dyn Fn(&Path) -> Option<Vec<u8>>) -> Beside {
        let file = |pattern: &Option<String>| {
            let path = LegacySidecar::path_for(pattern.as_deref()?, body_path);
            let bytes = read(&path)?;
            Some(LegacyFile {
                path,
                bytes: Rc::from(bytes),
            })
        };
        let settings = &tool.binding.registration;
        Beside {
            layout: file(&settings.legacy_layout),
            identities: file(&settings.legacy_identities),
            folder: None,
        }
    }

    fn bytes_of(file: &Option<LegacyFile>) -> Option<Vec<u8>> {
        file.as_ref().map(|f| f.bytes.to_vec())
    }
}

/// One open diagram: its body and registration as they are on disk after every edit, and their reading.
#[derive(Debug)]
pub struct DiagramDocument {
    tool: Rc<DiagramTool>,
    body_path: PathBuf,
    registration_path: Option<PathBuf>,
    body: Rc<[u8]>,
    registration: Option<Rc<[u8]>>,
    beside: Beside,
    reading: Rc<Reading>,
    deleted: bool,
    /// The workspace's links index this document's links resolve in (FBL section 17.3), once the host has built one.
    link_index: Option<Rc<adp_links::Workspace>>,
}

impl DiagramDocument {
    pub fn tool(&self) -> &Rc<DiagramTool> {
        &self.tool
    }

    pub fn body_path(&self) -> &Path {
        &self.body_path
    }

    pub fn registration_path(&self) -> Option<&Path> {
        self.registration_path.as_deref()
    }

    pub fn body_bytes(&self) -> &[u8] {
        &self.body
    }

    pub fn registration_bytes(&self) -> Option<&[u8]> {
        self.registration.as_deref()
    }

    /// The bytes of the legacy layout beside the body, when there is one.
    pub fn legacy_layout_bytes(&self) -> Option<&[u8]> {
        self.beside.layout.as_ref().map(|f| &*f.bytes)
    }

    /// The bytes of the legacy identities beside the body, when there are any.
    pub fn legacy_identities_bytes(&self) -> Option<&[u8]> {
        self.beside.identities.as_ref().map(|f| &*f.bytes)
    }

    /// The DISL model of the body as it is now.
    pub fn model(&self) -> &DislModel {
        &self.reading.model
    }

    /// A diagram of the body as it is now for a gesture to change, reading the numbers its last layout gave the
    /// elements as `layout.value(e, name)` does in the drawing (ATD section 8.8).
    pub fn working(&self) -> DislDiagram {
        let working = builder::from(self.fbl(), self.tool.definition.specification()).diagram;
        working.set_layout_values(self.reading.model.diagram.layout_values());
        working
    }

    /// The binding's reading of the body as it is now.
    pub fn fbl(&self) -> &FblModel {
        &self.reading.fbl
    }

    pub fn registration(&self) -> Option<&RegistrationDocument> {
        self.reading.registration.as_ref()
    }

    /// The element `id` names, or none.
    pub fn element(&self, id: &str) -> Option<DislElement> {
        self.reading.model.diagram.element_by_id(id)
    }

    /// Why the document cannot be edited, or none: a body that could not be read, a body that is gone, a binding
    /// that is read-only.
    pub fn refusal(&self) -> Option<String> {
        if let Some(refusal) = self.unavailable() {
            return Some(refusal);
        }
        self.tool.binding.read_only.as_ref().map(|reason| {
            if reason.is_empty() {
                "This diagram is read-only.".to_owned()
            } else {
                format!("This diagram is read-only: {reason}")
            }
        })
    }

    /// Why nothing of the document can be written, not even where its elements stand: a body that is gone, or one that
    /// could not be read.
    fn unavailable(&self) -> Option<String> {
        let name = file_name(&self.body_path);
        if self.deleted {
            return Some(format!("{name} is no longer there, so it cannot be edited."));
        }
        if self.reading.model.is_unreadable {
            return Some(format!("{name} could not be read, so it cannot be edited."));
        }
        None
    }

    /// The authored positions, by element id, in the diagram's domain units: a node the tool type's module places is
    /// where its coordinates say, a node whose notation places it by two of its attributes where they say, any other
    /// where the registration's `layout:` puts it; for a tool type whose module lays it out, where that layout puts
    /// it.
    pub fn positions(&self) -> HashMap<String, (f64, f64)> {
        if let Some(positions) = self.laid_out() {
            return positions;
        }
        let mut positions = self.authored_positions();
        let module = self.tool.module.as_deref();
        for element in self.reading.model.diagram.nodes() {
            if let Some(position) = module.and_then(|m| m.position(&element)) {
                positions.insert(element.id(), position);
            } else if let Some((x, y)) = self.placement_attributes(&element) {
                let number = |name: &str| element.value_of(name).as_number().unwrap_or_default();
                positions.insert(element.id(), (number(&x), number(&y)));
            }
        }
        positions
    }

    /// The positions authored for this reading, by element id: what the registration's `layout:` block stores, or the
    /// legacy layout while it stands in for that block, its keys matched with the elements' ids ignoring the case of
    /// ASCII letters (FBL section 8.7).
    pub fn authored_positions(&self) -> HashMap<String, (f64, f64)> {
        let mut positions = HashMap::new();
        if let Some(layout) = self.registration().and_then(|r| r.layout.as_ref()) {
            for entry in &layout.entries {
                let mut parts = entry.value.split_whitespace().map(str::parse::<f64>);
                if let (Some(Ok(x)), Some(Ok(y)), None) = (parts.next(), parts.next(), parts.next()) {
                    positions.insert(entry.key.clone(), (x, y));
                }
            }
        }
        if let Some(legacy) = &self.reading.legacy_positions {
            for element in self.reading.model.diagram.nodes() {
                let id = element.id();
                let found = legacy.iter().find(|(key, _)| key.eq_ignore_ascii_case(&id));
                if let Some((_, position)) = found {
                    positions.insert(id, *position);
                }
            }
        }
        positions
    }

    /// Where the tool type's module lays every node out, by id, when its layout places the diagram; a node it leaves
    /// out, under a collapsed branch, is not drawn. None when the positions are authored.
    pub fn laid_out(&self) -> Option<HashMap<String, (f64, f64)>> {
        self.tool.module.as_ref().and_then(|module| module.positions(self))
    }

    /// Binds every node's `self.view` to the viewer's state the tool type's module keeps of it (DISL section 12.2),
    /// so a menu and a label read the viewer's folds; nothing for a tool type that keeps none.
    pub fn bind_views(&self) {
        crate::links::bind_linked(self, self.link_index.as_deref());
        let Some(module) = &self.tool.module else { return };
        for node in self.reading.model.diagram.nodes() {
            if let Some(view) = module.view_of(self, &node) {
                node.set_view(Some(view));
            }
        }
    }

    /// The workspace's links index, once the host has built one (FBL section 17.3).
    pub fn link_index(&self) -> Option<&Rc<adp_links::Workspace>> {
        self.link_index.as_ref()
    }

    /// Whether a drag of `element` proposes a new parent rather than a place: its notation's placement leaves both
    /// axes to the layout (`placement.x.layout` and `placement.y.layout`), and its type may hold children (the mind
    /// map: "dropping it on another node makes it that node's last child … The drag never writes a position").
    pub fn drag_reparents(&self, element: &DislElement) -> bool {
        let Some(placement) = self.notation_of(element).and_then(|n| n.get("placement")) else {
            return false;
        };
        let laid_out = |axis: &str| {
            placement
                .get(axis)
                .and_then(|a| a.get("layout"))
                .and_then(serde_json::Value::as_bool)
                == Some(true)
        };
        laid_out("x") && laid_out("y") && !element.element_type().child_types.is_empty()
    }

    /// The two attributes the notation places a node by (`placement.x.attribute` and `placement.y.attribute` of the
    /// node type, or of the nearest type it is one of), or none when its place is the registration's.
    pub fn placement_attributes(&self, element: &DislElement) -> Option<(String, String)> {
        let placement = self.notation_of(element)?.get("placement")?;
        let attribute = |axis: &str| Some(placement.get(axis)?.get("attribute")?.as_str()?.to_owned());
        Some((attribute("x")?, attribute("y")?))
    }

    /// The node notation `element` is drawn by: its type's, or that of the nearest type it is one of.
    fn notation_of(&self, element: &DislElement) -> Option<&serde_json::Value> {
        let nodes = self
            .tool
            .definition
            .specification()
            .root()
            .get("notation")?
            .get("nodes")?
            .as_object()?;
        nodes
            .get(&element.type_name())
            .or_else(|| nodes.iter().find(|(name, _)| element.is_a(name)).map(|(_, n)| n))
    }

    /// The attributes the notation keeps `element`'s width and height in (DISL sections 5.8 and 6.9).
    pub fn size_sources(&self, element: &DislElement) -> SizeSources {
        self.notation_of(element).map(SizeSources::of).unwrap_or_default()
    }

    /// The stored sizes, by element id, of the nodes whose size is kept: where the tool type's module says, else
    /// in the attributes the notation binds. A node whose size is the notation's alone is not listed.
    pub fn extents(&self) -> HashMap<String, Extent> {
        let module = self.tool.module.as_deref();
        let mut extents = HashMap::new();
        for element in self.reading.model.diagram.nodes() {
            let extent = match module.and_then(|m| m.extent(&element)) {
                Some(extent) => extent,
                // A node the module places by coordinates of its own has no size the attributes give as numbers.
                None if module.is_some_and(|m| m.position(&element).is_some()) => Extent::default(),
                None => {
                    let sources = self.size_sources(&element);
                    let placement = self.placement_attributes(&element);
                    let number = |name: &str| element.value_of(name).as_number();
                    let length = |source: &Option<SizeSource>, near: Option<&String>| -> Option<Length> {
                        match source.as_ref()? {
                            SizeSource::Size(a) => number(a).map(Length::Canvas),
                            SizeSource::Span(a) => number(a).map(Length::Domain),
                            SizeSource::Far(a) => Some(Length::Domain(number(a)? - number(near?).unwrap_or_default())),
                        }
                    };
                    Extent {
                        width: length(&sources.width, placement.as_ref().map(|(x, _)| x)),
                        height: length(&sources.height, placement.as_ref().map(|(_, y)| y)),
                    }
                }
            };
            if extent != Extent::default() {
                extents.insert(element.id(), extent);
            }
        }
        extents
    }

    /// `value` as `element`'s attribute `name` holds it: a whole number for an integer or a `yearMonth` attribute.
    pub fn typed(&self, element: &DislElement, name: &str, value: f64) -> Value {
        match element
            .element_type()
            .attributes
            .get(name)
            .map(|a| a.type_name.as_str())
        {
            Some("int" | "integer" | "long" | "yearMonth") => Value::Int(value.round() as i64),
            _ => Value::Double(value),
        }
    }

    /// The change that puts `element` at (`x`, `y`) in the diagram's domain units: its placement attributes set,
    /// whole numbers for an integer attribute, or its position stored in the registration.
    pub fn placement_change(&self, element: &DislElement, x: f64, y: f64) -> DiagramChange {
        let Some((x_attribute, y_attribute)) = self.placement_attributes(element) else {
            return DiagramChange::Place { id: element.id(), x, y };
        };
        let typed = |name: &str, value: f64| self.typed(element, name, value);
        DiagramChange::Disl(DislChange::Set {
            element_id: element.id(),
            type_name: element.type_name(),
            attributes: [
                (x_attribute.clone(), typed(&x_attribute, x)),
                (y_attribute.clone(), typed(&y_attribute, y)),
            ]
            .into_iter()
            .collect(),
        })
    }

    /// Every element of the diagram, in the model's order, placed where the registration puts it.
    pub fn elements(&self) -> Vec<DiagramElement> {
        let positions = self.positions();
        self.reading
            .model
            .diagram
            .elements()
            .iter()
            .map(|element| {
                let id = element.id();
                let position = positions.get(&id).copied();
                let (x, y) = position.unwrap_or_default();
                DiagramElement {
                    x,
                    y,
                    placed: position.is_some(),
                    element_type: element.type_name(),
                    kind: if element.is_relation() {
                        ElementKind::Relation
                    } else {
                        ElementKind::Node
                    },
                    parent: element.parent().map(|p| p.id()),
                    // The node an end resolves to, else the id it was read with, so a dangling end still says
                    // what it names.
                    source: element.source().map(|s| s.id()).or_else(|| element.source_id()),
                    target: element.target().map(|t| t.id()).or_else(|| element.target_id()),
                    // What is stored, and the value of every fixed attribute, which is never stored (DISL section 4.3).
                    attributes: element
                        .attributes()
                        .iter()
                        .map(|(k, v)| (k.clone(), self.displayed(element, k, v)))
                        .chain(
                            element
                                .element_type()
                                .attributes
                                .values()
                                .filter(|a| a.json.get("fixed").is_some())
                                .map(|a| (a.name.clone(), text_of(&element.value_of(&a.name)))),
                        )
                        .collect(),
                    id,
                }
            })
            .collect()
    }

    /// The text of `value`, attribute `attribute` of `element`: a value of a data type with a `display` as that
    /// summarises it (DISL section 4.5, `value` and `self` bound to the struct), each item of a list so, else as
    /// [`text_of`] writes it.
    fn displayed(&self, element: &DislElement, attribute: &str, value: &Value) -> String {
        let specification = self.tool.definition.specification();
        let display = element
            .element_type()
            .attributes
            .get(attribute)
            .map(|a| &specification.root()["metamodel"]["dataTypes"][a.type_name.as_str()]["display"])
            .filter(|d| !d.is_null());
        let Some(source) =
            display.and_then(|d| d.get("cel").and_then(serde_json::Value::as_str).or_else(|| d.as_str()))
        else {
            return text_of(value);
        };
        let Ok(program) = specification.environment("element", &["value"]).compile(source) else {
            return text_of(value);
        };
        let one = |item: &Value| {
            let variables = std::collections::HashMap::from([
                ("self".to_owned(), item.clone()),
                ("value".to_owned(), item.clone()),
                ("diagram".to_owned(), element.diagram().to_value()),
            ]);
            program
                .evaluate(&variables)
                .map_or_else(|_| text_of(item), |v| text_of(&v))
        };
        match value {
            Value::List(items) => items.iter().map(one).collect::<Vec<_>>().join(", "),
            Value::Null => String::new(),
            other => one(other),
        }
    }

    /// Plans `changes` as one edit labelled `label`, each against the document as the ones before it left it; the
    /// first refusal, the library's or a missing registration's, plans nothing.
    pub fn plan(&self, label: &str, changes: &[DiagramChange]) -> Result<DocumentEdit, String> {
        // An authored position is view data in the registration: a read-only binding keeps its body unwritten, not
        // where its elements stand (FBL sections 8.3, 11.4).
        let places_only = !changes.is_empty() && changes.iter().all(|c| matches!(c, DiagramChange::Place { .. }));
        let refusal = if places_only {
            self.unavailable()
        } else {
            self.refusal()
        };
        if let Some(refusal) = refusal {
            return Err(refusal);
        }
        let numbered = self.with_numbering(changes)?;
        let changes = numbered.as_slice();
        if let Some(document) = self.open_document() {
            return self.plan_through(document, label, changes);
        }
        let specification = self.tool.definition.specification();
        let options = self.tool.options(&file_name(&self.body_path), self.registration());
        let mut body = Body::open(
            &self.tool,
            self.body.to_vec(),
            options,
            &self.body_path,
            self.beside.folder.as_deref(),
        );
        let mut registration = self.registration.as_ref().map(|r| {
            // A binding that declares blocks has them written through its declarations (FBL section 8.1).
            let mut open = if self.tool.binding.registration.blocks.is_empty() {
                OpenRegistration::open(r.to_vec())
            } else {
                OpenRegistration::open_with(r.to_vec(), &self.tool.binding)
            };
            open.created_block_ending = self.tool.module.as_ref().and_then(|m| m.created_block_ending());
            open.block_newline = self.tool.binding.registration.newline.clone();
            open
        });
        let mut steps = Vec::new();
        let opened = match &body {
            Body::Declared(open) => Some(&**open),
            _ => None,
        };
        let changes = sets_into_adds(self.removals_bottom_up(changes, opened));
        // An element created in this edit whose id is computed (DISL section 11.5) is read back under the id the binding
        // gives it, which an add under it in the same edit names as its parent.
        let mut made: HashMap<String, String> = HashMap::new();
        for change in &changes {
            // What a designer's setting keeps is a change of the registration's block (DESL section 5.5).
            let mut change = change.clone();
            if let DiagramChange::Disl(disl) = &change
                && let Some((kept, stays)) =
                    crate::settings::as_settings(specification, &self.reading.model.diagram, self.registration(), disl)
            {
                for setting in kept {
                    let Some(registration) = registration.as_mut() else {
                        return Err(NO_REGISTRATION.to_owned());
                    };
                    let before = Fingerprint::of(registration.bytes());
                    match registration.change(&setting) {
                        PlanResult::Planned(edit) if !edit.splices.is_empty() => steps.push(EditStep {
                            file: EditedFile::Registration,
                            splices: edit.splices,
                            before,
                        }),
                        PlanResult::Planned(_) => {}
                        PlanResult::Refused(reason) | PlanResult::Invalid(reason) => return Err(reason),
                    }
                }
                match stays {
                    Some(stays) => change = DiagramChange::Disl(stays),
                    None => continue,
                }
            }
            let change = &change;
            let (model_change, place, explicit) = match change {
                DiagramChange::Disl(disl) => (
                    Some(self.addressed(write::to_fbl(specification, disl))),
                    placement_of(specification, disl),
                    false,
                ),
                DiagramChange::Body(model_change) => (Some(model_change.clone()), None, false),
                DiagramChange::Place { id, x, y } => (None, Some((id.clone(), *x, *y)), true),
            };
            if let Some(mut model_change) = model_change {
                if let ModelChange::Add {
                    parent_id: Some(parent),
                    ..
                } = &mut model_change
                    && let Some(read) = made.get(parent.as_str())
                {
                    *parent = read.clone();
                }
                // A set on an element created or connected earlier in this edit names it as the binding reads it back.
                if let ModelChange::Set { id, .. } = &mut model_change
                    && let Some(read) = made.get(id.as_str())
                {
                    *id = read.clone();
                }
                // An entry the binding names by its place (an id it does not store) is named by the place it has now:
                // an earlier change of this edit may have moved it.
                if !steps.is_empty() {
                    model_change = placed_now(&self.reading.fbl, &body.model(), model_change);
                }
                // A slot is said only to a binding that writes the type by a rule per slot.
                if let ModelChange::Add { type_name, slot, .. } = &mut model_change
                    && slot.is_some()
                    && !self.tool.binding.rules.iter().any(|r| {
                        r.type_name == *type_name && r.parent.as_ref().and_then(|p| p.slot.as_ref()) == slot.as_ref()
                    })
                {
                    *slot = None;
                }
                let created = match (change, &model_change) {
                    (
                        DiagramChange::Disl(DislChange::Create { id, .. } | DislChange::Connect { id, .. }),
                        ModelChange::Add { .. },
                    ) => Some(id.clone()),
                    _ => None,
                };
                let known: Option<std::collections::HashSet<String>> = created
                    .as_ref()
                    .map(|_| body.model().elements.into_iter().map(|e| e.id).collect());
                let before = Fingerprint::of(body.bytes());
                let planned = body.change(&model_change);
                if let (Some(id), Some(known)) = (created, known)
                    && matches!(planned, PlanResult::Planned(_))
                {
                    let elements = body.model().elements;
                    // An add the binding met with an entry already there, which the entry before it wrote with it (a
                    // pipeline's new stage holds its first job), names that entry: of its type, under its parent,
                    // holding what the add holds.
                    let met = || {
                        let ModelChange::Add {
                            type_name,
                            attributes,
                            parent_id,
                            ..
                        } = &model_change
                        else {
                            return None;
                        };
                        elements
                            .iter()
                            .find(|e| {
                                e.type_name == *type_name
                                    && e.parent_id == *parent_id
                                    && attributes.iter().all(|(k, v)| e.attributes.get(k) == Some(v))
                            })
                            .cloned()
                    };
                    if let Some(new) = elements.iter().find(|e| !known.contains(&e.id)).cloned().or_else(met)
                        && new.id != id
                    {
                        made.insert(id, new.id);
                    }
                }
                match planned {
                    PlanResult::Planned(edit) if !edit.splices.is_empty() => steps.push(EditStep {
                        file: EditedFile::Body,
                        splices: edit.splices,
                        before,
                    }),
                    PlanResult::Planned(_) => {}
                    PlanResult::Refused(reason) | PlanResult::Invalid(reason) => return Err(reason),
                }
            }
            if let Some((id, x, y)) = place.clone()
                && let Some(kept) = self.tool.module.as_ref().and_then(|m| {
                    let id = made.get(&id).cloned().unwrap_or(id.clone());
                    m.kept_place(self, &id, x, y, !explicit)
                })
            {
                // View data the body keeps (DISL section 11.6): planned as a change of the body, in the same edit.
                if let Some(kept) = kept {
                    let kept = if steps.is_empty() {
                        kept
                    } else {
                        placed_now(&self.reading.fbl, &body.model(), kept)
                    };
                    let before = Fingerprint::of(body.bytes());
                    match body.change(&kept) {
                        PlanResult::Planned(edit) if !edit.splices.is_empty() => steps.push(EditStep {
                            file: EditedFile::Body,
                            splices: edit.splices,
                            before,
                        }),
                        PlanResult::Planned(_) => {}
                        PlanResult::Refused(reason) | PlanResult::Invalid(reason) => return Err(reason),
                    }
                }
                continue;
            }
            if let Some((id, x, y)) = place {
                let Some(registration) = registration.as_mut() else {
                    if explicit {
                        return Err(NO_REGISTRATION.to_owned());
                    }
                    // A create at a point in a diagram without a registration: there is nowhere to keep the point.
                    continue;
                };
                let before = Fingerprint::of(registration.bytes());
                match registration.change(&ModelChange::Place { id, x, y }) {
                    PlanResult::Planned(edit) if !edit.splices.is_empty() => steps.push(EditStep {
                        file: EditedFile::Registration,
                        splices: edit.splices,
                        before,
                    }),
                    PlanResult::Planned(_) => {}
                    PlanResult::Refused(reason) | PlanResult::Invalid(reason) => return Err(reason),
                }
            }
        }
        Ok(DocumentEdit {
            label: label.to_owned(),
            body_path: self.body_path.clone(),
            steps,
        })
    }

    /// `changes` with what counted ids ask of an edit that writes the body (DESL section 5.3.5): each element read with
    /// its counter's placeholder numbered first, in reading order, and each counter's mark set to the highest id the
    /// edit gives. An edit of the registration alone numbers nothing.
    fn with_numbering(&self, changes: &[DiagramChange]) -> Result<Vec<DiagramChange>, String> {
        use adp_disl::model::counter::{Counter, numbering};
        let specification = self.tool.definition.specification();
        let diagram = &self.reading.model.diagram;
        // A set of the diagram's own attributes (DESL section 8.2, `target: document`) is written where the type map
        // keeps them.
        let mut expanded = Vec::with_capacity(changes.len());
        for change in changes {
            match change {
                DiagramChange::Disl(DislChange::Set {
                    element_id,
                    type_name,
                    attributes,
                }) if element_id.is_empty() && type_name == adp_disl::behavior::change::DIAGRAM => {
                    for (name, value) in attributes.iter() {
                        let written = write::diagram_set(specification, &self.reading.fbl, name, value)?;
                        expanded.extend(written.into_iter().map(DiagramChange::Body));
                    }
                }
                other => expanded.push(other.clone()),
            }
        }
        let changes = &expanded[..];
        let writes_body = changes.iter().any(|change| match change {
            DiagramChange::Disl(disl) => {
                crate::settings::as_settings(specification, diagram, self.registration(), disl)
                    .is_none_or(|(_, stays)| stays.is_some())
            }
            DiagramChange::Body(_) => true,
            DiagramChange::Place { .. } => false,
        });
        let created: Vec<(Counter, String)> = changes
            .iter()
            .filter_map(|change| match change {
                DiagramChange::Disl(DislChange::Create { type_name, id, .. }) => {
                    Some((Counter::of(specification, type_name)?, id.clone()))
                }
                _ => None,
            })
            .collect();
        let numbered = numbering(specification, diagram);
        if !writes_body || (numbered.is_empty() && created.is_empty()) {
            return Ok(changes.to_vec());
        }
        let mut all = Vec::new();
        let mut highest: Vec<(Counter, String, u64)> = Vec::new();
        let mut note = |counter: &Counter, id: &str| {
            let Some(n) = counter.number(id) else { return };
            match highest.iter_mut().find(|(c, _, _)| c == counter) {
                Some(entry) if entry.2 < n => *entry = (counter.clone(), id.to_owned(), n),
                Some(_) => {}
                None => highest.push((counter.clone(), id.to_owned(), n)),
            }
        };
        for (element, id, counter) in &numbered {
            let mut attributes = adp_cel::Map::default();
            attributes.insert("id", Value::String(id.clone()));
            all.push(DiagramChange::Body(ModelChange::Set {
                id: element.read_id().unwrap_or_else(|| element.id()),
                attributes,
            }));
            note(counter, id);
        }
        for (counter, id) in &created {
            note(counter, id);
        }
        all.extend(changes.iter().cloned());
        for (counter, id, n) in highest {
            let mark = match diagram.value_of(&counter.mark) {
                Value::String(held) => counter.number(&held).unwrap_or(0),
                _ => 0,
            };
            if n > mark {
                all.extend(
                    write::diagram_set(specification, &self.reading.fbl, &counter.mark, &Value::String(id))?
                        .into_iter()
                        .map(DiagramChange::Body),
                );
            }
        }
        Ok(all)
    }

    /// `changes` with each run of removals last in document order first (FBL 0.16 section 6.4), so that each is planned
    /// against what the ones before it leave and the entries still to go keep their places. A run the reading does not
    /// place stays as it is.
    fn removals_bottom_up(&self, changes: &[DiagramChange], body: Option<&OpenBody>) -> Vec<DiagramChange> {
        let specification = self.tool.definition.specification();
        let place = |change: &DiagramChange| {
            let DiagramChange::Disl(disl @ DislChange::Remove { .. }) = change else {
                return None;
            };
            let ModelChange::Remove { id } = self.addressed(write::to_fbl(specification, disl)) else {
                return None;
            };
            body?.offset_of(&id)
        };
        let is_removal = |change: &DiagramChange| matches!(change, DiagramChange::Disl(DislChange::Remove { .. }));
        let mut ordered = Vec::with_capacity(changes.len());
        for run in changes.chunk_by(|a, b| is_removal(a) && is_removal(b)) {
            let places: Option<Vec<usize>> = run.iter().map(place).collect();
            match places {
                Some(places) if run.len() > 1 => {
                    let mut placed: Vec<(usize, &DiagramChange)> = places.into_iter().zip(run).collect();
                    placed.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
                    ordered.extend(placed.into_iter().map(|(_, change)| change.clone()));
                }
                _ => ordered.extend(run.iter().cloned()),
            }
        }
        ordered
    }

    /// `change` as the binding addresses what it changes: an element whose id the specification derives (DISL section
    /// 11.5.2) is known to the binding by the id it read it with.
    fn addressed(&self, change: ModelChange) -> ModelChange {
        let read = |id: String| match self.reading.model.diagram.element_by_id(&id).and_then(|e| e.read_id()) {
            Some(read) => read,
            None => id,
        };
        match change {
            ModelChange::Set { id, attributes } => ModelChange::Set {
                id: read(id),
                attributes,
            },
            ModelChange::Remove { id } => ModelChange::Remove { id: read(id) },
            ModelChange::Move {
                id,
                new_parent_id,
                index,
            } => ModelChange::Move {
                id: read(id),
                new_parent_id: new_parent_id.map(read),
                index,
            },
            // The parent a new element goes under, by the id the binding read it with (etalii.adp spec 076, R4).
            ModelChange::Add {
                type_name,
                id,
                attributes,
                parent_id,
                index,
                slot,
            } => ModelChange::Add {
                type_name,
                id,
                attributes,
                parent_id: parent_id.map(read),
                index,
                slot,
            },
            ModelChange::Retype {
                id,
                type_name,
                attributes,
            } => ModelChange::Retype {
                id: read(id),
                type_name,
                attributes,
            },
            other => other,
        }
    }

    /// The document as FBL's [`OpenDocument`] holds it, when the binding keeps a file beside the body and a registration
    /// opens it: every change goes to the file that holds what it changes, an element's stored id follows its key, and a
    /// place in a view the body does not hold is refused. A body read by a plugin keeps its own files.
    fn open_document(&self) -> Option<OpenDocument> {
        let registration = self.registration.as_ref()?;
        open_through(
            &self.tool,
            &self.body_path,
            &self.body,
            registration,
            &self.registration_path,
            &self.beside,
        )
    }

    /// Plans `changes` on `document`, each step's files in the order it writes them, the one that holds what the change
    /// changes first.
    fn plan_through(
        &self,
        mut document: OpenDocument,
        label: &str,
        changes: &[DiagramChange],
    ) -> Result<DocumentEdit, String> {
        let specification = self.tool.definition.specification();
        let name = |path: &Path| file_name(path);
        let files: Vec<(EditedFile, String)> = [
            Some((EditedFile::Body, name(&self.body_path))),
            self.registration_path
                .as_deref()
                .map(|path| (EditedFile::Registration, name(path))),
            self.beside
                .layout
                .as_ref()
                .map(|f| (EditedFile::LegacyLayout, name(&f.path))),
            self.beside
                .identities
                .as_ref()
                .map(|f| (EditedFile::LegacyIdentities, name(&f.path))),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mut steps = Vec::new();
        let changes = self.removals_bottom_up(changes, document.body());
        for change in &changes {
            let (model_change, place) = match change {
                DiagramChange::Disl(disl) => (
                    Some(self.addressed(write::to_fbl(specification, disl))),
                    placement_of(specification, disl),
                ),
                DiagramChange::Body(model_change) => (Some(model_change.clone()), None),
                DiagramChange::Place { id, x, y } => (None, Some((id.clone(), *x, *y))),
            };
            let place = place.map(|(id, x, y)| ModelChange::Place { id, x, y });
            for change in model_change.iter().chain(place.iter()) {
                let before: Vec<Option<Fingerprint>> = files
                    .iter()
                    .map(|(_, name)| document.file(name).map(Fingerprint::of))
                    .collect();
                match document.change(change) {
                    PlanResult::Planned(edit) if !edit.splices.is_empty() => {
                        for written in document.last_files() {
                            let place = files.iter().position(|(_, name)| name == written);
                            let (Some(place), Some(splices)) = (place, document.last_splices(written)) else {
                                continue;
                            };
                            let Some(before) = before[place] else { continue };
                            steps.push(EditStep {
                                file: files[place].0,
                                splices: splices.to_vec(),
                                before,
                            });
                        }
                    }
                    PlanResult::Planned(_) => {}
                    PlanResult::Refused(reason) | PlanResult::Invalid(reason) => return Err(reason),
                }
            }
        }
        Ok(DocumentEdit {
            label: label.to_owned(),
            body_path: self.body_path.clone(),
            steps,
        })
    }
}

/// `OpenDocument` of a document's bytes, when its binding is read by its declared rules and keeps a file beside the body
/// (FBL section 8.7). A binding that keeps none opens as it always has.
fn open_through(
    tool: &DiagramTool,
    body_path: &Path,
    body: &[u8],
    registration: &[u8],
    registration_path: &Option<PathBuf>,
    beside: &Beside,
) -> Option<OpenDocument> {
    let settings = &tool.binding.registration;
    let keeps_a_file = settings.legacy_layout.is_some() || settings.legacy_identities.is_some();
    if !keeps_a_file || tool.binding.plugin.is_some() {
        return None;
    }
    let body_name = file_name(body_path);
    let beside_name = |file: &Option<LegacyFile>| {
        Some((
            file_name(&file.as_ref()?.path),
            Beside::bytes_of(file).unwrap_or_default(),
        ))
    };
    let document = RegistrationDocument::read(registration.to_vec());
    let options = tool.options(&body_name, Some(&document));
    let files = DocumentFiles {
        registration: registration.to_vec(),
        registration_name: registration_path.as_deref().map(file_name).unwrap_or_default(),
        body: Some((body_name, body.to_vec())),
        legacy_layout: beside_name(&beside.layout),
        legacy_identities: beside_name(&beside.identities),
    };
    Some(OpenDocument::of_files(files, tool.binding.clone(), options))
}

impl DiagramDocument {
    /// The edit, labelled `label`, that turns the registration into `bytes` as one step: the bytes between what the two
    /// share at their start and at their end replaced, for a module that writes the registration's `layout:` block
    /// whole (the agent behavior model's drag and Arrange diagram, `RegistrationLayout.Replace`). Refused with
    /// [`NO_REGISTRATION`] for a diagram opened without one; empty when the bytes are the registration's already.
    pub fn rewrite_registration(&self, label: &str, bytes: &[u8]) -> Result<DocumentEdit, String> {
        let Some(before) = self.registration.as_deref() else {
            return Err(NO_REGISTRATION.to_owned());
        };
        let mut steps = Vec::new();
        if let Some(splice) = whole_text_splice(before, bytes) {
            steps.push(EditStep {
                file: EditedFile::Registration,
                splices: vec![splice],
                before: Fingerprint::of(before),
            });
        }
        Ok(DocumentEdit {
            label: label.to_owned(),
            body_path: self.body_path.clone(),
            steps,
        })
    }
}

/// The one splice that turns `before` into `after`: the bytes between their common start and their common end,
/// widened to whole characters; none when they are the same.
fn whole_text_splice(before: &[u8], after: &[u8]) -> Option<Splice> {
    if before == after {
        return None;
    }
    let limit = before.len().min(after.len());
    let mut prefix = before.iter().zip(after).take_while(|(a, b)| a == b).count();
    let mut suffix = 0;
    while suffix < limit - prefix && before[before.len() - 1 - suffix] == after[after.len() - 1 - suffix] {
        suffix += 1;
    }
    // A UTF-8 continuation byte is never where a character starts.
    let continues = |bytes: &[u8], at: usize| at < bytes.len() && (bytes[at] & 0xC0) == 0x80;
    while prefix > 0 && continues(after, prefix) {
        prefix -= 1;
    }
    while suffix > 0 && continues(after, after.len() - suffix) {
        suffix -= 1;
    }
    Some(Splice {
        operation: adp_fbl::splice::Operation::ReEmitLine,
        start: prefix,
        end: before.len() - suffix,
        text: String::from_utf8_lossy(&after[prefix..after.len() - suffix]).into_owned(),
    })
}

/// Where each element of `model` is: its rule and its place among the entries of that rule under the same parent, from
/// the top level down.
fn places(model: &FblModel) -> HashMap<String, Vec<(String, usize)>> {
    let mut counts: HashMap<(Option<String>, String), usize> = HashMap::new();
    let mut own: HashMap<String, (Option<String>, String, usize)> = HashMap::new();
    for element in &model.elements {
        let key = (element.parent_id.clone(), element.rule.clone());
        let n = counts.entry(key).or_default();
        own.insert(
            element.id.clone(),
            (element.parent_id.clone(), element.rule.clone(), *n),
        );
        *n += 1;
    }
    let mut out = HashMap::new();
    for element in &model.elements {
        let mut path = Vec::new();
        let mut at = Some(element.id.clone());
        while let Some(id) = at {
            let Some((parent, rule, n)) = own.get(&id) else { break };
            path.push((rule.clone(), *n));
            at = parent.clone();
            if path.len() > 64 {
                break;
            }
        }
        path.reverse();
        out.insert(element.id.clone(), path);
    }
    out
}

/// `change` with each id of an entry `before` names by its place (an id the binding does not store) as `now` names
/// the entry at that place.
/// `changes` with every set of an element created or connected earlier in the same edit folded into that create or
/// connect, so that the entry is written once with all its keys, as a module writes a new entry, rather than written
/// and then given the keys the set adds wherever the binding puts a key an entry lacks.
fn sets_into_adds(changes: Vec<DiagramChange>) -> Vec<DiagramChange> {
    let mut folded: Vec<DiagramChange> = Vec::with_capacity(changes.len());
    for change in changes {
        if let DiagramChange::Disl(DislChange::Set {
            element_id, attributes, ..
        }) = &change
            && let Some(DiagramChange::Disl(
                DislChange::Create { attributes: added, .. } | DislChange::Connect { attributes: added, .. },
            )) = folded.iter_mut().find(|c| {
                matches!(c, DiagramChange::Disl(DislChange::Create { id, .. } | DislChange::Connect { id, .. })
                    if id == element_id)
            })
        {
            for (name, value) in attributes.iter() {
                if value.is_null() {
                    added.remove(name);
                } else {
                    added.insert(name.clone(), value.clone());
                }
            }
            continue;
        }
        folded.push(change);
    }
    folded
}

fn placed_now(before: &FblModel, now: &FblModel, change: ModelChange) -> ModelChange {
    let unstored: std::collections::HashSet<&str> = before
        .elements
        .iter()
        .filter(|e| !e.id_is_stored)
        .map(|e| e.id.as_str())
        .collect();
    let involved = |id: &str| unstored.contains(id) && now.elements.iter().all(|e| e.id != id || !e.id_is_stored);
    let ids: Vec<&str> = match &change {
        ModelChange::Set { id, .. } | ModelChange::Remove { id } => vec![id.as_str()],
        ModelChange::Add {
            parent_id: Some(parent),
            ..
        } => vec![parent.as_str()],
        _ => Vec::new(),
    };
    if !ids.iter().any(|id| involved(id)) {
        return change;
    }
    let (was, is) = (places(before), places(now));
    let current = |id: String| -> String {
        if !unstored.contains(id.as_str()) {
            return id;
        }
        let Some(path) = was.get(&id) else { return id };
        is.iter()
            .find(|(_, p)| *p == path)
            .map(|(found, _)| found.clone())
            .unwrap_or(id)
    };
    match change {
        ModelChange::Set { id, attributes } => ModelChange::Set {
            id: current(id),
            attributes,
        },
        ModelChange::Remove { id } => ModelChange::Remove { id: current(id) },
        ModelChange::Add {
            type_name,
            id,
            attributes,
            parent_id,
            index,
            slot,
        } => ModelChange::Add {
            type_name,
            id,
            attributes,
            parent_id: parent_id.map(current),
            index,
            slot,
        },
        other => other,
    }
}

/// A body opened to be read or planned against: through its binding's declared rules, through the persistence plugin
/// the binding names as its reader (FBL section 11.3), or, when the host lacks that plugin, as unreadable with the
/// finding that says so, so it opens with a problem and refuses every edit rather than opening empty.
enum Body {
    Declared(Box<OpenBody>),
    Plugin(PluginBody),
    Missing {
        bytes: Vec<u8>,
        finding: Finding,
    },
    /// A folder subject (FBL section 10), read once by the plugin its binding names, from the files held in memory or
    /// from the folder the registration is in; this host writes no folder's files (section 10.4), so it plans no edit.
    Folder {
        bytes: Vec<u8>,
        model: FblModel,
        refusal: String,
    },
}

impl Body {
    fn open(
        tool: &DiagramTool,
        bytes: Vec<u8>,
        options: FblOptions,
        body_path: &Path,
        folder: Option<&BTreeMap<String, Vec<u8>>>,
    ) -> Body {
        let file_name = &file_name(body_path);
        if tool.binding.body.is_folder {
            let model = match folder {
                Some(files) => FolderBody::read_held(&tool.binding, tool.persistence(), &options, files),
                None => FolderBody::read_once(
                    body_path.parent().unwrap_or(Path::new("")),
                    tool.binding.clone(),
                    tool.persistence(),
                    Rc::new(options),
                )
                .unwrap_or_else(|reason| FblModel {
                    findings: vec![Finding {
                        code: codes::UNPARSEABLE.into(),
                        severity: FindingSeverity::Error,
                        message: reason,
                        location: None,
                        detail: None,
                    }],
                    unreadable: true,
                    ..FblModel::default()
                }),
            };
            let refusal = match (&tool.binding.read_only, model.unreadable) {
                (_, true) => "The folder could not be read, so it is never written.".to_owned(),
                (Some(reason), _) if !reason.is_empty() => reason.clone(),
                (Some(_), _) => "This folder is read-only.".to_owned(),
                (None, _) => "The files of a folder are not written by this host, so the change is not applied.".into(),
            };
            return Body::Folder { bytes, model, refusal };
        }
        let Some(reader) = &tool.binding.plugin else {
            return Body::Declared(Box::new(OpenBody::open(bytes, tool.binding.clone(), Rc::new(options))));
        };
        let Some(plugin) = tool.persistence() else {
            let finding = Finding {
                code: codes::PLUGIN_MISSING.into(),
                severity: FindingSeverity::Error,
                message: format!(
                    "The plugin '{}' that reads {file_name} is not part of this host, so it cannot be read.",
                    reader.plugin
                ),
                location: Some(SourceLocation {
                    file: file_name.to_owned(),
                    line: 1,
                    column: 1,
                    length: 0,
                }),
                detail: None,
            };
            return Body::Missing { bytes, finding };
        };
        // The files a case holds beside the body are handed to the plugin with it: what its reader follows from the
        // body (a solution's project files), which on disk it reads itself.
        let beside = folder
            .into_iter()
            .flatten()
            .filter(|(name, _)| name.as_str() != file_name)
            .map(|(name, bytes)| adp_fbl::plugins::PluginFile::new(name.clone(), bytes.clone()))
            .collect();
        match PluginBody::open_beside(bytes.clone(), tool.binding.clone(), Some(plugin), file_name, beside) {
            Ok(body) => Body::Plugin(body),
            Err(reason) => Body::Missing {
                bytes,
                finding: Finding {
                    code: codes::PLUGIN_MISSING.into(),
                    severity: FindingSeverity::Error,
                    message: reason,
                    location: None,
                    detail: None,
                },
            },
        }
    }

    fn bytes(&self) -> &[u8] {
        match self {
            Body::Declared(body) => body.bytes(),
            Body::Plugin(body) => body.bytes(),
            Body::Missing { bytes, .. } | Body::Folder { bytes, .. } => bytes,
        }
    }

    fn model(&self) -> FblModel {
        match self {
            Body::Declared(body) => body.model(),
            Body::Plugin(body) => body.model(),
            Body::Missing { finding, .. } => FblModel {
                findings: vec![finding.clone()],
                unreadable: true,
                ..FblModel::default()
            },
            Body::Folder { model, .. } => model.clone(),
        }
    }

    fn change(&mut self, change: &ModelChange) -> PlanResult {
        match self {
            Body::Declared(body) => body.change(change),
            Body::Plugin(body) => body.change(change),
            Body::Missing { finding, .. } => PlanResult::Refused(finding.message.clone()),
            Body::Folder { refusal, .. } => PlanResult::Refused(refusal.clone()),
        }
    }
}

/// The point a create was made at, when it says one: a map with `x` and `y`, under the id the element is read back
/// with, which under the `natural` strategy is its keys' rather than the one it was created with.
fn placement_of(specification: &adp_disl::DislSpecification, change: &DislChange) -> Option<(String, f64, f64)> {
    let DislChange::Create {
        id,
        type_name,
        attributes,
        at: Value::Map(at),
        ..
    } = change
    else {
        return None;
    };
    // A node its notation places by two of its attributes keeps its place in them, and none in the registration.
    let placed_by = |axis: &str| {
        specification
            .root()
            .get("notation")?
            .get("nodes")?
            .get(type_name)?
            .get("placement")?
            .get(axis)?
            .get("attribute")?
            .as_str()
    };
    if placed_by("x").is_some() && placed_by("y").is_some() {
        return None;
    }
    let x = at.get("x")?.as_number()?;
    let y = at.get("y")?.as_number()?;
    let id = natural_ids::id_of(specification, type_name, attributes).unwrap_or_else(|| id.clone());
    Some((id, x, y))
}

/// A value as text: a number in .NET's invariant form, as the standalone host wrote it, a list as its items joined.
pub fn text_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Double(d) => adp_fbl::planning::dotnet_double(*d),
        Value::String(s) => s.clone(),
        Value::List(items) => items.iter().map(text_of).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// What a change on disk meant for the open documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskChange {
    /// No open document has a body or registration at the path.
    NotTracked,
    /// The change is the store's own write.
    OwnWrite,
    /// The file holds what the document already has.
    Unchanged,
    /// The document of the body at the path was read again.
    Reloaded(PathBuf),
    /// The body at the path is gone; its document is empty.
    Deleted(PathBuf),
}

/// The open diagram documents of one project, one per body, shared by every view of it: the model of the project's
/// history, which every edit command changes.
#[derive(Default)]
pub struct DiagramDocuments {
    documents: Vec<DiagramDocument>,
    guard: SelfWriteGuard,
    recent: RecentBodies<Reading>,
    changed: Vec<PathBuf>,
    /// What the modules that read their documents themselves keep of them, by the key each names
    /// ([`crate::DiagramModule::opens_documents`]).
    modules: HashMap<String, Box<dyn ModuleDocuments>>,
    /// Whether the documents are working copies held in memory: an edit changes their bytes and writes nothing.
    in_memory: bool,
    /// The workspace's links index (FBL section 17.3), once the host has built one.
    link_index: Option<Rc<adp_links::Workspace>>,
}

/// What a module that reads its documents itself keeps of them in the project's documents
/// ([`DiagramDocuments::module_state`]): a change on disk and a close reach it as they reach every other document.
pub trait ModuleDocuments: Any {
    /// Reconciles the file at `path`, reported changed on disk, with the module's document of it: the module's own
    /// write ignored, a body that holds what the document has needing nothing, any other change read again and a
    /// deleted body ended; [`DiskChange::NotTracked`] when no document of the module has that file.
    fn reconcile(&mut self, path: &Path) -> DiskChange {
        let _ = path;
        DiskChange::NotTracked
    }

    /// Forgets the document of the body at `body_path`, once no view shows it.
    fn close(&mut self, body_path: &Path) {
        let _ = body_path;
    }
}

impl DiagramDocuments {
    /// Documents held in memory only, as a description's runtime holds a conformance case's (etalii.adp spec 035,
    /// T126): opened with [`DiagramDocuments::open_bytes`], edited without a file being written.
    pub fn in_memory() -> Self {
        DiagramDocuments {
            in_memory: true,
            ..DiagramDocuments::default()
        }
    }

    /// Opens the document whose body is at `body_path`, read through `tool`, with the registration at
    /// `registration_path` when there is one; an open document of the same body is shared.
    pub fn open(
        &mut self,
        tool: Rc<DiagramTool>,
        body_path: &Path,
        registration_path: Option<&Path>,
    ) -> Result<&DiagramDocument, String> {
        if let Some(index) = self.index_of(body_path) {
            return Ok(&self.documents[index]);
        }
        let read = |path: &Path| fs::read(path).map_err(|e| format!("'{}' could not be read: {e}", file_name(path)));
        let body = read(body_path)?;
        let registration = registration_path.map(read).transpose()?;
        let beside = Beside::of(&tool, body_path, &|path| fs::read(path).ok());
        let document = self.read(
            tool,
            body_path.to_path_buf(),
            registration_path.map(Path::to_path_buf),
            Rc::from(body),
            registration.map(Rc::from),
            beside,
        );
        self.documents.push(document);
        Ok(self.documents.last().expect("just opened"))
    }

    /// Opens the document whose body and registration are the bytes given, named by their paths but never read from
    /// them: a working copy held in memory, as a description's runtime opens a conformance case (etalii.adp spec 035,
    /// T126). An open document of the same body is shared.
    pub fn open_bytes(
        &mut self,
        tool: Rc<DiagramTool>,
        body_path: &Path,
        registration_path: Option<&Path>,
        body: Vec<u8>,
        registration: Option<Vec<u8>>,
    ) -> &DiagramDocument {
        self.open_bytes_beside(tool, body_path, registration_path, body, registration, &|_| None)
    }

    /// [`DiagramDocuments::open_bytes`], with the bytes of the files the binding keeps beside the body as `beside` gives
    /// them by their paths (FBL section 8.7).
    pub fn open_bytes_beside(
        &mut self,
        tool: Rc<DiagramTool>,
        body_path: &Path,
        registration_path: Option<&Path>,
        body: Vec<u8>,
        registration: Option<Vec<u8>>,
        beside: &dyn Fn(&Path) -> Option<Vec<u8>>,
    ) -> &DiagramDocument {
        self.open_bytes_in_folder(tool, body_path, registration_path, body, registration, beside, None)
    }

    /// [`DiagramDocuments::open_bytes_beside`] of a folder subject whose files `folder` holds, by their relative,
    /// `/`-separated paths (FBL section 10; etalii.adp spec 035, T132).
    #[allow(clippy::too_many_arguments)]
    pub fn open_bytes_in_folder(
        &mut self,
        tool: Rc<DiagramTool>,
        body_path: &Path,
        registration_path: Option<&Path>,
        body: Vec<u8>,
        registration: Option<Vec<u8>>,
        beside: &dyn Fn(&Path) -> Option<Vec<u8>>,
        folder: Option<BTreeMap<String, Vec<u8>>>,
    ) -> &DiagramDocument {
        if let Some(index) = self.index_of(body_path) {
            return &self.documents[index];
        }
        let mut beside = Beside::of(&tool, body_path, beside);
        beside.folder = folder.map(Rc::new);
        let document = self.read(
            tool,
            body_path.to_path_buf(),
            registration_path.map(Path::to_path_buf),
            Rc::from(body),
            registration.map(Rc::from),
            beside,
        );
        self.documents.push(document);
        self.documents.last().expect("just opened")
    }

    /// Closes the document of the body at `body_path`.
    pub fn close(&mut self, body_path: &Path) {
        for state in self.modules.values_mut() {
            state.close(body_path);
        }
        if let Some(index) = self.index_of(body_path) {
            let document = self.documents.remove(index);
            self.guard.forget(&document.body_path);
            if let Some(registration) = &document.registration_path {
                self.guard.forget(registration);
            }
            for file in [&document.beside.layout, &document.beside.identities]
                .into_iter()
                .flatten()
            {
                self.guard.forget(&file.path);
            }
        }
    }

    /// The open document of the body at `body_path`.
    pub fn get(&self, body_path: &Path) -> Option<&DiagramDocument> {
        self.index_of(body_path).map(|i| &self.documents[i])
    }

    pub fn documents(&self) -> &[DiagramDocument] {
        &self.documents
    }

    /// The bodies whose documents changed since this was last asked, in order, each once.
    pub fn take_changed(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.changed)
    }

    /// Records that the document of the body at `body_path` changed, so its views refresh: a module that keeps its
    /// documents itself says so after each of its writes, and after a write beside the body that changes what a view
    /// shows (the standalone host's `IC4DocumentStore.Touch`).
    pub fn mark_changed(&mut self, body_path: &Path) {
        if !self.changed.iter().any(|c| same_path(c, body_path)) {
            self.changed.push(body_path.to_path_buf());
        }
    }

    /// What the module keyed `key` keeps of its documents, made empty the first time it is asked for.
    pub fn module_state<T: ModuleDocuments + Default>(&mut self, key: &str) -> &mut T {
        let entry = self
            .modules
            .entry(key.to_owned())
            .or_insert_with(|| Box::new(T::default()));
        if !(entry.as_ref() as &dyn Any).is::<T>() {
            *entry = Box::new(T::default());
        }
        (entry.as_mut() as &mut dyn Any)
            .downcast_mut::<T>()
            .expect("just made of this type")
    }

    /// What the module keyed `key` keeps of its documents, or none before it kept anything.
    pub fn module_state_ref<T: ModuleDocuments>(&self, key: &str) -> Option<&T> {
        (self.modules.get(key)?.as_ref() as &dyn Any).downcast_ref::<T>()
    }

    fn index_of(&self, body_path: &Path) -> Option<usize> {
        self.documents.iter().position(|d| same_path(&d.body_path, body_path))
    }

    fn read(
        &mut self,
        tool: Rc<DiagramTool>,
        body_path: PathBuf,
        registration_path: Option<PathBuf>,
        body: Rc<[u8]>,
        registration: Option<Rc<[u8]>>,
        beside: Beside,
    ) -> DiagramDocument {
        let mut key = body.to_vec();
        key.push(0);
        key.extend_from_slice(registration.as_deref().unwrap_or_default());
        for file in [&beside.layout, &beside.identities] {
            key.push(0);
            key.extend_from_slice(file.as_ref().map(|f| &*f.bytes).unwrap_or_default());
        }
        for (name, bytes) in beside.folder.iter().flat_map(|f| f.iter()) {
            key.push(0);
            key.extend_from_slice(name.as_bytes());
            key.push(0);
            key.extend_from_slice(bytes);
        }
        let reading = match self.recent.find(&key) {
            Some(reading) => reading,
            None => {
                let registration_document = registration.as_ref().map(|r| RegistrationDocument::read(r.to_vec()));
                let document = registration
                    .as_ref()
                    .and_then(|r| open_through(&tool, &body_path, &body, r, &registration_path, &beside));
                let (fbl, legacy_positions) = match document {
                    Some(document) => (document.model().unwrap_or_default(), document.legacy_positions()),
                    None => {
                        let options = tool.options(&file_name(&body_path), registration_document.as_ref());
                        let body = Body::open(&tool, body.to_vec(), options, &body_path, beside.folder.as_deref());
                        (body.model(), None)
                    }
                };
                let mut fbl = fbl;
                crate::settings::read_into(
                    &mut fbl,
                    tool.definition.specification(),
                    registration_document.as_ref(),
                );
                let model = builder::from(&fbl, tool.definition.specification());
                let reading = Rc::new(Reading {
                    fbl,
                    model,
                    registration: registration_document,
                    legacy_positions,
                });
                self.recent.remember(Rc::from(key), reading.clone());
                reading
            }
        };
        let document = DiagramDocument {
            tool,
            body_path,
            registration_path,
            body,
            registration,
            beside,
            reading,
            deleted: false,
            link_index: self.link_index.clone(),
        };
        // View data kept in the body (DISL section 11.6, `view.bind`) is part of the reading: what `self.view` reads of
        // it is bound as soon as the body is read, so that a size or a placement that reads it is measured as the body
        // now keeps it (DISL 0.11, `self.view.groups`). Viewer state stays bound where a gesture binds it.
        let kept_in_body = document
            .tool
            .definition
            .specification()
            .root()
            .pointer("/persistence/view/bind")
            .is_some();
        if kept_in_body {
            document.bind_views();
        }
        document
    }

    /// Replaces the bytes of the document at `index` and reads it again.
    fn replace(&mut self, index: usize, body: Rc<[u8]>, registration: Option<Rc<[u8]>>, beside: Beside, deleted: bool) {
        let old = &self.documents[index];
        let (tool, body_path, registration_path) =
            (old.tool.clone(), old.body_path.clone(), old.registration_path.clone());
        let mut document = self.read(tool, body_path.clone(), registration_path, body, registration, beside);
        document.deleted = deleted;
        self.documents[index] = document;
        self.reindex(index);
        self.mark_changed(&body_path);
    }

    /// The workspace's links index the documents resolve their links in (FBL section 17.3), with the open documents
    /// as they are now in place of what it read of their files; every open document is given it.
    pub fn set_link_index(&mut self, mut index: adp_links::Workspace) {
        for document in &self.documents {
            if let Some(indexed) = crate::links::indexed(document) {
                index.put(indexed);
            }
        }
        let index = Rc::new(index);
        self.link_index = Some(index.clone());
        for document in &mut self.documents {
            document.link_index = Some(index.clone());
        }
    }

    pub fn link_index(&self) -> Option<&Rc<adp_links::Workspace>> {
        self.link_index.as_ref()
    }

    /// Puts the document at `index`, as it is now, in the links index, when there is one.
    fn reindex(&mut self, index: usize) {
        let Some(current) = self.link_index.as_ref() else {
            return;
        };
        let Some(indexed) = crate::links::indexed(&self.documents[index]) else {
            return;
        };
        if current.document(&indexed.path) == Some(&indexed) {
            return;
        }
        let mut updated = (**current).clone();
        updated.put(indexed);
        self.set_link_index(updated);
    }

    /// Applies `edit` to its document and writes what changed to disk; the edit that reverses it, or the refusal
    /// with nothing written.
    pub fn apply(&mut self, edit: &DocumentEdit) -> Result<DocumentEdit, Refusal> {
        let index = self.index_of(&edit.body_path).ok_or_else(|| Refusal::new(NOT_OPEN))?;
        let document = &self.documents[index];
        let mut body = document.body.to_vec();
        let mut registration = document.registration.as_ref().map(|r| r.to_vec());
        let mut layout = Beside::bytes_of(&document.beside.layout);
        let mut identities = Beside::bytes_of(&document.beside.identities);
        let mut inverse_steps = Vec::with_capacity(edit.steps.len());
        for step in &edit.steps {
            let bytes = match step.file {
                EditedFile::Body => &mut body,
                EditedFile::Registration => registration
                    .as_mut()
                    .ok_or_else(|| Refusal::new("The registration file is no longer there."))?,
                EditedFile::LegacyLayout => layout
                    .as_mut()
                    .ok_or_else(|| Refusal::new("The layout file is no longer there."))?,
                EditedFile::LegacyIdentities => identities
                    .as_mut()
                    .ok_or_else(|| Refusal::new("The identities file is no longer there."))?,
            };
            if Fingerprint::of(bytes) != step.before {
                return Err(Refusal::new(DRIFT_UNDO));
            }
            let after = apply_in_order(bytes, &step.splices).map_err(Refusal::new)?;
            inverse_steps.push(EditStep {
                file: step.file,
                splices: inverse(bytes, &step.splices),
                before: Fingerprint::of(&after),
            });
            *bytes = after;
        }
        inverse_steps.reverse();

        let body_path = document.body_path.clone();
        let registration_path = document.registration_path.clone();
        let old_body = document.body.clone();
        let mut beside = document.beside.clone();
        if edit.writes(EditedFile::Body) {
            self.write(&body_path, &body)
                .map_err(|e| Refusal::new(format!("Could not store the change: {e}")))?;
        }
        if edit.writes(EditedFile::Registration)
            && let (Some(path), Some(bytes)) = (&registration_path, &registration)
            && let Err(e) = self.write(path, bytes)
        {
            if edit.writes(EditedFile::Body) {
                // Best effort: put the body back, so the two files still agree.
                let _ = self.write(&body_path, &old_body);
            }
            return Err(Refusal::new(format!("Could not store the position: {e}")));
        }
        let kept = [
            (EditedFile::LegacyLayout, &mut beside.layout, layout),
            (EditedFile::LegacyIdentities, &mut beside.identities, identities),
        ];
        for (kind, file, bytes) in kept {
            if let (true, Some(file), Some(bytes)) = (edit.writes(kind), file, bytes) {
                if let Err(e) = self.write(&file.path, &bytes) {
                    if edit.writes(EditedFile::Body) {
                        // Best effort: put the body back, so the files still agree.
                        let _ = self.write(&body_path, &old_body);
                    }
                    return Err(Refusal::new(format!("Could not store the change: {e}")));
                }
                file.bytes = Rc::from(bytes);
            }
        }
        self.replace(index, Rc::from(body), registration.map(Rc::from), beside, false);
        Ok(DocumentEdit {
            label: edit.label.clone(),
            body_path,
            steps: inverse_steps,
        })
    }

    fn write(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        if self.in_memory {
            return Ok(());
        }
        self.guard.begin(path, bytes);
        let written = adp_documents::text::write_atomically(path, bytes);
        self.guard.end(path);
        written
    }

    /// Reconciles the file at `path`, reported changed on disk, with the document whose body or registration it is
    /// (FBL section 7.3): the store's own write is ignored, a body that holds what the document has needs nothing,
    /// and any other change is read again, a deleted body as an empty document.
    pub fn reconcile(&mut self, path: &Path) -> DiskChange {
        let Some((index, file)) = self.documents.iter().enumerate().find_map(|(i, d)| {
            if same_path(&d.body_path, path) {
                Some((i, EditedFile::Body))
            } else if d.registration_path.as_deref().is_some_and(|r| same_path(r, path)) {
                Some((i, EditedFile::Registration))
            } else if d.beside.layout.as_ref().is_some_and(|f| same_path(&f.path, path)) {
                Some((i, EditedFile::LegacyLayout))
            } else if d.beside.identities.as_ref().is_some_and(|f| same_path(&f.path, path)) {
                Some((i, EditedFile::LegacyIdentities))
            } else {
                None
            }
        }) else {
            // Not a document drawn from a specification: perhaps one a module reads itself.
            let mut change = DiskChange::NotTracked;
            for state in self.modules.values_mut() {
                change = state.reconcile(path);
                if change != DiskChange::NotTracked {
                    break;
                }
            }
            if let DiskChange::Reloaded(body) | DiskChange::Deleted(body) = &change {
                let body = body.clone();
                self.mark_changed(&body);
            }
            return change;
        };
        let disk = fs::read(path).ok();
        if self.guard.is_own_write(path, disk.as_deref()) {
            return DiskChange::OwnWrite;
        }
        let document = &self.documents[index];
        let body_path = document.body_path.clone();
        let (body, registration) = (document.body.clone(), document.registration.clone());
        let mut beside = document.beside.clone();
        match (file, disk) {
            (EditedFile::LegacyLayout | EditedFile::LegacyIdentities, disk) => {
                let held = if file == EditedFile::LegacyLayout {
                    &mut beside.layout
                } else {
                    &mut beside.identities
                };
                if held.as_ref().map(|f| &*f.bytes) == disk.as_deref() {
                    return DiskChange::Unchanged;
                }
                *held = match (held.take(), disk) {
                    (Some(old), Some(bytes)) => Some(LegacyFile {
                        path: old.path,
                        bytes: Rc::from(bytes),
                    }),
                    _ => None,
                };
                let deleted = document.deleted;
                self.replace(index, body, registration, beside, deleted);
                DiskChange::Reloaded(body_path)
            }
            (EditedFile::Body, None) => {
                self.replace(index, Rc::from(Vec::new()), registration, beside, true);
                DiskChange::Deleted(body_path)
            }
            (EditedFile::Body, Some(bytes)) if *bytes == *body => DiskChange::Unchanged,
            (EditedFile::Body, Some(bytes)) => {
                self.replace(index, Rc::from(bytes), registration, beside, false);
                DiskChange::Reloaded(body_path)
            }
            (EditedFile::Registration, disk) if disk.as_deref() == registration.as_deref() => DiskChange::Unchanged,
            (EditedFile::Registration, disk) => {
                let deleted = document.deleted;
                self.replace(index, body, disk.map(Rc::from), beside, deleted);
                DiskChange::Reloaded(body_path)
            }
        }
    }
}
