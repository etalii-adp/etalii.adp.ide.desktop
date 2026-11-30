//! A described tool for a host that draws (etalii.adp spec 095, research R2 and R3; `contracts/described-tool.md`).
//!
//! A host such as the Visual Studio Code extension keeps a document as text, draws what it is told and applies the
//! edits it is given; everything a tool type says of a document comes from its tool description, run by the runtime
//! the desktop host runs it with. [`Host`] is that runtime behind calls that take and give JSON in the shapes such a
//! host's frame holds: a description is loaded from its files as text, and a document, given as its text, answers
//! with its findings, its toolbox, the rows and actions of a selection, its scene and the outcome of an edit.
//!
//! Nothing here knows a transport or a tool type, and no call fails: what cannot be answered is `{ "error": … }`
//! with a sentence for a person. A caller manages no state: a tool is loaded once for the same files, and a
//! document's reading is kept by its texts, so the many calls a frame makes on one text read it once.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adp_atd_check::{Files, Severity};
use adp_atd_runtime::{RuntimeHost, diagram_tool};
use adp_context::{Action, ActionGroup, PropertyEditor, PropertyRow, Shortcut};
use adp_diagram::tool::DiagramTool;
use adp_diagram::{ActionTarget, DiagramProblemLocation, DiagramProblemSeverity, DiagramSession, DiagramWorkspace};
use serde_json::{Map, Value as Json, json};

/// The folder a description's files are named under, and the one a document is.
const DESCRIPTIONS: &str = "/described";
const DOCUMENTS: &str = "/document";

/// A description's files, by name, as the host handed them over.
struct Given(BTreeMap<PathBuf, String>);

impl Files for Given {
    fn read(&self, path: &Path) -> Option<String> {
        self.0.get(path).cloned()
    }

    fn list(&self, folder: &Path) -> Vec<PathBuf> {
        self.0
            .keys()
            .filter(|p| p.parent() == Some(folder) && p.extension().is_some_and(|e| e == "atd"))
            .cloned()
            .collect()
    }
}

/// A described tool, loaded.
struct Loaded {
    handle: String,
    /// The files it was loaded from, as given: the same files give the same tool.
    files: Json,
    tool: Rc<DiagramTool>,
    described: Json,
}

/// A document as it was last read: the texts it was read from, and the workspace and session that hold it.
pub(crate) struct Reading {
    tool: String,
    file_name: String,
    pub(crate) text: String,
    pub(crate) registration: Option<String>,
    pub(crate) workspace: DiagramWorkspace,
    pub(crate) session: DiagramSession,
    pub(crate) body_path: PathBuf,
}

/// The described tools of one host, and the document it last asked about.
pub struct Host {
    runtime: RuntimeHost,
    tools: Vec<Loaded>,
    reading: Option<Reading>,
}

impl Default for Host {
    /// A host with the capabilities the runtime itself provides.
    fn default() -> Self {
        Host::with_runtime(RuntimeHost::default())
    }
}

pub(crate) fn error(sentence: impl Into<String>) -> Json {
    json!({ "error": sentence.into() })
}

impl Host {
    /// A host whose descriptions are given the capabilities and plugins of `runtime`.
    pub fn with_runtime(runtime: RuntimeHost) -> Self {
        Host {
            runtime,
            tools: Vec::new(),
            reading: None,
        }
    }

    /// Loads the description whose files `given` holds (`{ root, files }`: the root file's name, and every file's
    /// text by its name): `{ tool }` with its handle and what it is, or `{ error }`.
    pub fn load(&mut self, given: &Json) -> Json {
        if let Some(loaded) = self.tools.iter().find(|t| &t.files == given) {
            return json!({ "tool": loaded.described });
        }
        let Some(root) = given["root"].as_str() else {
            return error("No description was named.");
        };
        let files = Given(
            given["files"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(name, text)| Some((Path::new(DESCRIPTIONS).join(name), text.as_str()?.to_owned())))
                .collect(),
        );
        let path = Path::new(DESCRIPTIONS).join(root);
        if files.read(&path).is_none() {
            return error(format!("The tool description {root} is not among its files."));
        }
        let checked = adp_atd_check::check(&files, &path);
        let errors: Vec<String> = checked
            .findings
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .map(|f| format!("{} {}", f.code, f.message))
            .collect();
        if !errors.is_empty() {
            return error(format!(
                "The tool description {root} does not check: {}",
                errors.join("; ")
            ));
        }
        let Some(symbols) = checked.symbols.as_ref() else {
            return error(format!("The tool description {root} could not be read."));
        };
        let runtime = match diagram_tool(&checked.description, symbols, &self.runtime) {
            Ok(runtime) => runtime,
            Err(reason) => return error(format!("The tool description {root} cannot be run: {reason}")),
        };
        let kind = checked.description.kind().unwrap_or("diagram").to_owned();
        let handle = format!("tool-{}", self.tools.len() + 1);
        let described = json!({
            "handle": handle,
            "origin": runtime.tool.origin,
            "kind": kind,
            "page": if kind == "diagram" { "canvas" } else { "designer" },
            "displayName": runtime.tool.display_name,
            "missing": runtime.findings.iter().map(|f| f.message.clone()).collect::<Vec<_>>(),
        });
        self.tools.push(Loaded {
            handle,
            files: given.clone(),
            tool: runtime.tool,
            described: described.clone(),
        });
        json!({ "tool": described })
    }

    /// The document `source` holds, read with the tool `handle` names: read anew only when its texts differ from
    /// the last one's.
    fn read(&mut self, handle: &str, source: &Json) -> Result<&mut Reading, Json> {
        let Some(loaded) = self.tools.iter().find(|t| t.handle == handle) else {
            return Err(error("No such tool was loaded."));
        };
        let (Some(file_name), Some(text)) = (source["fileName"].as_str(), source["text"].as_str()) else {
            return Err(error("The document has no name or no text."));
        };
        let registration = source["registration"].as_str();
        let same = self.reading.as_ref().is_some_and(|r| {
            r.tool == handle && r.file_name == file_name && r.text == text && r.registration.as_deref() == registration
        });
        if !same {
            // The name alone: a host may name a document by its whole path.
            let name = Path::new(file_name).file_name().unwrap_or(file_name.as_ref());
            let body_path = Path::new(DOCUMENTS).join(name);
            let registration_path = body_path.with_extension("adp");
            let mut workspace = DiagramWorkspace::in_memory(DOCUMENTS);
            let mut session = workspace.open_bytes(
                Rc::clone(&loaded.tool),
                &body_path,
                Some(&registration_path),
                text.as_bytes().to_vec(),
                registration.map(|r| r.as_bytes().to_vec()),
            );
            // A view asks for everything once, as a canvas does when it opens.
            let _ = session.baseline(workspace.documents());
            self.reading = Some(Reading {
                tool: handle.to_owned(),
                file_name: file_name.to_owned(),
                text: text.to_owned(),
                registration: registration.map(str::to_owned),
                workspace,
                session,
                body_path,
            });
        }
        Ok(self.reading.as_mut().expect("read above"))
    }

    /// Everything wrong with the document: the frame's `Finding[]`.
    pub fn findings(&mut self, handle: &str, source: &Json) -> Json {
        let reading = match self.read(handle, source) {
            Ok(reading) => reading,
            Err(error) => return error,
        };
        let documents = reading.workspace.documents();
        let mut found = Vec::new();
        match reading.session.findings(documents) {
            // The specification's own findings carry the line each states.
            Some(findings) => {
                for finding in findings {
                    let mut one = Map::new();
                    // The rule's own code where it states one, as every host names the rule.
                    one.insert("rule".into(), json!(finding.code));
                    one.insert("severity".into(), json!(severity_word(&finding.severity)));
                    one.insert("message".into(), json!(finding.message));
                    one.insert("line".into(), json!(finding.line.map_or(0, |l| (l - 1).max(0))));
                    if let Some(element) = finding.element_ids.first() {
                        one.insert("element".into(), json!(element));
                    }
                    found.push(Json::Object(one));
                }
            }
            None => {
                for problem in reading.session.problems(documents) {
                    let mut one = Map::new();
                    one.insert("rule".into(), json!(problem.rule_id));
                    let severity = match problem.severity {
                        DiagramProblemSeverity::Error => "error",
                        DiagramProblemSeverity::Warning => "warning",
                        DiagramProblemSeverity::Info => "information",
                    };
                    one.insert("severity".into(), json!(severity));
                    one.insert("message".into(), json!(problem.message));
                    let (line, element) = match problem.location {
                        Some(DiagramProblemLocation::Line(line)) => (line.saturating_sub(1), None),
                        Some(DiagramProblemLocation::Element(id)) => (0, Some(id)),
                        Some(DiagramProblemLocation::File { line, .. }) => (line.saturating_sub(1), None),
                        None => (0, None),
                    };
                    one.insert("line".into(), json!(line));
                    if let Some(element) = element {
                        one.insert("element".into(), json!(element));
                    }
                    found.push(Json::Object(one));
                }
            }
        }
        Json::Array(found)
    }

    /// What can be added to the document: the frame's `ToolboxEntry[]`.
    pub fn toolbox(&mut self, handle: &str, source: &Json) -> Json {
        let reading = match self.read(handle, source) {
            Ok(reading) => reading,
            Err(error) => return error,
        };
        Json::Array(
            reading
                .session
                .toolbox(reading.workspace.documents())
                .into_iter()
                .map(|item| {
                    json!({ "id": item.id, "label": item.label, "icon": item.icon, "description": item.description })
                })
                .collect(),
        )
    }

    /// The rows of a selection, or the document's own for an empty one: the frame's `Field[]`.
    pub fn fields(&mut self, handle: &str, source: &Json, selection: &Json) -> Json {
        let reading = match self.read(handle, source) {
            Ok(reading) => reading,
            Err(error) => return error,
        };
        let documents = reading.workspace.documents();
        let ids: Vec<&str> = selection
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Json::as_str)
            .collect();
        let rows = if ids.is_empty() {
            reading.session.diagram_properties(documents)
        } else {
            reading.session.properties(documents, &ids)
        };
        Json::Array(rows.iter().map(field).collect())
    }

    /// What can be done to a selection, or to the document for an empty one: the frame's `Action[]`, the entries of
    /// a submenu among them.
    pub fn actions(&mut self, handle: &str, source: &Json, selection: &Json, options: &Json) -> Json {
        let reading = match self.read(handle, source) {
            Ok(reading) => reading,
            Err(error) => return error,
        };
        let _ = options;
        let target = match selection.as_array().and_then(|s| s.first()).and_then(Json::as_str) {
            Some(id) => ActionTarget::Element(id.to_owned()),
            None => ActionTarget::Canvas { x: 0.0, y: 0.0 },
        };
        let mut flat = Vec::new();
        flatten(
            &reading.session.actions(reading.workspace.documents(), &target),
            &mut flat,
        );
        Json::Array(flat)
    }

    /// What to show of the document: the frame's `Scene`, drawn as the desktop canvas draws it.
    pub fn view(&mut self, handle: &str, source: &Json, options: &Json) -> Json {
        let _ = options;
        let reading = match self.read(handle, source) {
            Ok(reading) => reading,
            Err(error) => return error,
        };
        match scene::draw(reading, options) {
            Ok(drawn) => scene::view(reading, &drawn, options),
            Err(reason) => error(reason),
        }
    }

    /// One call by its name, with its arguments in order, as a transport hands it over: `load` (the files),
    /// `findings`, `toolbox` (the tool, the source), `fields` (and the selection), `actions`, `view` (and the
    /// options), `edit` (the tool, the source, the request, the options, whether it is confirmed).
    pub fn call(&mut self, method: &str, arguments: &Json) -> Json {
        let argument = |index: usize| &arguments[index];
        let tool = argument(0).as_str().unwrap_or_default().to_owned();
        match method {
            "load" => self.load(argument(0)),
            "findings" => self.findings(&tool, argument(1)),
            "toolbox" => self.toolbox(&tool, argument(1)),
            "fields" => self.fields(&tool, argument(1), argument(2)),
            "actions" => self.actions(&tool, argument(1), argument(2), argument(3)),
            "view" => self.view(&tool, argument(1), argument(2)),
            "edit" => self.edit(
                &tool,
                argument(1),
                argument(2),
                argument(3),
                argument(4).as_bool().unwrap_or(false),
            ),
            other => error(format!("There is no call named '{other}'.")),
        }
    }

    /// Applies one request to the document as `source` holds it: the frame's `EditOutcome`. `confirmed` answers an
    /// earlier `confirm`, and a request's `params` an earlier `ask`; nothing of an earlier request is remembered.
    pub fn edit(&mut self, handle: &str, source: &Json, request: &Json, options: &Json, confirmed: bool) -> Json {
        let _ = options;
        // An edit changes the reading it is made on, so it is made on one of its own and leaves none behind.
        self.reading = None;
        let reading = match self.read(handle, source) {
            Ok(reading) => reading,
            Err(error) => return error,
        };
        let outcome = edits::run(reading, request, confirmed);
        self.reading = None;
        outcome
    }
}

mod edits;
mod scene;

/// A finding's severity in the frame's four words.
fn severity_word(severity: &str) -> &'static str {
    match severity {
        "error" => "error",
        "warning" => "warning",
        "hint" => "hint",
        _ => "information",
    }
}

/// A row as the frame's `Field`.
fn field(row: &PropertyRow) -> Json {
    let control = match row.editor {
        PropertyEditor::Line => "text",
        PropertyEditor::Text => "multiline",
        PropertyEditor::Toggle => "toggle",
        PropertyEditor::Choice => "choice",
        PropertyEditor::Slider => "slider",
        PropertyEditor::Tags => "tags",
    };
    let mut one = Map::new();
    one.insert("id".into(), json!(row.id));
    one.insert("label".into(), json!(row.label));
    one.insert("group".into(), json!(row.group));
    one.insert("control".into(), json!(control));
    one.insert("value".into(), json!(row.value));
    if !row.candidates.is_empty() {
        one.insert("options".into(), json!(row.candidates));
    }
    if !row.read_only_reason.is_empty() {
        one.insert("readOnly".into(), json!(row.read_only_reason));
    }
    Json::Object(one)
}

/// The entries of a menu in order, a submenu's own entries in its place.
fn flatten(groups: &[ActionGroup], into: &mut Vec<Json>) {
    for action in groups.iter().flat_map(|g| &g.actions) {
        if action.items.is_empty() {
            into.push(action_json(action));
        } else {
            flatten(&action.items, into);
        }
    }
}

fn action_json(action: &Action) -> Json {
    let mut one = Map::new();
    one.insert("id".into(), json!(action.id));
    one.insert("label".into(), json!(action.label));
    if !action.icon.is_empty() {
        one.insert("icon".into(), json!(action.icon));
    }
    if let Some(shortcut) = &action.shortcut {
        one.insert("shortcut".into(), json!(shortcut_text(shortcut)));
    }
    one.insert("enabled".into(), json!(action.is_available()));
    if !action.is_available() && !action.unavailable_reason.is_empty() {
        one.insert("disabledReason".into(), json!(action.unavailable_reason));
    }
    Json::Object(one)
}

/// "Ctrl+Shift+X": a shortcut as a menu shows it.
fn shortcut_text(shortcut: &Shortcut) -> String {
    let mut parts = Vec::new();
    if shortcut.primary {
        parts.push("Ctrl".to_owned());
    }
    if shortcut.alt {
        parts.push("Alt".to_owned());
    }
    if shortcut.shift {
        parts.push("Shift".to_owned());
    }
    // A key is told by the name a menu shows it by.
    parts.push(if shortcut.key == " " {
        "Space".to_owned()
    } else {
        shortcut.key.clone()
    });
    parts.join("+")
}
