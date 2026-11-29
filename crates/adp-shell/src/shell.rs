//! The window (etalii.adp spec 030, Story 1, tasks T021, T034, T035): the project list when no project is open; with
//! one open, the activity bar, the explorer, the tabs and their editors, the errors and warnings panel and the status
//! bar, in VS Code's sizes and colours. The shell drains the core's events once per frame, follows the disk, and
//! asks before anything it cannot undo. A diagram opens on its canvas (task T055), with the toolbox and the property
//! grid beside it where the standalone host has them (T057): right of the tabs, as two tabs of one pane. A Knowledge
//! designer document opens as its table (T065), with the selected row's values in the property pane and the
//! explorer's entry that adds a relation (T064).

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, OnceLock};

use adp_add::AddTarget;
use adp_context::{Reference, SelectMode, SelectionSource};
use adp_core::state::StateFolder;
use adp_core::{Event, Outcome, Workspace};
use adp_documents::reconcile::CONFLICT_NOTICE;
use adp_documents::{Reconciliation, Resolution, TextFile, reconcile_text};
use adp_hierarchy::{Change, Hierarchy, Kind, Watcher, validate_name};
use adp_problems::{ProblemSet, ProblemStore, Scope};
use adp_projects::{Project, ProjectList};
use eframe::egui::{self, Frame, Margin, RichText, accesskit::Role};

use crate::a11y;
use crate::add_dialog::{AddDialog, DialogOutcome};
use crate::canvas::{DiagramHost, DiagramTab};
use crate::documents::OpenText;
use crate::explorer::{Explorer, Request};
use crate::hierarchy::HierarchyTab;
use crate::highlight::Highlighter;
use adp_diagram::{DiagramDocument, Export};

use crate::ribbon::{Command, ExportButton, Ribbon, Situation};
use crate::table::TableTab;
use crate::theme::{self, Palette};
use crate::validation::ValidationTab;

/// A project open in the window: its tree, kept in step with the disk, and its findings.
struct OpenProject {
    project: Project,
    /// The project's folder as the platform names it, when it is opened through a link: the watcher may report
    /// changes by this name, and they are mapped back to the folder as it was opened.
    real_root: Option<PathBuf>,
    tree: Hierarchy,
    watcher: Option<Watcher>,
    explorer: Explorer,
    problems: Option<ProblemStore>,
    problem_set: Option<ProblemSet>,
}

/// What a tab shows: a text in its editor, a diagram on its canvas, a table, or a page of nested boxes.
// A window holds a handful of tabs, so the text editor's size is not worth a box of its own.
#[allow(clippy::large_enum_variant)]
pub enum Tab {
    Text(OpenText),
    Diagram(Box<DiagramTab>),
    Table(Box<TableTab>),
    Hierarchy(Box<HierarchyTab>),
    /// A tool description run on one of its conformance cases (spec 035, T129).
    Validation(Box<ValidationTab>),
}

impl Tab {
    pub fn text(&self) -> Option<&OpenText> {
        match self {
            Tab::Text(open) => Some(open),
            _ => None,
        }
    }

    pub fn text_mut(&mut self) -> Option<&mut OpenText> {
        match self {
            Tab::Text(open) => Some(open),
            _ => None,
        }
    }

    pub fn diagram(&self) -> Option<&DiagramTab> {
        match self {
            Tab::Diagram(tab) => Some(tab),
            _ => None,
        }
    }

    pub fn diagram_mut(&mut self) -> Option<&mut DiagramTab> {
        match self {
            Tab::Diagram(tab) => Some(tab),
            _ => None,
        }
    }

    pub fn table(&self) -> Option<&TableTab> {
        match self {
            Tab::Table(tab) => Some(tab),
            _ => None,
        }
    }

    pub fn table_mut(&mut self) -> Option<&mut TableTab> {
        match self {
            Tab::Table(tab) => Some(tab),
            _ => None,
        }
    }

    pub fn hierarchy(&self) -> Option<&HierarchyTab> {
        match self {
            Tab::Hierarchy(tab) => Some(tab),
            _ => None,
        }
    }

    pub fn hierarchy_mut(&mut self) -> Option<&mut HierarchyTab> {
        match self {
            Tab::Hierarchy(tab) => Some(tab),
            _ => None,
        }
    }

    pub fn validation(&self) -> Option<&ValidationTab> {
        match self {
            Tab::Validation(tab) => Some(tab),
            _ => None,
        }
    }

    pub fn validation_mut(&mut self) -> Option<&mut ValidationTab> {
        match self {
            Tab::Validation(tab) => Some(tab),
            _ => None,
        }
    }

    /// The file the tab was opened on.
    pub fn path(&self) -> &Path {
        match self {
            Tab::Text(open) => open.file.path(),
            Tab::Diagram(tab) => &tab.path,
            Tab::Table(tab) => &tab.path,
            Tab::Hierarchy(tab) => &tab.path,
            Tab::Validation(tab) => &tab.path,
        }
    }

    pub fn name(&self) -> String {
        match self {
            Tab::Text(open) => open.name(),
            Tab::Diagram(tab) => tab.name(),
            Tab::Table(tab) => tab.name(),
            Tab::Hierarchy(tab) => tab.name(),
            Tab::Validation(tab) => tab.name(),
        }
    }

    pub fn title(&self) -> String {
        match self {
            Tab::Text(open) => open.title(),
            Tab::Diagram(tab) => tab.title(),
            Tab::Table(tab) => tab.title(),
            Tab::Hierarchy(tab) => tab.title(),
            Tab::Validation(tab) => tab.title(),
        }
    }

    /// Whether the tab holds changes that are not on disk; a diagram writes every edit as it is made, and a table
    /// writes its edits behind, by the next frame.
    pub fn is_modified(&self) -> bool {
        self.text().is_some_and(|t| t.editor.buffer.is_modified())
    }
}

/// Which view the side bar shows, chosen on the activity bar as in VS Code; the standalone host's Hierarchy and Search
/// tabs (`WorkspaceShell.tsx`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideView {
    Explorer,
    Search,
}

/// What the search view says: the standalone host's placeholder at `8b6ccfc` (`SearchPanel.tsx`), which searches
/// nothing yet (P-015, T101).
pub const SEARCH_DESCRIPTION: &str = "Search across your project's files and diagrams.";

/// Which pane beside a diagram is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidePane {
    Toolbox,
    Properties,
}

/// A question the window is waiting on the person to answer.
enum Pending {
    NewFolder {
        parent: String,
        name: String,
        error: Option<String>,
    },
    Rename {
        path: String,
        name: String,
        error: Option<String>,
    },
    Delete {
        path: String,
        question: String,
    },
    CloseUnsaved {
        index: usize,
    },
    /// The explorer's entry that adds a relation to a knowledge file (T064): the question it asks now, committed
    /// under `action_id`, and what has been answered.
    Relate {
        path: PathBuf,
        action_id: String,
        prompt: Box<adp_context::Prompt>,
        value: String,
        text: String,
        error: Option<String>,
    },
    /// The add dialog (T068): a document added to a folder, or a file registered.
    Add(Box<AddDialog>),
}

/// Why an export cannot run for a document with no file yet: its page is written beside the file.
const UNFILED: &str = "Save the diagram first: its page is written beside its file.";

/// The mark on the tab of a diagram opened with the tool run from its tool description, and what it says.
pub const DESCRIBED_MARK: &str = "◇";
pub const DESCRIBED_MARK_HINT: &str = "Run from its description";

/// What a person chose, from the state folder; a window without one has the settings of a first start.
fn settings_of(state: &Option<StateFolder>) -> adp_core::state::Settings {
    state.as_ref().map(StateFolder::load_settings).unwrap_or_default()
}

/// The diagram tool types of the program's catalogue, those a person chose to run from their description switched
/// to it (etalii.adp spec 094).
fn diagram_host(state: &Option<StateFolder>) -> DiagramHost {
    DiagramHost::with_settings(&crate::canvas::vendor_folder(), &settings_of(state))
}

/// The window's state.
pub struct Shell {
    workspace: Workspace,
    events: Receiver<Event>,
    /// The last notice, shown in the status bar.
    notice: Option<String>,
    /// The origins whose fall-back to the original tool has been said (etalii.adp spec 094).
    fell_back_said: std::collections::HashSet<String>,
    /// Events drained so far; for tests.
    pub drained: usize,
    highlighter: Option<Highlighter>,
    state: Option<StateFolder>,
    projects: Option<ProjectList>,
    project: Option<OpenProject>,
    tabs: Vec<Tab>,
    active: usize,
    /// The diagram tool types and each project's diagrams, loaded when a file is first opened.
    diagrams: Option<DiagramHost>,
    /// What asks the platform to open an exported page; the tests give their own.
    open_page: fn(&Path) -> std::io::Result<()>,
    side_pane: SidePane,
    side_view: SideView,
    ribbon: Ribbon,
    pending: Option<Pending>,
    /// The window's title as last sent: sending it asks for a new frame, so it is sent only when it changes.
    title: Option<String>,
    /// The window, known from its first frame, which the watcher wakes when a change on disk arrives.
    window: Arc<OnceLock<egui::Context>>,
}

impl Default for Shell {
    /// A window without per-user state, as the tests use it.
    fn default() -> Self {
        let (workspace, events) = Workspace::open("", Vec::new());
        Self {
            workspace,
            events,
            notice: None,
            fell_back_said: Default::default(),
            drained: 0,
            highlighter: None,
            state: None,
            projects: None,
            project: None,
            tabs: Vec::new(),
            active: 0,
            diagrams: None,
            open_page: crate::platform_open::open,
            side_pane: SidePane::Toolbox,
            side_view: SideView::Explorer,
            ribbon: Ribbon::default(),
            pending: None,
            title: None,
            window: Arc::new(OnceLock::new()),
        }
    }
}

impl Shell {
    /// A window keeping its project list and caches in `state`.
    pub fn with_state(state: StateFolder) -> Self {
        let projects = match ProjectList::load(state.clone()) {
            Ok(list) => Some(list),
            Err(reason) => {
                return Self {
                    notice: Some(reason.0),
                    fell_back_said: Default::default(),
                    state: Some(state),
                    ..Self::default()
                };
            }
        };
        Self {
            projects,
            state: Some(state),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub fn workspace(&self) -> &Workspace {
        &self.workspace
    }

    /// Opens what the command line names: a folder as a project, a file in a tab.
    pub fn open_path(&mut self, path: &Path) {
        if path.is_dir() {
            let added = match &mut self.projects {
                Some(list) => list
                    .projects()
                    .into_iter()
                    .find(|p| p.path.canonicalize().ok() == path.canonicalize().ok())
                    .map(Ok)
                    .unwrap_or_else(|| list.add(path)),
                None => Ok(Project {
                    id: "command-line".into(),
                    name: path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    path: path.to_path_buf(),
                    added_at: 0,
                    opened_at: None,
                }),
            };
            match added {
                Ok(project) => self.open_project(project),
                Err(reason) => self.notice = Some(reason.0),
            }
        } else {
            let path = self.as_opened(path);
            let root = self
                .root()
                .unwrap_or_else(|| path.parent().map(Path::to_path_buf).unwrap_or_default());
            self.open_document(&path, &root);
        }
    }

    fn host(&mut self) -> &mut DiagramHost {
        self.diagrams.get_or_insert_with(|| diagram_host(&self.state))
    }

    /// Opens a file in a tab, or focuses the tab it already has: a diagram that a usable tool type claims, by its
    /// body or its registration, on its canvas, anything else in the text editor.
    pub fn open_document(&mut self, path: &Path, root: &Path) {
        if let Some(index) = self.tabs.iter().position(|t| {
            t.diagram().is_some_and(|d| d.shows(path))
                || t.table().is_some_and(|d| d.shows(path))
                || t.hierarchy().is_some_and(|d| d.shows(path))
        }) {
            self.active = index;
            return;
        }
        // A requirement document - a Markdown file with the envelope, or its registration - opens as its page, ahead of
        // every other owner of its extension (etalii.adp spec 036, research R6).
        if crate::hierarchy::claims(path) {
            match HierarchyTab::open(path) {
                Ok(tab) => {
                    self.notice = Some(format!(
                        "Opened {} as {}",
                        tab.name(),
                        adp_designer_hierarchical_requirement::ORIGIN
                    ));
                    self.tabs.push(Tab::Hierarchy(Box::new(tab)));
                    self.active = self.tabs.len() - 1;
                    return;
                }
                Err(reason) => self.notice = Some(reason),
            }
        }
        // A Knowledge designer document - a knowledge file or its registration - opens as its table.
        if crate::table::claims(path) {
            match TableTab::open_with(
                path,
                root,
                std::rc::Rc::new(crate::project_diagrams::ProjectDiagrams::with_settings(&settings_of(
                    &self.state,
                ))),
            ) {
                Ok(tab) => {
                    self.notice = Some(format!("Opened {} as {}", tab.name(), adp_designer_knowledge::ORIGIN));
                    self.tabs.push(Tab::Table(Box::new(tab)));
                    self.active = self.tabs.len() - 1;
                    return;
                }
                Err(reason) => self.notice = Some(reason),
            }
        }
        if self.host().claims(path) {
            match self.host().open(path, root) {
                Ok(mut tab) => {
                    // The ribbon has the canvas's Zoom In, Zoom Out, Fit to View, Undo and Redo.
                    tab.toolbar_buttons = false;
                    self.notice = Some(format!("Opened {} as {}", tab.name(), tab.opened.origin));
                    // A tool type chosen to run from its description whose described tool could not be built opens
                    // with its original: said once, with the reason (etalii.adp spec 094, FR-011).
                    let origin = tab.opened.origin.clone();
                    if let Some(reason) = self.host().tools.fell_back(&origin).map(str::to_owned)
                        && self.fell_back_said.insert(origin)
                    {
                        self.notice = Some(format!(
                            "Opened {} with its original tool, not the one run from its description: {reason}",
                            tab.name()
                        ));
                    }
                    self.tabs.push(Tab::Diagram(Box::new(tab)));
                    self.active = self.tabs.len() - 1;
                    return;
                }
                Err(reason) => self.notice = Some(reason),
            }
        }
        self.open_text(path, root);
    }

    /// Opens a text file in a tab, or focuses the text tab it already has.
    pub fn open_text(&mut self, path: &Path, root: &Path) {
        if let Some(index) = self
            .tabs
            .iter()
            .position(|t| t.text().is_some_and(|t| t.file.path() == path))
        {
            self.active = index;
            return;
        }
        match OpenText::open(path, root) {
            Ok(open) => {
                self.notice = Some(format!(
                    "{} · {}",
                    open.file.encoding_name(),
                    open.file.line_ending_style()
                ));
                self.tabs.push(Tab::Text(open));
                self.active = self.tabs.len() - 1;
            }
            Err(reason) => self.notice = Some(reason),
        }
    }

    fn root(&self) -> Option<PathBuf> {
        self.project.as_ref().map(|p| p.project.path.clone())
    }

    /// `path` by the open project's folder as it was opened, so the tabs, the explorer and the watcher name a file
    /// alike when the folder was opened through a link; a path outside the project as it is.
    fn as_opened(&self, path: &Path) -> PathBuf {
        let Some(project) = &self.project else {
            return path.to_path_buf();
        };
        let root = &project.project.path;
        if path.starts_with(root) {
            return path.to_path_buf();
        }
        let real_root = project.real_root.as_deref().unwrap_or(root);
        if let Ok(rest) = path.strip_prefix(real_root) {
            return root.join(rest);
        }
        // The path itself may come through a link: its folder as the platform names it, the file's own name kept.
        let real = match (path.parent().and_then(|p| p.canonicalize().ok()), path.file_name()) {
            (Some(parent), Some(name)) => parent.join(name),
            _ => return path.to_path_buf(),
        };
        match real.strip_prefix(real_root) {
            Ok(rest) => root.join(rest),
            Err(_) => path.to_path_buf(),
        }
    }

    fn open_project(&mut self, project: Project) {
        let project = match &mut self.projects {
            Some(list) => match list.open(&project.id) {
                Ok(opened) => opened,
                Err(reason) => {
                    self.notice = Some(reason.0);
                    return;
                }
            },
            None => project,
        };
        let tree = match Hierarchy::scan(&project.path) {
            Ok(tree) => tree,
            Err(e) => {
                self.notice = Some(format!("The folder {} cannot be read: {e}", project.path.display()));
                return;
            }
        };
        let window = Arc::clone(&self.window);
        let watcher = Watcher::start_waking(&project.path, move || {
            if let Some(ctx) = window.get() {
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            }
        })
        .ok();
        let real_root = project.path.canonicalize().ok().filter(|real| *real != project.path);
        let problems = self
            .state
            .clone()
            .map(|state| ProblemStore::load(state, &project.id, &project.path));
        let problem_set = problems.as_ref().map(ProblemStore::get);
        self.notice = Some(format!("Opened {}", project.name));
        let mut explorer = Explorer::default();
        explorer.root = project.path.clone();
        self.project = Some(OpenProject {
            project,
            real_root,
            tree,
            watcher,
            explorer,
            problems,
            problem_set,
        });
    }

    fn close_project(&mut self) {
        if self.tabs.iter().any(Tab::is_modified) {
            self.notice = Some("Save or close the tabs with unsaved changes first.".into());
            return;
        }
        self.tabs.clear();
        self.project = None;
    }

    /// Follows changes on disk: the tree is read again, and each open tab of a changed file is reconciled as the
    /// standalone host does (T058): without unsaved edits the new text takes over, and unsaved edits that differ
    /// from it wait for the person to choose a side.
    fn follow_disk(&mut self) {
        let Some(project) = &mut self.project else { return };
        let Some(watcher) = &project.watcher else { return };
        let changes: Vec<Change> = watcher.changes().try_iter().collect();
        if changes.is_empty() {
            return;
        }
        if let Ok(tree) = Hierarchy::scan(&project.project.path) {
            project.tree = tree;
        }
        let root = project.project.path.clone();
        for change in changes {
            let change = match change {
                Change::Modified(path) => Change::Modified(self.as_opened(&path)),
                Change::Added(path) => Change::Added(self.as_opened(&path)),
                Change::Removed(path) => Change::Removed(self.as_opened(&path)),
                other => other,
            };
            let path = match change {
                Change::Modified(path) | Change::Added(path) => {
                    self.reconcile(&path, &root);
                    path
                }
                Change::Removed(path) => path,
                _ => continue,
            };
            if let Some(host) = &mut self.diagrams {
                let changed = host.reconcile(&path);
                self.diagrams_changed(&changed);
            }
            // A table reads its file again when it changed, and a table it relates to when that one did.
            for table in self.tabs.iter_mut().filter_map(Tab::table_mut) {
                table.changed_on_disk(&path);
            }
            for page in self.tabs.iter_mut().filter_map(Tab::hierarchy_mut) {
                page.changed_on_disk(&path);
            }
            // A validation view checks its description again when one of its files was saved (FR-044).
            for view in self.tabs.iter_mut().filter_map(Tab::validation_mut) {
                view.changed_on_disk(&path);
            }
        }
    }

    /// The diagram tabs of bodies whose documents changed draw them again.
    fn diagrams_changed(&mut self, bodies: &[PathBuf]) {
        for tab in self.tabs.iter_mut().filter_map(Tab::diagram_mut) {
            if bodies.iter().any(|b| tab.shows(b)) {
                tab.changed();
            }
        }
    }

    /// Reconciles the open tab of `path`, if any, with what the file holds now.
    fn reconcile(&mut self, path: &Path, root: &Path) {
        let Some(index) = self
            .tabs
            .iter()
            .position(|t| t.text().is_some_and(|t| t.file.path() == path))
        else {
            return;
        };
        let Ok(disk) = TextFile::open(path) else {
            return;
        };
        let Some(open) = self.tabs[index].text_mut() else {
            return;
        };
        let edited = open.editor.buffer.is_modified().then(|| open.editor.buffer.text());
        match reconcile_text(open.file.content(), edited.as_deref(), Some(disk.content())) {
            Reconciliation::Unchanged | Reconciliation::Deleted => {}
            Reconciliation::TakeOver => {
                if let Ok(reloaded) = OpenText::open(path, root) {
                    self.tabs[index] = Tab::Text(reloaded);
                }
            }
            Reconciliation::Conflict => open.disk = Some(disk),
        }
    }

    /// Settles a tab whose file changed on disk under unsaved edits.
    fn resolve_conflict(&mut self, index: usize, resolution: Resolution) {
        let Some(open) = self.tabs.get_mut(index).and_then(Tab::text_mut) else {
            return;
        };
        let Some(disk) = open.disk.take() else { return };
        match resolution {
            Resolution::LoadDisk => {
                if let Ok(reloaded) = OpenText::open(disk.path(), &open.root) {
                    self.tabs[index] = Tab::Text(reloaded);
                }
            }
            Resolution::KeepMine => open.file = disk,
        }
    }

    fn handle(&mut self, request: Request) {
        let Some(root) = self.root() else { return };
        let name_of = |path: &str| path.rsplit('/').next().unwrap_or(path).to_owned();
        match request {
            Request::Open(path) => self.open_document(&root.join(&path), &root),
            Request::OpenAsText(path) => self.open_text(&root.join(&path), &root),
            Request::NewFolder(parent) => {
                self.pending = Some(Pending::NewFolder {
                    parent,
                    name: String::new(),
                    error: None,
                });
            }
            Request::Rename(path) => {
                self.pending = Some(Pending::Rename {
                    name: name_of(&path),
                    path,
                    error: None,
                });
            }
            Request::Delete(path) => {
                let question = self.delete_question(&path);
                self.pending = Some(Pending::Delete { path, question });
            }
            Request::Validate(path) => self.validate(if root.join(&path).is_dir() {
                Scope::Folder(path)
            } else {
                Scope::File(path)
            }),
            Request::ValidateAll => self.validate(Scope::Project),
            Request::ValidateDescription(path) => self.open_validation(&root.join(&path)),
            Request::Relate(path) => self.start_relate(&root, &root.join(&path)),
            Request::Add(path) => self.start_add(&root, &path),
        }
    }

    /// Opens the validation view of the description `path` belongs to, or focuses the one it has (spec 035, T129).
    pub fn open_validation(&mut self, path: &Path) {
        let checked = adp_atd_check::check(&adp_atd_check::FsFiles, path);
        let root = checked
            .description
            .files
            .first()
            .filter(|_| checked.description.rooted)
            .map(|f| f.path.clone())
            .unwrap_or_else(|| path.to_path_buf());
        if let Some(index) = self
            .tabs
            .iter()
            .position(|t| t.validation().is_some_and(|v| v.shows(&root)))
        {
            self.active = index;
            return;
        }
        match ValidationTab::open(&root) {
            Ok(tab) => {
                self.tabs.push(Tab::Validation(Box::new(tab)));
                self.active = self.tabs.len() - 1;
            }
            Err(reason) => self.notice = Some(reason),
        }
    }

    /// Opens the add dialog on the entry at `path`: a folder to add a document to, or a file to register.
    fn start_add(&mut self, root: &Path, path: &str) {
        let Some(project) = &mut self.project else { return };
        let adds = project.explorer.adds();
        let full = root.join(path);
        let target = if full.is_dir() {
            AddTarget::Folder(full)
        } else {
            AddTarget::File(full)
        };
        match adds.execute(&target) {
            Ok(prompt) => self.pending = Some(Pending::Add(Box::new(AddDialog::new(target, prompt)))),
            Err(reason) => self.notice = Some(reason),
        }
    }

    /// Creates what the add dialog chose; then the explorer selects the registration, its folder and its file opened
    /// on the way, and it is opened as a double click opens it.
    #[allow(clippy::result_large_err)]
    fn add(&mut self, root: &Path, dialog: Box<AddDialog>) -> Result<(), (Pending, String)> {
        let Some(project) = &mut self.project else {
            return Ok(());
        };
        let adds = project.explorer.adds();
        let Some(DialogOutcome::Submit { value, text }) = dialog.submission() else {
            return Err((Pending::Add(dialog), "Choose one first.".to_owned()));
        };
        let created = match adds.commit(&dialog.target, &value, text.as_deref().unwrap_or_default()) {
            Ok(created) => created,
            Err(reason) => return Err((Pending::Add(dialog), reason)),
        };
        if let Ok(tree) = Hierarchy::scan(&project.project.path) {
            project.tree = tree;
        }
        let relative = created
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let mut chain = Vec::new();
        if ancestors_of(&project.tree.children, &relative, &mut chain) {
            project.explorer.expanded.extend(chain);
        }
        project.explorer.selected = Some(relative);
        self.open_document(&created, root);
        Ok(())
    }

    /// The standalone host's question before a delete, which says that it cannot be undone.
    fn delete_question(&self, path: &str) -> String {
        let name = path.rsplit('/').next().unwrap_or(path);
        let node = self.project.as_ref().and_then(|p| p.tree.find(path));
        match node {
            Some(n) if n.kind == Kind::Folder => {
                format!("Delete the folder '{name}' and everything inside it from disk? This cannot be undone.")
            }
            Some(n) => match n.children.len() {
                0 => format!("Delete '{name}' from disk? This cannot be undone."),
                1 => format!("Delete '{name}' and the 1 diagram registered on it from disk? This cannot be undone."),
                count => format!(
                    "Delete '{name}' and the {count} diagrams registered on it from disk? This cannot be undone."
                ),
            },
            None => format!("Delete '{name}' from disk? This cannot be undone."),
        }
    }

    fn validate(&mut self, scope: Scope) {
        let Some(project) = &mut self.project else { return };
        let Some(store) = &mut project.problems else {
            self.notice = Some("Findings are kept only for projects in the project list.".into());
            return;
        };
        match store.validate(&scope, &[&crate::problems::EditorValidator]) {
            Ok(()) => {
                let set = store.get();
                self.notice = Some(format!("Validated: {} errors, {} warnings", set.errors, set.warnings));
                project.problem_set = Some(set);
            }
            Err(e) => self.notice = Some(format!("Validation stopped: {e}")),
        }
    }

    /// Carries out an answered question; returns the error to show when the answer cannot be used.
    // The question is handed back whole, to be asked again with the reason; it is answered once per press.
    #[allow(clippy::result_large_err)]
    fn answer(&mut self, pending: Pending) -> Result<(), (Pending, String)> {
        let Some(root) = self.root() else { return Ok(()) };
        match pending {
            Pending::NewFolder { parent, name, error } => {
                let folder = root.join(&parent);
                if let Err(reason) = validate_name(&name, &folder, None) {
                    return Err((Pending::NewFolder { parent, name, error }, reason));
                }
                std::fs::create_dir(folder.join(name.trim())).map_err(|e| {
                    (
                        Pending::NewFolder {
                            parent: parent.clone(),
                            name: name.clone(),
                            error: None,
                        },
                        e.to_string(),
                    )
                })?;
                if let Some(project) = &mut self.project {
                    project.explorer.expanded.insert(parent);
                }
            }
            Pending::Rename { path, name, error } => {
                let from = root.join(&path);
                let folder = from.parent().map(Path::to_path_buf).unwrap_or_else(|| root.clone());
                let current = from
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if let Err(reason) = validate_name(&name, &folder, Some(&current)) {
                    return Err((Pending::Rename { path, name, error }, reason));
                }
                let to = folder.join(name.trim());
                std::fs::rename(&from, &to).map_err(|e| {
                    (
                        Pending::Rename {
                            path: path.clone(),
                            name: name.clone(),
                            error: None,
                        },
                        e.to_string(),
                    )
                })?;
                // The registrations named after the file follow it, as in the standalone host.
                let registrations: Vec<String> = self
                    .project
                    .as_ref()
                    .and_then(|p| p.tree.find(&path))
                    .map(|n| n.children.iter().map(|c| c.name.clone()).collect())
                    .unwrap_or_default();
                for registration in registrations {
                    if let Some(rest) = registration.strip_prefix(&current) {
                        let _ = std::fs::rename(
                            folder.join(&registration),
                            folder.join(format!("{}{rest}", name.trim())),
                        );
                    }
                }
                for tab in &mut self.tabs {
                    if tab.text().is_some_and(|t| t.file.path() == from)
                        && let Ok(reopened) = OpenText::open(&to, &root)
                    {
                        *tab = Tab::Text(reopened);
                    }
                }
            }
            Pending::Delete { path, .. } => {
                let target = root.join(&path);
                let registrations: Vec<String> = self
                    .project
                    .as_ref()
                    .and_then(|p| p.tree.find(&path))
                    .map(|n| {
                        n.children
                            .iter()
                            .filter(|c| c.kind == Kind::Registration)
                            .map(|c| c.path.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                let result = if target.is_dir() {
                    std::fs::remove_dir_all(&target)
                } else {
                    std::fs::remove_file(&target)
                };
                if let Err(e) = result {
                    self.notice = Some(format!("'{path}' could not be deleted: {e}"));
                    return Ok(());
                }
                for registration in registrations {
                    let _ = std::fs::remove_file(root.join(registration));
                }
                self.tabs.retain(|t| !t.path().starts_with(&target));
                self.active = self.active.min(self.tabs.len().saturating_sub(1));
            }
            Pending::CloseUnsaved { index } => {
                if index < self.tabs.len() {
                    self.tabs.remove(index);
                    self.active = self.active.min(self.tabs.len().saturating_sub(1));
                }
            }
            relate @ Pending::Relate { .. } => return self.relate(&root, relate),
            Pending::Add(dialog) => return self.add(&root, dialog),
        }
        if let Some(project) = &mut self.project
            && let Ok(tree) = Hierarchy::scan(&project.project.path)
        {
            project.tree = tree;
        }
        Ok(())
    }

    /// Starts the explorer's entry that adds a relation to the knowledge file at `path` (the standalone host's
    /// `KnowledgeContextActionProvider`): its first question is the table to relate to.
    fn start_relate(&mut self, root: &Path, path: &Path) {
        let diagrams = crate::project_diagrams::ProjectDiagrams::with_settings(&settings_of(&self.state));
        match adp_designer_knowledge::context_actions::execute(root, path, Some(&diagrams)) {
            Ok(prompt) => {
                self.pending = Some(Pending::Relate {
                    path: path.to_path_buf(),
                    action_id: adp_designer_knowledge::context_actions::RELATE.to_owned(),
                    prompt: Box::new(prompt),
                    value: String::new(),
                    text: String::new(),
                    error: None,
                })
            }
            Err(reason) => self.notice = Some(reason),
        }
    }

    /// Commits one answer of the entry that adds a relation: the next question, or the relation made through the
    /// table's tab - opened when it is not - as one of its edits, shown at once and undone with Ctrl+Z.
    #[allow(clippy::result_large_err)]
    fn relate(&mut self, root: &Path, pending: Pending) -> Result<(), (Pending, String)> {
        use adp_designer_knowledge::context_actions::{self, Commit};
        let Pending::Relate {
            path,
            action_id,
            prompt,
            value,
            text,
            error,
        } = pending
        else {
            return Ok(());
        };
        let diagrams = crate::project_diagrams::ProjectDiagrams::with_settings(&settings_of(&self.state));
        let checked = if value == context_actions::TWO_WAY {
            context_actions::validate(root, &action_id, &text, Some(&diagrams))
        } else if value.is_empty() {
            Err("Choose one first.".to_owned())
        } else {
            context_actions::validate(root, &action_id, &value, Some(&diagrams))
        };
        if let Err(reason) = checked {
            let back = Pending::Relate {
                path,
                action_id,
                prompt,
                value,
                text,
                error,
            };
            return Err((back, reason));
        }
        match context_actions::commit(root, &path, &action_id, &value, &text, Some(&diagrams)) {
            Commit::Asks {
                prompt: next,
                next_action_id,
            } => {
                let text = match &next {
                    adp_context::Prompt::Choice {
                        name_field: Some(field),
                        ..
                    } => field.initial_value.clone(),
                    _ => String::new(),
                };
                self.pending = Some(Pending::Relate {
                    path,
                    action_id: next_action_id,
                    prompt: Box::new(next),
                    value: String::new(),
                    text,
                    error: None,
                });
            }
            Commit::Make { body_path, gesture } => {
                self.open_document(&path, root);
                match self.tabs.get_mut(self.active).and_then(Tab::table_mut) {
                    Some(table) if table.shows(&body_path) => table.raise(gesture),
                    _ => {
                        if let Err(reason) = context_actions::make(&body_path, &gesture) {
                            self.notice = Some(reason);
                        }
                    }
                }
            }
            Commit::Failed(reason) => {
                let back = Pending::Relate {
                    path,
                    action_id,
                    prompt,
                    value,
                    text,
                    error,
                };
                return Err((back, reason));
            }
        }
        Ok(())
    }

    /// Ctrl+S (Cmd+S on macOS) saves the active tab, keeping its encoding and line endings.
    fn save(&mut self, ui: &egui::Ui) {
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) {
            self.save_active();
        }
    }

    /// Saves the active tab when it is text.
    fn save_active(&mut self) {
        if let Some(open) = self.tabs.get_mut(self.active).and_then(Tab::text_mut) {
            self.notice = Some(match open.save() {
                Ok(()) => format!("Saved {}", open.file.path().display()),
                Err(reason) => reason,
            });
        }
    }

    /// Undo and redo from the keyboard, when no editor has the focus: Z with and without Shift, and Y.
    fn shortcuts(&mut self, ui: &egui::Ui) {
        let (undo, redo) = ui.input_mut(|input| {
            let redo = input.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z)
                || input.consume_key(egui::Modifiers::COMMAND, egui::Key::Y);
            let undo = input.consume_key(egui::Modifiers::COMMAND, egui::Key::Z);
            (undo, redo)
        });
        if undo || redo {
            self.history(undo);
        }
    }

    /// Undoes (or redoes) the active tab's last edit: a table's on its session, a diagram's on its project's diagram
    /// history, else the workspace's.
    fn history(&mut self, undo: bool) {
        // A table's edits are its session's, and so are a page's.
        if let Some(table) = self.tabs.get_mut(self.active).and_then(Tab::table_mut) {
            let outcome = if undo { table.undo() } else { table.redo() };
            if let Err(reason) = outcome {
                self.notice = Some(reason);
            }
            return;
        }
        if let Some(page) = self.tabs.get_mut(self.active).and_then(Tab::hierarchy_mut) {
            let outcome = if undo { page.undo() } else { page.redo() };
            if let Err(reason) = outcome {
                self.notice = Some(reason);
            }
            return;
        }
        // A diagram's edits are on its project's diagram history.
        if let Some(root) = self
            .tabs
            .get(self.active)
            .and_then(Tab::diagram)
            .map(|d| d.root.clone())
        {
            let workspace = self.host().workspace(&root);
            let outcome = if undo { workspace.undo() } else { workspace.redo() };
            if let adp_history::Outcome::Refused(reason) = outcome {
                self.notice = Some(reason.0);
            }
            let changed = self.host().take_changed();
            self.diagrams_changed(&changed);
            if let Some(tab) = self.tabs.get_mut(self.active).and_then(Tab::diagram_mut) {
                tab.changed();
            }
            return;
        }
        let outcome = if undo {
            self.workspace.undo()
        } else {
            self.workspace.redo()
        };
        if let Outcome::Refused(reason) = outcome {
            self.notice = Some(reason);
        }
    }

    /// Takes every event the core has sent since the last frame, in order.
    pub fn drain(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.drained += 1;
            if let Event::Notice { message } = event {
                self.notice = Some(message);
            }
        }
    }

    /// Draws one frame.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.window.get_or_init(|| ui.ctx().clone());
        self.drain();
        self.follow_disk();
        self.save(ui);
        if let Some(open) = self.tabs.get_mut(self.active).and_then(Tab::text_mut) {
            open.analyse();
        }
        // A text field has the keyboard: the editor, or a field over or beside a canvas.
        let editor_focused = match self.tabs.get(self.active) {
            Some(Tab::Text(open)) => ui.memory(|m| m.has_focus(open.editor.id())),
            Some(Tab::Diagram(tab)) => ui.memory(|m| m.focused().is_some_and(|f| f != tab.canvas_id())),
            Some(Tab::Table(tab)) => ui.memory(|m| m.focused().is_some_and(|f| f != tab.grid_id())),
            Some(Tab::Hierarchy(tab)) => ui.memory(|m| m.focused().is_some_and(|f| f != tab.id())),
            Some(Tab::Validation(tab)) => ui.memory(|m| m.focused().is_some_and(|f| f != tab.id())),
            None => false,
        };
        if !editor_focused {
            self.shortcuts(ui);
        }
        let theme = theme::current(ui.ctx());
        let palette = Palette::of(&theme);
        let sizes = theme.sizes;
        let title = match &self.project {
            Some(p) => format!("{} - ADP", p.project.name),
            None => "ADP".to_owned(),
        };
        if self.title.as_ref() != Some(&title) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = Some(title);
        }

        self.status_bar(ui, &theme, &palette);
        egui::Panel::left("activity-bar")
            .exact_size(sizes.activity_bar_width)
            .resizable(false)
            .frame(Frame::NONE.fill(palette.activity_bar_background))
            .show(ui, |ui| {
                ui.add_space(8.0);
                if self.project.is_some() {
                    // Back to the projects, drawn as a left chevron rather than taken from a font.
                    let (rect, response) =
                        ui.allocate_exact_size(egui::vec2(sizes.activity_bar_width, 40.0), egui::Sense::click());
                    let colour = if response.hovered() {
                        palette.foreground
                    } else {
                        palette.side_bar_foreground.gamma_multiply(0.7)
                    };
                    let c = rect.center();
                    ui.painter().line(
                        vec![
                            c + egui::vec2(4.0, -8.0),
                            c + egui::vec2(-4.0, 0.0),
                            c + egui::vec2(4.0, 8.0),
                        ],
                        egui::Stroke::new(2.0, colour),
                    );
                    a11y::describe(&response, Role::Button, "Back to projects");
                    if response.on_hover_text("Back to projects").clicked() {
                        self.close_project();
                    }
                    for (view, name, shortcut) in [
                        (SideView::Explorer, "Explorer", "Ctrl+Shift+E"),
                        (SideView::Search, "Search", "Ctrl+Shift+F"),
                    ] {
                        if self.activity(ui, &theme, view, name, shortcut) {
                            self.side_view = view;
                        }
                    }
                }
            });
        // VS Code's keys for its views: Ctrl+Shift+E and Ctrl+Shift+F (Cmd on macOS).
        if self.project.is_some() {
            let views = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
            if ui.input_mut(|i| i.consume_key(views, egui::Key::E)) {
                self.side_view = SideView::Explorer;
            }
            if ui.input_mut(|i| i.consume_key(views, egui::Key::F)) {
                self.side_view = SideView::Search;
            }
        }

        if self.project.is_none() && self.tabs.is_empty() {
            self.projects_page(ui, &theme, &palette);
        } else {
            self.workspace_view(ui, &theme, &palette);
        }
        self.prompt(ui.ctx());
    }

    /// One view's entry on the activity bar, its icon drawn rather than taken from a font, the active one marked by
    /// VS Code's border on its left; whether it was pressed.
    fn activity(
        &self,
        ui: &mut egui::Ui,
        theme: &adp_theme::Theme,
        view: SideView,
        name: &str,
        shortcut: &str,
    ) -> bool {
        let width = theme.sizes.activity_bar_width;
        let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 44.0), egui::Sense::click());
        let active = self.side_view == view;
        let colour = if active || response.hovered() {
            theme::color(theme, &["activityBar.foreground", "foreground"], egui::Color32::WHITE)
        } else {
            theme::color(
                theme,
                &["activityBar.inactiveForeground", "foreground"],
                egui::Color32::GRAY,
            )
        };
        let painter = ui.painter();
        if active {
            let border = theme::color(theme, &["activityBar.activeBorder", "focusBorder"], colour);
            painter.rect_filled(
                egui::Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height())),
                0.0,
                border,
            );
        }
        let c = rect.center();
        let stroke = egui::Stroke::new(1.5, colour);
        match view {
            SideView::Explorer => {
                // Two pages, one behind the other.
                painter.rect_stroke(
                    egui::Rect::from_center_size(c + egui::vec2(2.0, -2.0), egui::vec2(12.0, 15.0)),
                    1.0,
                    stroke,
                    egui::StrokeKind::Middle,
                );
                painter.rect_filled(
                    egui::Rect::from_center_size(c + egui::vec2(-2.0, 2.0), egui::vec2(12.0, 15.0)),
                    1.0,
                    theme::color(
                        theme,
                        &["activityBar.background", "sideBar.background"],
                        egui::Color32::BLACK,
                    ),
                );
                painter.rect_stroke(
                    egui::Rect::from_center_size(c + egui::vec2(-2.0, 2.0), egui::vec2(12.0, 15.0)),
                    1.0,
                    stroke,
                    egui::StrokeKind::Middle,
                );
            }
            SideView::Search => {
                // A magnifying glass.
                painter.circle_stroke(c + egui::vec2(-2.0, -2.0), 6.0, stroke);
                painter.line_segment(
                    [c + egui::vec2(2.5, 2.5), c + egui::vec2(8.0, 8.0)],
                    egui::Stroke::new(2.0, colour),
                );
            }
        }
        a11y::tab(&response, name, active);
        response.on_hover_text(format!("{name} ({shortcut})")).clicked()
    }

    fn status_bar(&mut self, ui: &mut egui::Ui, theme: &adp_theme::Theme, palette: &Palette) {
        let sizes = theme.sizes;
        egui::Panel::bottom("status-bar")
            .exact_size(sizes.status_bar_height)
            .resizable(false)
            .frame(
                Frame::NONE
                    .fill(palette.status_bar_background)
                    .inner_margin(Margin::symmetric(10, 0)),
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    let text =
                        self.notice
                            .as_deref()
                            .unwrap_or(if self.project.is_some() { "" } else { "No project open" });
                    let small = |t: &str| {
                        RichText::new(t.to_owned())
                            .color(palette.status_bar_foreground)
                            .size(sizes.workbench_font - 1.0)
                    };
                    ui.label(small(text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(open) = self
                            .tabs
                            .get(self.active)
                            .and_then(Tab::text)
                            .filter(|o| !o.status.is_empty())
                        {
                            ui.label(small(&open.status));
                        }
                        if let Some(set) = self.project.as_ref().and_then(|p| p.problem_set.as_ref()) {
                            ui.label(small(&format!("{} errors, {} warnings", set.errors, set.warnings)));
                        }
                    });
                });
            });
    }

    fn projects_page(&mut self, ui: &mut egui::Ui, theme: &adp_theme::Theme, palette: &Palette) {
        let mut open = None;
        let mut remove = None;
        let mut add = false;
        egui::CentralPanel::default()
            .frame(
                Frame::NONE
                    .fill(palette.editor_background)
                    .inner_margin(Margin::same(48)),
            )
            .show(ui, |ui| {
                ui.heading(RichText::new("ADP").size(theme.sizes.workbench_font * 2.0));
                ui.label(format!("Desktop host {}", env!("CARGO_PKG_VERSION")));
                ui.add_space(24.0);
                ui.label(
                    RichText::new("PROJECTS")
                        .size(theme.sizes.workbench_font - 2.0)
                        .color(palette.side_bar_title),
                );
                ui.add_space(6.0);
                match &self.projects {
                    None => {
                        ui.label("Open a folder from the command line: adp-desktop <folder>.");
                    }
                    Some(list) => {
                        let projects = list.projects();
                        if projects.is_empty() {
                            ui.label("No projects yet.");
                        }
                        for project in projects {
                            ui.horizontal(|ui| {
                                if ui
                                    .link(&project.name)
                                    .on_hover_text(project.path.display().to_string())
                                    .clicked()
                                {
                                    open = Some(project.clone());
                                }
                                ui.label(RichText::new(project.path.display().to_string()).color(theme::color(
                                    theme,
                                    &["descriptionForeground"],
                                    palette.foreground,
                                )));
                                if ui
                                    .small_button("Remove")
                                    .on_hover_text("Remove from the list; the folder is not touched.")
                                    .clicked()
                                {
                                    remove = Some(project.id.clone());
                                }
                            });
                        }
                        ui.add_space(12.0);
                        add = ui.button("Add project…").clicked();
                    }
                }
            });
        if add && let Some(folder) = rfd::FileDialog::new().set_title("Add a project folder").pick_folder() {
            self.open_path(&folder);
        }
        if let Some(project) = open {
            self.open_project(project);
        }
        if let (Some(id), Some(list)) = (remove, &mut self.projects)
            && let Err(reason) = list.remove(&id)
        {
            self.notice = Some(reason.0);
        }
    }

    /// The buttons of every export a tool type's module offers, each enabled while the active document's module offers it
    /// and the document has a file to stand beside.
    fn export_buttons(&mut self) -> Vec<ExportButton> {
        let exports = self.host().tools.exports();
        let offered = self.active_exports();
        let filed = self.active_document_is_filed();
        exports
            .into_iter()
            .map(|export| {
                let here = offered.iter().any(|o| o.id == export.id);
                ExportButton {
                    unavailable: if !here {
                        Some(export.elsewhere)
                    } else if !filed {
                        Some(UNFILED.to_owned())
                    } else {
                        None
                    },
                    id: export.id,
                    label: export.label,
                    hint: export.hint,
                }
            })
            .collect()
    }

    /// The exports of the active diagram's module, when a diagram is active.
    fn active_exports(&self) -> Vec<Export> {
        // An export reads the document from outside its tool, so it is the one of the module registered for the
        // document's tool type, whichever tool has the document open (etalii.adp spec 094, FR-010).
        let Some(origin) = self.active_document(|document| document.tool().origin.clone()) else {
            return Vec::new();
        };
        self.diagrams
            .as_ref()
            .and_then(|host| host.tools.module(&origin))
            .map(|module| module.exports())
            .unwrap_or_default()
    }

    fn active_document_is_filed(&self) -> bool {
        self.active_document(|document| document.body_path().exists())
            .unwrap_or(false)
    }

    /// `read` of the document of the active diagram tab.
    fn active_document<T>(&self, read: impl FnOnce(&DiagramDocument) -> T) -> Option<T> {
        let tab = self.tabs.get(self.active).and_then(Tab::diagram)?;
        let workspace = self.diagrams.as_ref()?.open_workspace(&tab.root)?;
        workspace.documents().get(&tab.opened.body_path).map(read)
    }

    /// Writes export `id` of the active document beside it and asks the platform to open it, and says where it went
    /// (etalii.adp spec 074, FR-003 to FR-005). Only a file of the same name is replaced; the document and its registration
    /// are left as they are.
    fn run_export(&mut self, id: &str) {
        let Some(export) = self.active_exports().into_iter().find(|e| e.id == id) else {
            return;
        };
        let Some((path, output)) = self.active_document(|document| {
            let output = (export.write)(document);
            let folder = document.body_path().parent().map(Path::to_path_buf).unwrap_or_default();
            (folder.join(&output.file_name), output)
        }) else {
            return;
        };
        self.notice = Some(match std::fs::write(&path, &output.bytes) {
            Err(problem) => format!("{} could not be written: {problem}", path.display()),
            Ok(()) => match (self.open_page)(&path) {
                Ok(()) => format!("Wrote {} and opened it.", path.display()),
                Err(problem) => format!(
                    "Wrote {}. It could not be opened ({problem}), so open it by hand.",
                    path.display()
                ),
            },
        });
    }

    /// What the ribbon shows for the active tab.
    fn situation(&mut self) -> Situation {
        let mut situation = Situation {
            save: Some("Open a file to save it.".to_owned()),
            undo: None,
            redo: None,
            diagram: false,
            selection: None,
            actions: Vec::new(),
            exports: self.export_buttons(),
            described: None,
        };
        match self.tabs.get(self.active) {
            Some(Tab::Text(open)) => {
                situation.save =
                    (!open.editor.buffer.is_modified()).then(|| "There are no changes to save.".to_owned());
            }
            Some(Tab::Table(_)) => situation.save = Some("A table's edits are written as they are made.".to_owned()),
            Some(Tab::Validation(_)) => {
                situation.save = Some("A validation view edits a working copy, which is never written.".to_owned());
            }
            Some(Tab::Hierarchy(tab)) => {
                situation.save = Some("A document's edits are written as they are made.".to_owned());
                // The selected entry's actions, each with its key, as the standalone host's ribbon shows them.
                let actions = tab.actions();
                if !actions.is_empty() {
                    situation.selection = Some(format!("{}#{}", tab.path.display(), tab.selected));
                    situation.actions = vec![adp_context::ActionGroup {
                        actions: actions
                            .into_iter()
                            .map(|a| {
                                let shortcut = adp_context::Shortcut {
                                    key: a.key,
                                    primary: true,
                                    shift: a.shift,
                                    alt: false,
                                };
                                let action = adp_context::Action::new(a.id, a.label)
                                    .with_icon(a.icon)
                                    .with_shortcut(shortcut);
                                if a.unavailable.is_empty() {
                                    action
                                } else {
                                    action.unavailable(a.unavailable)
                                }
                            })
                            .collect(),
                    }];
                }
            }
            Some(Tab::Diagram(tab)) => {
                situation.save = Some("A diagram's edits are written as they are made.".to_owned());
                situation.diagram = true;
                if let Some(host) = self.diagrams.as_mut() {
                    let origin = &tab.opened.origin;
                    if host.tools.has_described(origin) {
                        let name = host
                            .tools
                            .catalogue()
                            .by_origin(origin)
                            .map_or_else(|| origin.clone(), |tool_type| tool_type.display_name.clone());
                        situation.described = Some(crate::ribbon::DescribedChoice {
                            origin: origin.clone(),
                            name,
                            on: host.tools.is_switched(origin),
                        });
                    }
                    let workspace = host.workspace(&tab.root);
                    let availability = workspace.history().availability();
                    situation.undo = (!availability.can_undo).then(|| "There is nothing to undo.".to_owned());
                    situation.redo = (!availability.can_redo).then(|| "There is nothing to redo.".to_owned());
                    if !tab.selection.is_empty() {
                        situation.selection = Some(format!("{}#{}", tab.path.display(), tab.selection.join(",")));
                        situation.actions = tab.selection_actions(workspace);
                    }
                }
            }
            None => {}
        }
        situation
    }

    /// Opens the documents of `origin` with the tool run from its tool description from the next one opened (`on`),
    /// or with its original again, and keeps the choice between runs (etalii.adp spec 094). A diagram already open
    /// keeps the tool it was opened with.
    fn run_from_description(&mut self, origin: &str, on: bool) {
        let host = self.diagrams.get_or_insert_with(|| diagram_host(&self.state));
        host.tools.switch(origin, on);
        let name = host
            .tools
            .catalogue()
            .by_origin(origin)
            .map_or_else(|| origin.to_owned(), |tool_type| tool_type.display_name.clone());
        self.fell_back_said.remove(origin);
        let mut notice = if on {
            format!("The next {name} opens with the tool run from its description.")
        } else {
            format!("The next {name} opens with its original tool.")
        };
        if let Some(state) = &self.state {
            let mut settings = state.load_settings();
            settings.run_from_description(origin, on);
            if let Err(e) = state.save_settings(&settings) {
                notice = format!("{notice} The choice could not be kept for the next start: {e}");
            }
        }
        self.notice = Some(notice);
    }

    /// Carries out what the ribbon was asked.
    fn ribbon_command(&mut self, command: Command) {
        match command {
            Command::Save => self.save_active(),
            Command::New => {
                let folder = self
                    .project
                    .as_ref()
                    .and_then(|p| p.explorer.selected.clone())
                    .filter(|s| self.root().is_some_and(|root| root.join(s).is_dir()))
                    .unwrap_or_default();
                self.handle(Request::Add(folder));
            }
            Command::Undo => self.history(true),
            Command::Redo => self.history(false),
            Command::ZoomIn | Command::ZoomOut | Command::FitToView => {
                if let Some(tab) = self.tabs.get_mut(self.active).and_then(Tab::diagram_mut) {
                    match command {
                        Command::ZoomIn => tab.zoom_by(crate::canvas::ZOOM_STEP, None),
                        Command::ZoomOut => tab.zoom_by(1.0 / crate::canvas::ZOOM_STEP, None),
                        _ => tab.fit(),
                    }
                }
            }
            Command::Export(id) => self.run_export(&id),
            Command::RunFromDescription { origin, on } => self.run_from_description(&origin, on),
            Command::Run(action_id) => {
                if let Some(page) = self.tabs.get_mut(self.active).and_then(Tab::hierarchy_mut) {
                    page.run_action(&action_id);
                    return;
                }
                let Some(root) = self
                    .tabs
                    .get(self.active)
                    .and_then(Tab::diagram)
                    .map(|d| d.root.clone())
                else {
                    return;
                };
                let Some(mut host) = self.diagrams.take() else {
                    return;
                };
                if let Some(tab) = self.tabs.get_mut(self.active).and_then(Tab::diagram_mut) {
                    tab.run_selection_action(host.workspace(&root), &action_id);
                }
                let changed = host.take_changed();
                self.diagrams = Some(host);
                self.diagrams_changed(&changed);
            }
        }
    }

    fn workspace_view(&mut self, ui: &mut egui::Ui, theme: &adp_theme::Theme, palette: &Palette) {
        let sizes = theme.sizes;
        let mut requests = Vec::new();
        if self.project.is_some() {
            let situation = self.situation();
            let mut asked = None;
            egui::Panel::top("ribbon")
                .resizable(false)
                .frame(
                    Frame::NONE
                        .fill(palette.side_bar_background)
                        .stroke(egui::Stroke::new(sizes.border_width, palette.border))
                        .inner_margin(Margin::symmetric(8, 4)),
                )
                .show(ui, |ui| asked = self.ribbon.show(ui, theme, &situation));
            if let Some(command) = asked {
                self.ribbon_command(command);
            }
        }
        if let Some(project) = &mut self.project {
            egui::Panel::left("side-bar")
                .default_size(260.0)
                .min_size(170.0)
                .resizable(true)
                .frame(
                    Frame::NONE
                        .fill(palette.side_bar_background)
                        .stroke(egui::Stroke::new(sizes.border_width, palette.border))
                        .inner_margin(Margin::symmetric(0, 8)),
                )
                .show(ui, |ui| {
                    let view = self.side_view;
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(match view {
                                SideView::Explorer => "EXPLORER",
                                SideView::Search => "SEARCH",
                            })
                            .color(palette.side_bar_title)
                            .size(sizes.workbench_font - 2.0),
                        );
                    });
                    if view == SideView::Search {
                        // The standalone host's placeholder (`PanelPlaceholder`'s empty state): what the view is for.
                        ui.add_space(16.0);
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new("Search").strong().size(sizes.workbench_font));
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(SEARCH_DESCRIPTION)
                                    .color(palette.side_bar_foreground.gamma_multiply(0.8))
                                    .size(sizes.workbench_font - 1.0),
                            );
                        });
                        return;
                    }
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(project.project.name.to_uppercase())
                                .strong()
                                .size(sizes.workbench_font - 2.0),
                        );
                    });
                    requests = project.explorer.show(ui, &project.tree, theme);
                });
        }
        self.diagram_panes(ui, theme, palette);
        if let Some(project) = &mut self.project {
            let mut jump = None;
            egui::Panel::bottom("problems")
                .default_size(140.0)
                .resizable(true)
                .frame(
                    Frame::NONE
                        .fill(theme::color(theme, &["panel.background"], palette.editor_background))
                        .inner_margin(Margin::symmetric(12, 6)),
                )
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("PROBLEMS")
                            .size(sizes.workbench_font - 2.0)
                            .color(palette.side_bar_title),
                    );
                    // To a screen reader the panel is a list named Problems, each finding an item of it (T088).
                    let list = egui::UiBuilder::new()
                        .accessibility_role(Role::List)
                        .accessibility_label("Problems");
                    ui.scope_builder(list, |ui| {
                        if let Some(set) = &project.problem_set {
                            jump = crate::problems::show(ui, set, theme);
                        } else {
                            ui.label("Findings are kept only for projects in the project list.");
                        }
                    });
                    // The panel keeps the height it was dragged to however little it shows: a panel sized by its
                    // content would spring back to the height of one sentence (P-009).
                    ui.allocate_space(ui.available_size());
                });
            if let Some((file, line)) = jump {
                let root = project.project.path.clone();
                self.open_text(&root.join(&file), &root);
                if let Some(open) = self.tabs.get_mut(self.active).and_then(Tab::text_mut) {
                    let offset = open.editor.buffer.offset(line.saturating_sub(1) as usize, 0);
                    open.editor.buffer.set_cursor(offset);
                }
            }
        }
        for request in requests {
            self.handle(request);
        }
        self.follow_links();
        self.tabs_and_editor(ui, theme, palette);
    }

    /// Opens what a link or a backlink followed in a diagram asked for (FBL section 17.5): its document in the tool for
    /// its type, or its tab brought to the front, with the element it names selected.
    fn follow_links(&mut self) {
        let Some((root, path, element)) = self.tabs.iter_mut().find_map(|tab| {
            let diagram = tab.diagram_mut()?;
            let (path, element) = diagram.open_request.take()?;
            Some((diagram.root.clone(), path, element))
        }) else {
            return;
        };
        self.open_document(&path, &root);
        if let (Some(element), Some(diagram)) = (element, self.tabs.get_mut(self.active).and_then(Tab::diagram_mut))
            && diagram.shows(&path)
        {
            diagram.select(vec![element], SelectMode::Replace);
        }
    }

    fn tabs_and_editor(&mut self, ui: &mut egui::Ui, theme: &adp_theme::Theme, palette: &Palette) {
        let sizes = theme.sizes;
        if self.tabs.is_empty() {
            egui::CentralPanel::default()
                .frame(Frame::NONE.fill(palette.editor_background))
                .show(ui, |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.label(RichText::new("Open a file from the explorer.").color(theme::color(
                            theme,
                            &["descriptionForeground"],
                            palette.foreground,
                        )));
                    });
                });
            return;
        }
        let mut close = None;
        egui::Panel::top("tabs")
            .exact_size(sizes.tab_height)
            .resizable(false)
            .frame(Frame::NONE.fill(theme::color(
                theme,
                &["editorGroupHeader.tabsBackground"],
                palette.side_bar_background,
            )))
            .show(ui, |ui| {
                let list = egui::UiBuilder::new()
                    .accessibility_role(Role::TabList)
                    .accessibility_label("Open editors");
                ui.scope_builder(list, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        for (index, open) in self.tabs.iter().enumerate() {
                            let active = index == self.active;
                            let (background, foreground) = if active {
                                (
                                    theme::color(theme, &["tab.activeBackground"], palette.editor_background),
                                    theme::color(theme, &["tab.activeForeground"], palette.foreground),
                                )
                            } else {
                                (
                                    theme::color(theme, &["tab.inactiveBackground"], palette.side_bar_background),
                                    theme::color(theme, &["tab.inactiveForeground"], palette.foreground),
                                )
                            };
                            Frame::NONE
                                .fill(background)
                                .inner_margin(Margin::symmetric(12, 9))
                                .show(ui, |ui| {
                                    let name = open.name();
                                    let tab = ui.add(
                                        egui::Label::new(RichText::new(open.title()).color(foreground))
                                            .sense(egui::Sense::click()),
                                    );
                                    a11y::tab(&tab, &name, active);
                                    if open.is_modified() {
                                        a11y::describe_state(&tab, "Unsaved changes");
                                    }
                                    // A diagram opened with the tool run from its description says so on its tab
                                    // (etalii.adp spec 094, FR-012); one opened with the original has no mark.
                                    if open.diagram().is_some_and(|d| d.described) {
                                        a11y::describe_state(&tab, DESCRIBED_MARK_HINT);
                                        let mark = ui.add(egui::Label::new(
                                            RichText::new(DESCRIBED_MARK).color(foreground).weak(),
                                        ));
                                        a11y::describe(&mark, Role::Label, DESCRIBED_MARK_HINT);
                                        mark.on_hover_text(DESCRIBED_MARK_HINT);
                                    }
                                    if tab.clicked() {
                                        self.active = index;
                                    }
                                    let closer =
                                        ui.add(egui::Button::new(RichText::new("×").color(foreground)).frame(false));
                                    a11y::describe(&closer, Role::Button, &format!("Close {name}"));
                                    if closer.on_hover_text("Close").clicked() {
                                        close = Some(index);
                                    }
                                });
                        }
                    })
                });
            });
        if let Some(index) = close {
            if self.tabs[index].is_modified() {
                self.pending = Some(Pending::CloseUnsaved { index });
            } else {
                self.tabs.remove(index);
                self.active = self.active.min(self.tabs.len().saturating_sub(1));
            }
        }
        if self
            .tabs
            .get(self.active)
            .and_then(Tab::text)
            .is_some_and(|t| t.disk.is_some())
        {
            let mut chosen = None;
            egui::Panel::top("conflict")
                .frame(
                    Frame::NONE
                        .fill(palette.notification_background)
                        .inner_margin(Margin::symmetric(12, 6)),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(CONFLICT_NOTICE).color(palette.notification_foreground));
                        for resolution in [Resolution::LoadDisk, Resolution::KeepMine] {
                            if ui.button(resolution.label()).clicked() {
                                chosen = Some(resolution);
                            }
                        }
                    });
                });
            if let Some(resolution) = chosen {
                self.resolve_conflict(self.active, resolution);
            }
        }
        if let Some(Tab::Table(tab)) = self.tabs.get_mut(self.active) {
            egui::CentralPanel::default()
                .frame(Frame::NONE.fill(palette.editor_background))
                .show(ui, |ui| crate::table::show(ui, tab, theme, palette));
            self.after_table();
            return;
        }
        if let Some(Tab::Validation(tab)) = self.tabs.get_mut(self.active) {
            let mut go_to = None;
            egui::CentralPanel::default()
                .frame(Frame::NONE.fill(palette.editor_background))
                .show(ui, |ui| go_to = crate::validation::show(ui, tab, theme, palette));
            if let Some(notice) = tab.notice.take() {
                self.notice = Some(notice);
            }
            if let Some(place) = go_to {
                let root = self
                    .root()
                    .unwrap_or_else(|| place.file.parent().map(Path::to_path_buf).unwrap_or_default());
                self.open_text(&place.file, &root);
                if let Some(open) = self.tabs.get_mut(self.active).and_then(Tab::text_mut) {
                    let offset = open.editor.buffer.offset(place.line.saturating_sub(1), 0);
                    open.editor.buffer.set_cursor(offset);
                }
            }
            return;
        }
        if let Some(Tab::Hierarchy(tab)) = self.tabs.get_mut(self.active) {
            egui::CentralPanel::default()
                .frame(Frame::NONE.fill(palette.editor_background))
                .show(ui, |ui| crate::hierarchy::show(ui, tab, theme, palette));
            if let Some(notice) = tab.notice.take() {
                self.notice = Some(notice);
            }
            return;
        }
        if let Some(Tab::Diagram(tab)) = self.tabs.get_mut(self.active) {
            let workspace = self
                .diagrams
                .get_or_insert_with(|| diagram_host(&self.state))
                .workspace(&tab.root);
            egui::CentralPanel::default()
                .frame(Frame::NONE.fill(palette.editor_background))
                .show(ui, |ui| tab.show(ui, workspace, theme, palette));
            self.after_canvas();
            return;
        }
        let highlighter = self.highlighter.get_or_insert_with(Highlighter::default);
        let Some(open) = self.tabs.get_mut(self.active).and_then(Tab::text_mut) else {
            return;
        };
        let mut actions = Vec::new();
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(palette.editor_background))
            .show(ui, |ui| match &open.markdown {
                Some((headings, blocks)) => {
                    if !headings.is_empty()
                        && let Some(line) = crate::markdown::outline(ui, headings, theme)
                    {
                        let offset = open.editor.buffer.offset(line - 1, 0);
                        open.editor.buffer.set_cursor(offset);
                        ui.memory_mut(|m| m.request_focus(open.editor.id()));
                    }
                    let blocks = blocks.clone();
                    ui.columns(2, |columns| {
                        open.editor.show(&mut columns[0], theme, highlighter);
                        Frame::NONE
                            .inner_margin(Margin::symmetric(16, 8))
                            .show(&mut columns[1], |ui| {
                                crate::markdown::preview(ui, &blocks, theme);
                            });
                    });
                }
                None if open.editor.language => {
                    actions = crate::atd_client::show(ui, open, theme, highlighter);
                }
                None => {
                    open.editor.show(ui, theme, highlighter);
                }
            });
        let root = open.root.clone();
        for action in actions {
            self.language_action(ui, &root, action);
        }
    }

    /// Carries out what a `.atd` tab's language client asks (spec 035, T105): a definition or reference in another
    /// file opens it at the place; a rename's edits of another file go into its tab, opened for them and left
    /// unsaved, as VS Code leaves them.
    fn language_action(&mut self, ui: &egui::Ui, root: &Path, action: crate::atd_client::Action) {
        match action {
            crate::atd_client::Action::Open { path, line, character } => {
                self.open_text(&path, root);
                if let Some(open) = self.tabs.get_mut(self.active).and_then(Tab::text_mut) {
                    let offset = open.editor.buffer.offset(line, character);
                    open.editor.buffer.set_cursor(offset);
                    ui.memory_mut(|m| m.request_focus(open.editor.id()));
                }
            }
            crate::atd_client::Action::Edit { path, edits } => {
                let active = self.active;
                self.open_text(&path, root);
                if let Some(open) = self.tabs.get_mut(self.active).and_then(Tab::text_mut)
                    && open.file.path() == path
                {
                    crate::atd_client::apply(&mut open.editor.buffer, &edits);
                    open.analyse();
                }
                self.active = active;
            }
        }
    }

    /// What a frame of a canvas changed: its notice in the status bar, its selection the window's, and every other
    /// view of a body it edited drawn again.
    fn after_canvas(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active).and_then(Tab::diagram_mut) else {
            return;
        };
        // An edit that went through takes away the refusal the status bar still shows.
        if std::mem::take(&mut tab.cleared) {
            self.notice = None;
        }
        if let Some(notice) = tab.notice.take() {
            self.notice = Some(notice);
        }
        let document = tab.opened.body_path.display().to_string();
        let references: Vec<Reference> = tab
            .selection
            .iter()
            .map(|element| Reference::Element {
                document: document.clone(),
                element: element.clone(),
            })
            .collect();
        if tab.reported.as_ref() != Some(&tab.selection) {
            tab.reported = Some(tab.selection.clone());
            self.workspace
                .select(references, SelectMode::Replace, SelectionSource::Canvas);
        }
        if let Some(host) = &mut self.diagrams {
            let changed = host.take_changed();
            let active = self.active;
            for (index, tab) in self.tabs.iter_mut().enumerate() {
                if index != active
                    && let Some(tab) = tab.diagram_mut()
                    && changed.iter().any(|b| tab.shows(b))
                {
                    tab.changed();
                }
            }
        }
    }

    /// What a frame of a table changed: its notice in the status bar, and its selected row the window's selection.
    fn after_table(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active).and_then(Tab::table_mut) else {
            return;
        };
        if let Some(notice) = tab.notice.take() {
            self.notice = Some(notice);
        }
        if tab.reported.as_ref() != Some(&tab.selected) {
            tab.reported = Some(tab.selected.clone());
            let references = tab
                .selected
                .iter()
                .map(|row| Reference::Element {
                    document: tab.body_path().display().to_string(),
                    element: row.clone(),
                })
                .collect();
            self.workspace
                .select(references, SelectMode::Replace, SelectionSource::Canvas);
        }
    }

    /// The property grid of the active table: the selected row's values, each edited as the table edits it.
    fn table_pane(&mut self, ui: &mut egui::Ui, theme: &adp_theme::Theme, palette: &Palette) {
        let Some(Tab::Table(tab)) = self.tabs.get_mut(self.active) else {
            return;
        };
        let sizes = theme.sizes;
        egui::Panel::right("table-pane")
            .default_size(280.0)
            .min_size(180.0)
            .resizable(true)
            .frame(
                Frame::NONE
                    .fill(palette.side_bar_background)
                    .stroke(egui::Stroke::new(sizes.border_width, palette.border))
                    .inner_margin(Margin::symmetric(12, 8)),
            )
            .show(ui, |ui| {
                ui.label(
                    RichText::new("PROPERTIES")
                        .size(sizes.workbench_font - 2.0)
                        .color(palette.side_bar_title),
                );
                ui.add_space(8.0);
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| crate::properties::show_row(ui, tab, theme, palette));
            });
    }

    /// The properties pane of the active hierarchy tab: the selected box under its file, and its actions.
    fn hierarchy_pane(&mut self, ui: &mut egui::Ui, theme: &adp_theme::Theme, palette: &Palette) {
        let Some(Tab::Hierarchy(tab)) = self.tabs.get_mut(self.active) else {
            return;
        };
        let sizes = theme.sizes;
        egui::Panel::right("hierarchy-pane")
            .default_size(280.0)
            .min_size(180.0)
            .resizable(true)
            .frame(
                Frame::NONE
                    .fill(palette.side_bar_background)
                    .stroke(egui::Stroke::new(sizes.border_width, palette.border))
                    .inner_margin(Margin::symmetric(12, 8)),
            )
            .show(ui, |ui| {
                ui.label(
                    RichText::new("PROPERTIES")
                        .size(sizes.workbench_font - 2.0)
                        .color(palette.side_bar_title),
                );
                ui.add_space(8.0);
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| crate::hierarchy::properties::show(ui, tab, theme, palette));
            });
    }

    /// The toolbox and the property grid of the active diagram, as two tabs of one pane right of the editor.
    fn diagram_panes(&mut self, ui: &mut egui::Ui, theme: &adp_theme::Theme, palette: &Palette) {
        if matches!(self.tabs.get(self.active), Some(Tab::Table(_))) {
            self.table_pane(ui, theme, palette);
            return;
        }
        if matches!(self.tabs.get(self.active), Some(Tab::Hierarchy(_))) {
            self.hierarchy_pane(ui, theme, palette);
            return;
        }
        let Some(Tab::Diagram(tab)) = self.tabs.get_mut(self.active) else {
            return;
        };
        let sizes = theme.sizes;
        let workspace = self
            .diagrams
            .get_or_insert_with(|| diagram_host(&self.state))
            .workspace(&tab.root);
        let side_pane = &mut self.side_pane;
        egui::Panel::right("diagram-panes")
            .default_size(280.0)
            .min_size(180.0)
            .resizable(true)
            .frame(
                Frame::NONE
                    .fill(palette.side_bar_background)
                    .stroke(egui::Stroke::new(sizes.border_width, palette.border))
                    .inner_margin(Margin::symmetric(12, 8)),
            )
            .show(ui, |ui| {
                let list = egui::UiBuilder::new()
                    .accessibility_role(Role::TabList)
                    .accessibility_label("Diagram panes");
                ui.scope_builder(list, |ui| {
                    ui.horizontal(|ui| {
                        for (pane, label, name) in [
                            (SidePane::Toolbox, "TOOLBOX", "Toolbox"),
                            (SidePane::Properties, "PROPERTIES", "Properties"),
                        ] {
                            let active = *side_pane == pane;
                            let colour = if active {
                                palette.side_bar_title
                            } else {
                                palette.side_bar_title.gamma_multiply(0.6)
                            };
                            let response = ui.add(
                                egui::Label::new(RichText::new(label).size(sizes.workbench_font - 2.0).color(colour))
                                    .sense(egui::Sense::click()),
                            );
                            a11y::tab(&response, name, active);
                            if active {
                                let r = response.rect;
                                ui.painter().line_segment(
                                    [
                                        r.left_bottom() + egui::vec2(0.0, 2.0),
                                        r.right_bottom() + egui::vec2(0.0, 2.0),
                                    ],
                                    egui::Stroke::new(
                                        1.0,
                                        theme::color(theme, &["panelTitle.activeBorder"], palette.focus),
                                    ),
                                );
                            }
                            if response.clicked() {
                                *side_pane = pane;
                            }
                            ui.add_space(12.0);
                        }
                    })
                });
                ui.add_space(8.0);
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| match *side_pane {
                        SidePane::Toolbox => crate::canvas::toolbox::show(ui, tab, workspace, theme, palette),
                        SidePane::Properties => crate::properties::show(ui, tab, workspace, theme, palette),
                    });
            });
    }

    /// Shows the question being asked, if any, as a modal dialog.
    fn prompt(&mut self, ctx: &egui::Context) {
        let Some(mut pending) = self.pending.take() else { return };
        let mut answered = false;
        let mut cancelled = false;
        let title = match &pending {
            Pending::NewFolder { .. } => "New folder",
            Pending::Rename { .. } => "Rename",
            Pending::Delete { .. } => "Delete",
            Pending::CloseUnsaved { .. } => "Unsaved changes",
            Pending::Relate { .. } => "Add relation",
            Pending::Add(_) => "Add",
        };
        // The dialog is named by its title, as a screen reader announces it when it opens (T088).
        let name = match &pending {
            Pending::Add(dialog) => dialog.prompt.title.clone(),
            _ => title.to_owned(),
        };
        let theme = theme::current(ctx);
        let adds = self.project.as_mut().map(|p| p.explorer.adds());
        let id = egui::Id::unique("prompt");
        egui::Modal::new(id)
            .area(egui::Modal::default_area(id).accessible_name(name))
            .show(ctx, |ui| {
                ui.set_width(420.0);
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
                match &mut pending {
                    Pending::NewFolder { name, error, .. } | Pending::Rename { name, error, .. } => {
                        ui.heading(title);
                        let field = ui.text_edit_singleline(name).accessible_name(match title {
                            "Rename" => "New name",
                            _ => "Folder name",
                        });
                        field.request_focus();
                        if let Some(error) = error {
                            ui.colored_label(ui.visuals().error_fg_color, error.as_str());
                        }
                        ui.horizontal(|ui| {
                            answered = ui.button("OK").clicked() || enter;
                            cancelled |= ui.button("Cancel").clicked();
                        });
                    }
                    Pending::Delete { question, .. } => {
                        ui.heading("Delete");
                        ui.label(question.as_str());
                        ui.horizontal(|ui| {
                            answered = ui.button("Delete").clicked();
                            cancelled |= ui.button("Cancel").clicked();
                        });
                    }
                    Pending::Relate {
                        prompt,
                        value,
                        text,
                        error,
                        ..
                    } => {
                        let confirm = relate_prompt(ui, prompt, value, text);
                        if let Some(error) = error {
                            ui.colored_label(ui.visuals().error_fg_color, error.as_str());
                        }
                        ui.horizontal(|ui| {
                            answered = ui.button(confirm).clicked();
                            cancelled |= ui.button("Cancel").clicked();
                        });
                    }
                    Pending::Add(dialog) => {
                        let target = dialog.target.clone();
                        let validate = |name: &str| adds.as_ref().map_or(Ok(()), |a| a.validate(&target, name));
                        match dialog.show(ui, &theme, validate) {
                            Some(DialogOutcome::Submit { .. }) => answered = true,
                            Some(DialogOutcome::Cancel) => cancelled = true,
                            None => {}
                        }
                    }
                    Pending::CloseUnsaved { index } => {
                        let name = self.tabs.get(*index).map(Tab::name).unwrap_or_default();
                        ui.heading("Unsaved changes");
                        ui.label(format!(
                            "'{name}' has changes that are not saved. Close it and lose them?"
                        ));
                        ui.horizontal(|ui| {
                            answered = ui.button("Close without saving").clicked();
                            cancelled |= ui.button("Cancel").clicked();
                        });
                    }
                }
            });
        if cancelled {
            return;
        }
        if !answered {
            self.pending = Some(pending);
            return;
        }
        if let Err((mut back, reason)) = self.answer(pending) {
            match &mut back {
                Pending::NewFolder { error, .. } | Pending::Rename { error, .. } | Pending::Relate { error, .. } => {
                    *error = Some(reason)
                }
                Pending::Add(dialog) => dialog.submit_error = Some(reason),
                _ => {}
            }
            self.pending = Some(back);
        }
    }
}

/// Collects the paths of the entries above `path` in `nodes`, its folders and the file it is registered on; whether
/// it was found.
fn ancestors_of(nodes: &[adp_hierarchy::Node], path: &str, chain: &mut Vec<String>) -> bool {
    for node in nodes {
        if node.path == path {
            return true;
        }
        chain.push(node.path.clone());
        if ancestors_of(&node.children, path, chain) {
            return true;
        }
        chain.pop();
    }
    false
}

/// The body of one question of the entry that adds a relation: the files or the options to choose from, and the
/// name field where the option chosen takes a name. The label of the button that answers it.
fn relate_prompt(ui: &mut egui::Ui, prompt: &adp_context::Prompt, value: &mut String, text: &mut String) -> String {
    use adp_context::Prompt;
    match prompt {
        Prompt::File {
            title,
            confirm_label,
            files,
            pinned,
            empty_message,
            ..
        } => {
            ui.heading(title);
            for option in pinned.iter().chain(files) {
                let label = if option.label == option.id {
                    option.label.clone()
                } else {
                    format!("{} ({})", option.label, option.id)
                };
                if ui.selectable_label(*value == option.id, label).clicked() {
                    *value = option.id.clone();
                }
            }
            if files.is_empty() {
                ui.label(RichText::new(empty_message).small());
            }
            confirm_label.clone()
        }
        Prompt::Choice {
            title,
            confirm_label,
            options,
            name_field,
            ..
        } => {
            ui.heading(title);
            for option in options {
                if ui.radio(*value == option.id, &option.label).clicked() {
                    *value = option.id.clone();
                    if text.is_empty() && !option.suggested_value.is_empty() {
                        *text = option.suggested_value.clone();
                    }
                }
            }
            let chosen = options.iter().find(|o| o.id == *value);
            if let Some(field) = name_field {
                match chosen.filter(|o| !o.name_suppressed_reason.is_empty()) {
                    Some(option) => {
                        ui.label(RichText::new(&option.name_suppressed_reason).small());
                    }
                    None => {
                        let label = ui.label(&field.label);
                        ui.text_edit_singleline(text).labelled_by(label.id);
                    }
                }
            }
            confirm_label.clone()
        }
        _ => "OK".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::MarkLevel;
    use adp_context::{Reference, SelectMode, SelectionSource};

    impl Shell {
        /// The text tab at `index`.
        fn text(&mut self, index: usize) -> &mut OpenText {
            self.tabs[index].text_mut().expect("a text tab")
        }
    }

    /// One headless frame, as the window would draw it.
    fn frame(ctx: &egui::Context, shell: &mut Shell) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0))),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| shell.show(ui)).textures_delta.clear();
    }

    /// A linked node's "Open linked element" opens the map it links to, in a tab of its own, with the node it names
    /// selected (etalii.adp spec 089; FBL section 17.5), and opening either map writes neither.
    #[test]
    fn following_a_link_opens_its_target_with_the_element_selected() {
        let folder = tempfile::tempdir().unwrap();
        let ideas = "<map version=\"freeplane 1.11.5\">\n<node TEXT=\"Ideas\" ID=\"ID_1\">\n<attribute NAME=\"adp-id\" VALUE=\"m8c1u4wa\"/>\n<node TEXT=\"Target\" ID=\"ID_2\">\n<attribute NAME=\"adp-link\" VALUE=\"$o7h3r0ne@other.mm#ID_o2.text=Target\"/>\n</node>\n</node>\n</map>\n";
        let other = "<map version=\"freeplane 1.11.5\">\n<node TEXT=\"Other\" ID=\"ID_o1\">\n<attribute NAME=\"adp-id\" VALUE=\"o7h3r0ne\"/>\n<node TEXT=\"Target\" ID=\"ID_o2\"/>\n</node>\n</map>\n";
        std::fs::write(folder.path().join("ideas.mm"), ideas).unwrap();
        std::fs::write(folder.path().join("other.mm"), other).unwrap();
        let mut shell = Shell::default();
        shell.open_path(folder.path());
        shell.handle(Request::Open("ideas.mm".into()));
        let ctx = egui::Context::default();
        theme::install(&ctx);
        frame(&ctx, &mut shell);

        let active = shell.active;
        let root = shell.tabs[active].diagram().unwrap().root.clone();
        let mut host = shell.diagrams.take().unwrap();
        let tab = shell.tabs[active].diagram_mut().unwrap();
        tab.run_action(
            host.workspace(&root),
            adp_diagram::ActionTarget::Element("ID_2".into()),
            adp_diagram::link_actions::OPEN_LINKED,
        );
        assert!(tab.open_request.is_some(), "{:?}", tab.notice);
        shell.diagrams = Some(host);
        frame(&ctx, &mut shell);

        assert_eq!(shell.tabs.len(), 2);
        let opened = shell.tabs[shell.active]
            .diagram()
            .expect("the target opens on its canvas");
        assert!(opened.opened.body_path.ends_with("other.mm"));
        assert_eq!(opened.selection, ["ID_o2"]);
        assert_eq!(std::fs::read_to_string(folder.path().join("ideas.mm")).unwrap(), ideas);
        assert_eq!(std::fs::read_to_string(folder.path().join("other.mm")).unwrap(), other);
    }

    /// A person who opens a document keeps today's tool (etalii.adp spec 067, FR-010): the Databricks and Wardley map
    /// descriptions read on declared bindings, and the documents they read still open on the modules, whatever the
    /// descriptions say, and validating is no part of opening.
    #[test]
    fn a_persons_document_keeps_todays_tool_whatever_its_description_binds() {
        let vendored = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../vendor/etalii.adp/definitions/diagrams/conformance");
        for (origin, case, registration) in [
            ("databricks/bundle", "databricks-bundle/lakehouse", "databricks.adp"),
            ("databricks/job", "databricks-job/nightly-ingest", "nightly-ingest.adp"),
            (
                "databricks/pipeline",
                "databricks-pipeline/lakehouse",
                "databricks.pipeline.adp",
            ),
            (
                "wardley/map",
                "wardley-map/strategy-vocabulary",
                "strategy-vocabulary.adp",
            ),
        ] {
            let folder = tempfile::tempdir().unwrap();
            for entry in std::fs::read_dir(vendored.join(case)).unwrap().flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if entry.path().is_file() && !name.starts_with("after-") && !name.ends_with(".json")
                    || name.ends_with(".identities.json")
                {
                    std::fs::copy(entry.path(), folder.path().join(&*name)).unwrap();
                }
            }
            let mut shell = Shell::default();
            shell.open_path(folder.path());
            shell.handle(Request::Open(registration.into()));
            let tab = shell
                .tabs
                .first()
                .and_then(Tab::diagram)
                .expect("the document opens on its canvas");
            assert_eq!(tab.opened.origin, origin);
            assert!(tab.session.module_view().is_some(), "{origin} opens on its module");
        }
    }

    #[test]
    fn a_frame_draws_and_drains_the_cores_events_in_order() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut shell = Shell::default();
        frame(&ctx, &mut shell);
        assert_eq!(shell.drained, 0);
        shell
            .workspace()
            .select(vec![Reference::Project], SelectMode::Replace, SelectionSource::Explorer);
        // The event is sent before the call returns, so the next frame sees it.
        frame(&ctx, &mut shell);
        assert_eq!(shell.drained, 1);
    }

    #[test]
    fn undo_with_nothing_to_undo_says_so_in_the_status_bar() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut shell = Shell::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0))),
            events: vec![egui::Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            ..Default::default()
        };
        ctx.run_ui(input, |ui| shell.show(ui)).textures_delta.clear();
        assert_eq!(shell.notice.as_deref(), Some("There is nothing to undo."));
    }

    #[test]
    fn ctrl_s_saves_the_active_tab_with_its_line_endings_and_says_so() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("notes.md");
        std::fs::write(&path, "one\r\ntwo\r\n").unwrap();
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut shell = Shell::default();
        shell.open_path(&path);
        shell.text(0).editor.buffer.insert("zero\r\n");
        assert!(
            shell.text(0).editor.buffer.is_modified(),
            "the tab shows its unsaved edit"
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"one\r\ntwo\r\n",
            "nothing is written before Ctrl+S"
        );

        ctx.run_ui(ctrl(egui::Key::S), |ui| shell.show(ui))
            .textures_delta
            .clear();
        assert_eq!(std::fs::read(&path).unwrap(), b"zero\r\none\r\ntwo\r\n");
        assert!(!shell.text(0).editor.buffer.is_modified(), "the tab is saved");
        assert_eq!(shell.notice, Some(format!("Saved {}", path.display())));
    }

    #[test]
    fn a_json_file_is_checked_against_its_schema_and_its_findings_are_marked() {
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules/editors/json/tests/examples");
        let mut shell = Shell::default();
        shell.open_path(&examples.join("service-broken.json"));
        let open = shell.text(0);
        open.analyse();
        assert!(
            open.editor.marks.iter().any(|m| m.level == MarkLevel::Error),
            "{:?}",
            open.editor.marks
        );
        assert!(!open.status.starts_with("No schema"), "{}", open.status);
    }

    #[test]
    fn a_file_changed_on_disk_takes_over_a_clean_tab_and_waits_for_a_choice_under_unsaved_edits() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("notes.md");
        std::fs::write(
            &path, "one
",
        )
        .unwrap();
        let mut shell = Shell::default();
        shell.open_path(&path);
        let root = shell.text(0).root.clone();

        std::fs::write(
            &path, "two
",
        )
        .unwrap();
        shell.reconcile(&path, &root);
        assert_eq!(
            shell.text(0).editor.buffer.text(),
            "two
",
            "a clean tab takes the new text over"
        );

        shell.text(0).editor.buffer.insert("mine ");
        std::fs::write(
            &path, "three
",
        )
        .unwrap();
        shell.reconcile(&path, &root);
        assert!(shell.text(0).disk.is_some(), "unsaved edits wait for the person");
        shell.resolve_conflict(0, Resolution::KeepMine);
        assert!(shell.text(0).editor.buffer.is_modified(), "the edits stay, unsaved");
        assert_eq!(
            shell.text(0).file.content(),
            "three
",
            "over the new text"
        );

        std::fs::write(
            &path, "four
",
        )
        .unwrap();
        shell.reconcile(&path, &root);
        shell.resolve_conflict(0, Resolution::LoadDisk);
        assert_eq!(
            shell.text(0).editor.buffer.text(),
            "four
"
        );
        assert!(!shell.text(0).editor.buffer.is_modified());

        std::fs::write(
            &path, "four
",
        )
        .unwrap();
        shell.reconcile(&path, &root);
        assert_eq!(
            shell.text(0).editor.buffer.text(),
            "four
",
            "a clean tab takes over other line endings, so its next save keeps them"
        );
    }

    #[test]
    fn a_project_opens_with_its_tree_and_its_files_open_in_tabs_once() {
        let state = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a.md"), "# A\n").unwrap();
        std::fs::create_dir(folder.path().join("docs")).unwrap();
        let mut shell = Shell::with_state(StateFolder::at(state.path()));
        shell.open_path(folder.path());
        let names: Vec<String> = shell
            .project
            .as_ref()
            .unwrap()
            .tree
            .children
            .iter()
            .map(|n| n.name.clone())
            .collect();
        assert_eq!(names, ["docs", "a.md"]);
        shell.handle(Request::Open("a.md".into()));
        shell.handle(Request::Open("a.md".into()));
        assert_eq!(shell.tabs.len(), 1);
        // The project is in the list for the next start.
        assert_eq!(
            ProjectList::load(StateFolder::at(state.path()))
                .unwrap()
                .projects()
                .len(),
            1
        );
    }

    #[test]
    fn a_command_line_of_a_folder_and_files_opens_the_project_with_the_files_in_tabs() {
        // As `adp-desktop <folder> <file>...` opens it, which the memory probe of SC-007 does (spec 030, T091).
        let state = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a.md"), "# A\n").unwrap();
        std::fs::write(folder.path().join("b.json"), "{}\n").unwrap();
        let mut shell = Shell::with_state(StateFolder::at(state.path()));
        for path in [
            folder.path().to_path_buf(),
            folder.path().join("a.md"),
            folder.path().join("b.json"),
        ] {
            shell.open_path(&path);
        }
        assert!(shell.project.is_some());
        assert_eq!(shell.tabs.len(), 2);
        assert_eq!(shell.active, 1);
    }

    #[test]
    fn new_folder_rename_and_delete_follow_the_standalone_hosts_rules() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("ideas.mm"), "<map/>").unwrap();
        std::fs::write(folder.path().join("ideas.mm.adp"), "freeplane/mindmap\n").unwrap();
        let mut shell = Shell::default();
        shell.open_path(folder.path());

        assert!(
            shell
                .answer(Pending::NewFolder {
                    parent: String::new(),
                    name: "a/b".into(),
                    error: None
                })
                .is_err()
        );
        assert!(
            shell
                .answer(Pending::NewFolder {
                    parent: String::new(),
                    name: "notes".into(),
                    error: None
                })
                .is_ok()
        );
        assert!(folder.path().join("notes").is_dir());

        assert!(
            shell
                .answer(Pending::Rename {
                    path: "ideas.mm".into(),
                    name: "plans.mm".into(),
                    error: None
                })
                .is_ok()
        );
        assert!(folder.path().join("plans.mm").is_file());
        assert!(
            folder.path().join("plans.mm.adp").is_file(),
            "the registration follows its file"
        );

        assert_eq!(
            shell.delete_question("plans.mm"),
            "Delete 'plans.mm' and the 1 diagram registered on it from disk? This cannot be undone."
        );
        assert!(
            shell
                .answer(Pending::Delete {
                    path: "plans.mm".into(),
                    question: String::new()
                })
                .is_ok()
        );
        assert!(!folder.path().join("plans.mm").exists());
        assert!(!folder.path().join("plans.mm.adp").exists());
    }

    #[test]
    fn validate_all_fills_the_problems_panel() {
        let state = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("broken.json"), "{ \"a\": 1, }").unwrap();
        let mut shell = Shell::with_state(StateFolder::at(state.path()));
        shell.open_path(folder.path());
        shell.handle(Request::ValidateAll);
        let set = shell.project.as_ref().unwrap().problem_set.as_ref().unwrap();
        assert_eq!(set.errors, 1);
        assert_eq!(set.problems[0].finding.file, "broken.json");
    }

    /// A project holding a causal loop diagram with its registration, and a dependency graph, with an opener that says
    /// what it was asked and is told to fail or not.
    fn export_project() -> (tempfile::TempDir, Shell) {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(
            folder.path().join("loop.cld"),
            "causal-loop 1\r\nvariable a \"A\"\r\nvariable b \"B\"\r\nlink a -> b +\r\nlink b -> a +\r\n",
        )
        .unwrap();
        std::fs::write(folder.path().join("loop.adp"), "systems/causal-loop-diagram\r\n").unwrap();
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../adp-diagram/tests/fixtures/dependency-graph/example-1");
        for name in ["services.adp", "services.dgr"] {
            std::fs::copy(fixtures.join(name), folder.path().join(name)).unwrap();
        }
        let mut shell = Shell::default();
        shell.open_path(folder.path());
        (folder, shell)
    }

    fn export_button(shell: &mut Shell) -> ExportButton {
        let situation = shell.situation();
        assert_eq!(situation.exports.len(), 1, "one export is offered in all");
        situation.exports[0].clone()
    }

    fn pages(folder: &Path) -> Vec<String> {
        let mut pages: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".html"))
            .collect();
        pages.sort();
        pages
    }

    fn opens_nothing(_: &Path) -> std::io::Result<()> {
        Ok(())
    }

    fn opener_missing(_: &Path) -> std::io::Result<()> {
        Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no opener"))
    }

    #[test]
    fn the_export_button_is_there_for_any_document_and_says_why_it_cannot_run() {
        let (_folder, mut shell) = export_project();
        let reason = "Open a causal loop diagram to export its flow page.";
        let button = export_button(&mut shell);
        assert_eq!(button.label, "Export flow page");
        assert_eq!(button.unavailable.as_deref(), Some(reason), "no document open");

        shell.handle(Request::Open("services.dgr".into()));
        assert_eq!(
            export_button(&mut shell).unavailable.as_deref(),
            Some(reason),
            "another tool type"
        );

        shell.handle(Request::Open("loop.adp".into()));
        assert_eq!(export_button(&mut shell).unavailable, None);
    }

    #[test]
    fn the_export_writes_the_page_beside_the_diagram_opens_it_and_touches_nothing_else() {
        let (folder, mut shell) = export_project();
        shell.open_page = opens_nothing;
        shell.handle(Request::Open("loop.adp".into()));
        let body = std::fs::read(folder.path().join("loop.cld")).unwrap();
        let registration = std::fs::read(folder.path().join("loop.adp")).unwrap();
        let id = export_button(&mut shell).id;
        shell.ribbon_command(Command::Export(id));

        let pages = pages(folder.path());
        assert_eq!(pages.len(), 1, "{pages:?}");
        assert!(
            pages[0].starts_with("loop {") && pages[0].ends_with("}.html"),
            "{pages:?}"
        );
        let page = std::fs::read_to_string(folder.path().join(&pages[0])).unwrap();
        assert!(page.contains("<h1>loop</h1>"));
        assert_eq!(std::fs::read(folder.path().join("loop.cld")).unwrap(), body);
        assert_eq!(std::fs::read(folder.path().join("loop.adp")).unwrap(), registration);
        let notice = shell.notice.clone().unwrap();
        assert!(notice.contains(&pages[0]) && notice.contains("opened"), "{notice}");

        // Within the same minute the page is replaced, and an unrelated file with another name is left as it is.
        std::fs::write(folder.path().join("loop {2020-01-01 00.00}.html"), "kept").unwrap();
        std::fs::write(folder.path().join(&pages[0]), "stale").unwrap();
        let id = export_button(&mut shell).id;
        shell.ribbon_command(Command::Export(id));
        assert_eq!(
            std::fs::read_to_string(folder.path().join("loop {2020-01-01 00.00}.html")).unwrap(),
            "kept"
        );
        assert!(
            std::fs::read_dir(folder.path())
                .unwrap()
                .map(|e| e.unwrap().path())
                .any(|p| {
                    p.extension().is_some_and(|e| e == "html")
                        && std::fs::read_to_string(&p).unwrap().contains("<h1>loop</h1>")
                })
        );
    }

    #[test]
    fn an_opener_that_fails_still_leaves_the_page_and_says_where_it_is() {
        let (folder, mut shell) = export_project();
        shell.open_page = opener_missing;
        shell.handle(Request::Open("loop.adp".into()));
        let id = export_button(&mut shell).id;
        shell.ribbon_command(Command::Export(id));
        let pages = pages(folder.path());
        assert_eq!(pages.len(), 1);
        let notice = shell.notice.clone().unwrap();
        assert!(notice.contains(&pages[0]) && notice.contains("by hand"), "{notice}");
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_written_writes_nothing_and_says_why() {
        use std::os::unix::fs::PermissionsExt;
        let (folder, mut shell) = export_project();
        shell.open_page = opens_nothing;
        shell.handle(Request::Open("loop.adp".into()));
        let id = export_button(&mut shell).id;
        std::fs::set_permissions(folder.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
        shell.ribbon_command(Command::Export(id));
        std::fs::set_permissions(folder.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(pages(folder.path()).is_empty());
        assert!(shell.notice.clone().unwrap().contains("could not be written"));
    }

    #[test]
    fn a_diagram_whose_file_is_gone_cannot_be_exported() {
        let (folder, mut shell) = export_project();
        shell.handle(Request::Open("loop.adp".into()));
        std::fs::remove_file(folder.path().join("loop.cld")).unwrap();
        assert_eq!(export_button(&mut shell).unavailable.as_deref(), Some(UNFILED));
    }

    #[test]
    fn the_ribbon_says_what_applies_and_runs_the_selections_menu_and_undo() {
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../adp-diagram/tests/fixtures/dependency-graph/example-1");
        let folder = tempfile::tempdir().unwrap();
        for name in ["services.adp", "services.dgr"] {
            std::fs::copy(fixtures.join(name), folder.path().join(name)).unwrap();
        }
        std::fs::write(folder.path().join("notes.md"), "# Notes\n").unwrap();
        let body = folder.path().join("services.dgr");
        let original = std::fs::read_to_string(&body).unwrap();
        let mut shell = Shell::default();
        shell.open_path(folder.path());

        // Nothing open: nothing to save, and View has no diagram.
        let situation = shell.situation();
        assert_eq!(situation.save.as_deref(), Some("Open a file to save it."));
        assert!(!situation.diagram);

        // A text with an edit can be saved; one without cannot.
        shell.handle(Request::Open("notes.md".into()));
        assert_eq!(shell.situation().save.as_deref(), Some("There are no changes to save."));

        // A diagram: View zooms it, and its history says when there is nothing to undo.
        shell.handle(Request::Open("services.dgr".into()));
        let ctx = egui::Context::default();
        theme::install(&ctx);
        frame(&ctx, &mut shell);
        assert!(
            !shell.tabs[shell.active].diagram().unwrap().toolbar_buttons,
            "the ribbon has the canvas's buttons"
        );
        let situation = shell.situation();
        assert!(situation.diagram);
        assert_eq!(situation.undo.as_deref(), Some("There is nothing to undo."));
        assert!(situation.selection.is_none() && situation.actions.is_empty());
        let zoom = shell.tabs[shell.active].diagram().unwrap().view.zoom;
        shell.ribbon_command(Command::ZoomIn);
        let zoomed = shell.tabs[shell.active].diagram().unwrap().view.zoom;
        assert!(
            (zoomed / zoom - crate::canvas::ZOOM_STEP).abs() < 1e-9,
            "{zoom} to {zoomed}"
        );

        // The contextual groups are the selection's menu, and run as the context menu runs them.
        let active = shell.active;
        shell.tabs[active]
            .diagram_mut()
            .unwrap()
            .select(vec!["api-gateway".into()], SelectMode::Replace);
        let situation = shell.situation();
        let actions: Vec<_> = situation.actions.iter().flat_map(|g| g.actions.iter()).collect();
        assert!(!actions.is_empty(), "the selection's menu");
        let delete = actions.iter().find(|a| a.label == "Remove").expect("Remove").id.clone();
        shell.ribbon_command(Command::Run(delete));
        // It asks first, as from the context menu; the confirmation is answered as its dialog would.
        let root = shell.tabs[active].diagram().unwrap().root.clone();
        let mut host = shell.diagrams.take().unwrap();
        let tab = shell.tabs[active].diagram_mut().unwrap();
        assert!(tab.prompt.is_some(), "Remove asks first");
        tab.answer(host.workspace(&root), Some(""));
        shell.diagrams = Some(host);
        frame(&ctx, &mut shell);
        assert!(
            !std::fs::read_to_string(&body).unwrap().contains("api-gateway"),
            "the ribbon's Delete deleted it"
        );
        assert!(shell.situation().undo.is_none(), "and it can be undone");
        shell.ribbon_command(Command::Undo);
        assert_eq!(
            std::fs::read_to_string(&body).unwrap(),
            original,
            "the ribbon's Undo undid it"
        );
    }

    /// Story 4, scenario 4 (spec 035, T122): a mind map a person opens keeps the tool it has today, beside a
    /// description of its type and the validation view of that description, and validating writes none of its files.
    #[test]
    fn a_document_keeps_its_tool_beside_a_description_of_its_type_and_validation_writes_none_of_its_files() {
        let diagrams = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/etalii.adp/definitions/diagrams");
        let folder = tempfile::tempdir().unwrap();
        for name in ["mindmap.atd", "mindmap.notation.atd", "mindmap.freeplane.atd"] {
            std::fs::copy(diagrams.join(name), folder.path().join(name)).unwrap();
        }
        let case = diagrams.join("conformance/mindmap/example-1");
        let cases = folder.path().join("conformance/mindmap/example-1");
        std::fs::create_dir_all(&cases).unwrap();
        for entry in std::fs::read_dir(&case).unwrap().flatten() {
            std::fs::copy(entry.path(), cases.join(entry.file_name())).unwrap();
        }
        // The person's own map, the case's input, beside the description.
        for name in ["mindmap.mm", "mindmap.adp"] {
            std::fs::copy(case.join(name), folder.path().join(name)).unwrap();
        }
        let snapshot = |root: &Path| -> Vec<(PathBuf, Vec<u8>)> {
            let mut files = Vec::new();
            let mut folders = vec![root.to_path_buf()];
            while let Some(f) = folders.pop() {
                for entry in std::fs::read_dir(&f).unwrap().flatten() {
                    if entry.path().is_dir() {
                        folders.push(entry.path());
                    } else {
                        files.push((entry.path(), std::fs::read(entry.path()).unwrap()));
                    }
                }
            }
            files.sort();
            files
        };
        let before = snapshot(folder.path());
        let mut shell = Shell::default();
        shell.open_path(folder.path());

        shell.handle(Request::Open("mindmap.mm".into()));
        shell.handle(Request::ValidateDescription("mindmap.atd".into()));
        let ctx = egui::Context::default();
        theme::install(&ctx);
        frame(&ctx, &mut shell);
        shell.active = 0;
        frame(&ctx, &mut shell);

        assert_eq!(shell.tabs.len(), 2);
        let diagram = shell.tabs[0]
            .diagram()
            .expect("the map opens on its canvas, as it does today");
        assert_eq!(diagram.opened.origin, "freeplane/mindmap");
        assert!(diagram.opened.body_path.ends_with("mindmap.mm"));
        let view = shell.tabs[1]
            .validation()
            .expect("and the description in its validation view");
        assert!(view.result.is_some(), "the case ran");
        assert_eq!(snapshot(folder.path()), before, "nothing in the project was written");
    }

    #[test]
    fn a_diagram_opens_on_its_canvas_its_text_a_choice_away_and_ctrl_z_undoes_its_edits() {
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../adp-diagram/tests/fixtures/dependency-graph/example-1");
        let folder = tempfile::tempdir().unwrap();
        for name in ["services.adp", "services.dgr"] {
            std::fs::copy(fixtures.join(name), folder.path().join(name)).unwrap();
        }
        let body = folder.path().join("services.dgr");
        let original = std::fs::read_to_string(&body).unwrap();
        let mut shell = Shell::default();
        shell.open_path(folder.path());
        shell.handle(Request::Open("services.dgr".into()));
        shell.handle(Request::Open("services.adp".into()));
        assert_eq!(shell.tabs.len(), 1, "the body and its registration are one diagram");
        assert!(shell.tabs[0].diagram().is_some(), "a claimed body opens on a canvas");
        shell.handle(Request::OpenAsText("services.dgr".into()));
        assert_eq!(shell.tabs.len(), 2);
        assert!(shell.tabs[1].text().is_some(), "and as text when asked");
        shell.active = 0;

        let ctx = egui::Context::default();
        theme::install(&ctx);
        frame(&ctx, &mut shell);
        let root = shell.tabs[0].diagram().unwrap().root.clone();
        let tab = shell.tabs[0].diagram_mut().unwrap();
        tab.select(vec!["api-gateway".into()], SelectMode::Replace);
        let workspace = shell.diagrams.as_mut().unwrap().workspace(&root);
        let label = crate::properties::rows(tab, workspace)
            .into_iter()
            .find(|r| r.label == "Label")
            .unwrap()
            .id;
        crate::properties::set(tab, workspace, &label, "Edge gateway");
        assert_ne!(std::fs::read_to_string(&body).unwrap(), original, "{:?}", tab.notice);
        frame(&ctx, &mut shell);

        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0))),
            events: vec![egui::Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            ..Default::default()
        };
        ctx.run_ui(input, |ui| shell.show(ui)).textures_delta.clear();
        assert_eq!(
            std::fs::read_to_string(&body).unwrap(),
            original,
            "Ctrl+Z undoes the diagram's edit"
        );
    }

    /// A copy of the Knowledge designer's cities example and the table it relates to, each with its registration.
    fn knowledge_project(folder: &Path) {
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules/designers/knowledge/tests/examples");
        for name in ["cities.yaml", "provinces.yaml"] {
            std::fs::copy(examples.join(name), folder.join(name)).unwrap();
        }
        std::fs::write(folder.join("cities.adp"), "etalii/knowledge\r\nbody: cities.yaml\r\n").unwrap();
    }

    fn ctrl(key: egui::Key) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0))),
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn a_knowledge_document_opens_as_its_table_its_edits_are_written_and_ctrl_z_undoes_them() {
        let folder = tempfile::tempdir().unwrap();
        knowledge_project(folder.path());
        let body = folder.path().join("cities.yaml");
        let original = std::fs::read(&body).unwrap();
        let mut shell = Shell::default();
        shell.open_path(folder.path());
        shell.handle(Request::Open("cities.adp".into()));
        shell.handle(Request::Open("cities.yaml".into()));
        assert_eq!(shell.tabs.len(), 1, "the registration and its data file are one table");
        assert!(shell.tabs[0].table().is_some(), "a knowledge file opens as its table");

        let ctx = egui::Context::default();
        theme::install(&ctx);
        frame(&ctx, &mut shell);
        let table = shell.tabs[0].table_mut().unwrap();
        assert!(!table.held.is_empty(), "the lines in sight are drawn");
        table.select_row(Some("r1".into()));
        table.set_property("p1", "Mokum");
        frame(&ctx, &mut shell);
        frame(&ctx, &mut shell);
        assert!(std::fs::read_to_string(&body).unwrap().contains("text: Mokum"));
        assert_eq!(
            shell.tabs[0].table().unwrap().reported,
            Some(Some("r1".to_owned())),
            "the selected row is told to the window as its selection"
        );

        ctx.run_ui(ctrl(egui::Key::Z), |ui| shell.show(ui))
            .textures_delta
            .clear();
        assert_eq!(
            std::fs::read(&body).unwrap(),
            original,
            "Ctrl+Z undoes the table's edit"
        );
        ctx.run_ui(ctrl(egui::Key::Y), |ui| shell.show(ui))
            .textures_delta
            .clear();
        assert!(
            std::fs::read_to_string(&body).unwrap().contains("text: Mokum"),
            "Ctrl+Y makes it again"
        );
    }

    #[test]
    fn the_explorers_add_relation_asks_three_questions_and_makes_the_relation_in_the_open_table() {
        use adp_designer_knowledge::context_actions::{MANY, TWO_WAY};
        let folder = tempfile::tempdir().unwrap();
        knowledge_project(folder.path());
        let mut shell = Shell::default();
        shell.open_path(folder.path());
        shell.handle(Request::Relate("cities.adp".into()));
        let mut answers = vec![("provinces.yaml", ""), (MANY, ""), (TWO_WAY, "Cities nearby")].into_iter();
        while let Some(Pending::Relate { .. }) = &shell.pending {
            let Some(Pending::Relate {
                path,
                action_id,
                prompt,
                error,
                ..
            }) = shell.pending.take()
            else {
                unreachable!()
            };
            let (value, text) = answers.next().expect("three questions");
            let answered = shell.answer(Pending::Relate {
                path,
                action_id,
                prompt,
                value: value.into(),
                text: text.into(),
                error,
            });
            assert!(answered.is_ok(), "{:?}", answered.err().map(|e| e.1));
        }
        assert_eq!(answers.next(), None, "every question was asked");
        let table = shell
            .tabs
            .iter_mut()
            .find_map(Tab::table_mut)
            .expect("the table is open");
        assert!(
            table
                .columns
                .iter()
                .any(|c| c.name == "Provinces" && c.kind == "relation"),
            "{}",
            table.refusal
        );
        table.write_behind();
        // Two-way is the relation's backlinkName, its backlinks shown in the other table and stored in neither file
        // (etalii.adp spec 089): the other table is not written.
        let theirs = std::fs::read(folder.path().join("provinces.yaml")).unwrap();
        let cities = std::fs::read_to_string(folder.path().join("cities.yaml")).unwrap();
        assert!(cities.contains("backlinkName: Cities nearby"), "{cities}");
        table.undo().expect("undone");
        let cities = std::fs::read_to_string(folder.path().join("cities.yaml")).unwrap();
        assert!(!cities.contains("Cities nearby"), "one undo takes the relation back");
        assert_eq!(theirs, std::fs::read(folder.path().join("provinces.yaml")).unwrap());
    }

    #[test]
    fn the_explorers_add_writes_the_document_selects_its_registration_and_opens_it() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("plans")).unwrap();
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut shell = Shell::default();
        shell.open_path(folder.path());

        shell.handle(Request::Add("plans".into()));
        frame(&ctx, &mut shell);
        let Some(Pending::Add(mut dialog)) = shell.pending.take() else {
            panic!("the add dialog is asked")
        };
        assert_eq!(dialog.prompt.title, "Add diagram");
        dialog.choose("generic/timeline");
        assert_eq!(dialog.name, "timeline");
        dialog.type_name("roadmap", |_| Ok(()));
        assert!(shell.answer(Pending::Add(dialog)).is_ok());

        let plans = folder.path().join("plans");
        assert_eq!(
            std::fs::read(plans.join("roadmap.adp")).unwrap(),
            b"generic/timeline\r\n"
        );
        assert_eq!(
            std::fs::read(plans.join("roadmap.tml")).unwrap(),
            b"timeline: 1\r\nelements: []\r\n"
        );
        let explorer = &shell.project.as_ref().unwrap().explorer;
        assert_eq!(explorer.selected.as_deref(), Some("plans/roadmap.adp"));
        assert!(explorer.expanded.contains("plans"));
        assert_eq!(shell.tabs[shell.active].path(), plans.join("roadmap.adp"));
        assert!(shell.tabs[shell.active].diagram().is_some(), "it opens on its canvas");

        // The same name again is refused, and the dialog stays open with the reason.
        shell.handle(Request::Add("plans".into()));
        let Some(Pending::Add(mut dialog)) = shell.pending.take() else {
            panic!("the add dialog is asked")
        };
        dialog.choose("generic/timeline");
        dialog.type_name("roadmap", |_| Ok(()));
        let Err((Pending::Add(_), reason)) = shell.answer(Pending::Add(dialog)) else {
            panic!("refused")
        };
        assert_eq!(reason, "An item named 'roadmap.adp' already exists in this folder.");
    }

    #[test]
    fn both_themes_are_installed() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        for (kind, expected) in [
            (egui::Theme::Dark, adp_theme::Theme::dark()),
            (egui::Theme::Light, adp_theme::Theme::light()),
        ] {
            ctx.set_theme(kind);
            assert_eq!(
                ctx.global_style().visuals.panel_fill,
                theme::color32(expected.color("editor.background").unwrap())
            );
        }
    }

    /// One headless frame, and how long it asks the window to wait before the next: `Duration::MAX` when it waits
    /// for input.
    fn frame_asking(ctx: &egui::Context, shell: &mut Shell) -> std::time::Duration {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| shell.show(ui));
        output.textures_delta.clear();
        output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
    }

    /// Frames without input until the window waits for input; whether it did within `frames`.
    fn settles(ctx: &egui::Context, shell: &mut Shell, frames: usize) -> bool {
        (0..frames).any(|_| frame_asking(ctx, shell) == std::time::Duration::MAX)
    }

    /// The window's wake-ups from outside a frame: every repaint asked for without delay, as eframe hears of them.
    fn wakes(ctx: &egui::Context) -> Arc<std::sync::atomic::AtomicUsize> {
        let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = Arc::clone(&wakes);
        ctx.set_request_repaint_callback(move |info| {
            if info.delay.is_zero() {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });
        wakes
    }

    /// Draws a frame each time the window is woken, and only then, until `done` holds; whether it did within 5 s.
    fn drawn_when_woken(
        ctx: &egui::Context,
        shell: &mut Shell,
        wakes: &std::sync::atomic::AtomicUsize,
        done: impl Fn(&mut Shell) -> bool,
    ) -> bool {
        use std::sync::atomic::Ordering;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if wakes.swap(0, Ordering::SeqCst) > 0 {
                frame_asking(ctx, shell);
                if done(shell) {
                    return true;
                }
            } else {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        false
    }

    fn explorer_has(shell: &Shell, name: &str) -> bool {
        shell
            .project
            .as_ref()
            .is_some_and(|p| p.tree.children.iter().any(|n| n.name == name))
    }

    #[test]
    fn an_idle_window_waits_for_input_and_a_change_on_disk_wakes_it() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap();
        std::fs::write(root.join("notes.md"), "# One\n").unwrap();
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut shell = Shell::default();
        shell.open_path(&root);
        shell.handle(Request::Open("notes.md".into()));
        assert!(
            settles(&ctx, &mut shell, 20),
            "an idle window asks for no frame after the first few"
        );
        assert_eq!(
            frame_asking(&ctx, &mut shell),
            std::time::Duration::MAX,
            "nor for one in every frame"
        );
        // The watcher's first events, of the file just written, come and go.
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(settles(&ctx, &mut shell, 20));

        let wakes = wakes(&ctx);
        std::fs::write(root.join("notes.md"), "# Two\n").unwrap();
        std::fs::write(root.join("added.md"), "added\n").unwrap();
        assert!(
            drawn_when_woken(&ctx, &mut shell, &wakes, |shell| {
                shell.text(0).editor.buffer.text() == "# Two\n" && explorer_has(shell, "added.md")
            }),
            "the watcher wakes the window, and the open tab and the explorer follow the disk"
        );
        assert!(settles(&ctx, &mut shell, 20), "and the window waits again");
    }

    /// Makes `link` a link to the folder `target`; false where the platform does not let this process make one.
    fn link_folder(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(target, link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(target, link);
        made.is_ok()
    }

    #[test]
    fn a_project_opened_through_a_link_has_its_tabs_and_explorer_follow_the_disk() {
        let folder = tempfile::tempdir().unwrap();
        let real = folder.path().canonicalize().unwrap().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("notes.md"), "# One\n").unwrap();
        let link = folder.path().canonicalize().unwrap().join("link");
        if !link_folder(&real, &link) {
            eprintln!("skipped: this process may not make a link to a folder here");
            return;
        }
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut shell = Shell::default();
        shell.open_path(&link);
        shell.handle(Request::Open("notes.md".into()));
        assert_eq!(
            shell.tabs[0].path(),
            link.join("notes.md"),
            "the tab is named by the folder as opened"
        );
        // A file named by the folder's real path is the file the tab has open.
        assert_eq!(shell.as_opened(&real.join("notes.md")), link.join("notes.md"));
        shell.open_path(&real.join("notes.md"));
        assert_eq!(shell.tabs.len(), 1, "the file is not opened twice by its other name");
        assert!(settles(&ctx, &mut shell, 20));
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(settles(&ctx, &mut shell, 20));

        let wakes = wakes(&ctx);
        std::fs::write(real.join("notes.md"), "# Two\n").unwrap();
        std::fs::write(real.join("added.md"), "added\n").unwrap();
        assert!(
            drawn_when_woken(&ctx, &mut shell, &wakes, |shell| {
                shell.text(0).editor.buffer.text() == "# Two\n" && explorer_has(shell, "added.md")
            }),
            "the open tab follows the disk as the explorer does"
        );
    }

    /// The Hierarchical Requirement Designer's web shop example, its body and its registration, in `folder`.
    fn requirement_project(folder: &Path) {
        let examples = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../modules/designers/hierarchical-requirement/tests/examples");
        for name in ["web-shop.md", "web-shop.adp"] {
            std::fs::copy(examples.join(name), folder.join(name)).unwrap();
        }
        std::fs::write(folder.join("notes.md"), "# Notes\r\n\r\nNothing claims this file.\r\n").unwrap();
    }

    #[test]
    fn a_requirement_document_opens_as_its_page_from_either_file_and_ordinary_markdown_as_text() {
        let folder = tempfile::tempdir().unwrap();
        requirement_project(folder.path());
        let mut shell = Shell::default();
        shell.open_path(folder.path());
        shell.handle(Request::Open("web-shop.adp".into()));
        shell.handle(Request::Open("web-shop.md".into()));
        assert_eq!(shell.tabs.len(), 1, "the registration and its body are one page");
        let page = shell.tabs[0]
            .hierarchy()
            .expect("a requirement document opens as its page");
        assert_eq!(page.model.title, "Web shop");
        assert!(page.model.nodes.iter().any(|n| n.id == "ITEM-0002"));

        shell.handle(Request::Open("notes.md".into()));
        assert_eq!(shell.tabs.len(), 2);
        assert!(
            shell.tabs[1].text().is_some(),
            "Markdown without the envelope opens in the text editor"
        );
    }

    #[test]
    fn collapsing_on_the_page_is_written_to_the_registration_and_is_no_step_of_undo() {
        let folder = tempfile::tempdir().unwrap();
        requirement_project(folder.path());
        let registration = folder.path().join("web-shop.adp");
        let body = std::fs::read(folder.path().join("web-shop.md")).unwrap();
        let mut shell = Shell::default();
        shell.open_path(folder.path());
        shell.handle(Request::Open("web-shop.md".into()));
        let ctx = egui::Context::default();
        theme::install(&ctx);
        frame(&ctx, &mut shell);

        shell.tabs[0].hierarchy_mut().unwrap().toggle("ITEM-0002");
        frame(&ctx, &mut shell);
        let written = std::fs::read_to_string(&registration).unwrap();
        assert!(written.contains("  ITEM-0002: yes"), "{written}");
        assert!(
            shell.tabs[0]
                .hierarchy()
                .unwrap()
                .model
                .nodes
                .iter()
                .any(|n| n.id == "ITEM-0002" && n.collapsed),
            "the page shows what the file now says"
        );
        assert_eq!(
            std::fs::read(folder.path().join("web-shop.md")).unwrap(),
            body,
            "the body is untouched"
        );

        ctx.run_ui(ctrl(egui::Key::Z), |ui| shell.show(ui))
            .textures_delta
            .clear();
        assert_eq!(shell.notice.as_deref(), Some("There is nothing to undo."));
        assert_eq!(std::fs::read_to_string(&registration).unwrap(), written);
    }

    #[test]
    fn the_ribbon_offers_the_selected_entrys_add_below_with_its_key_and_undo_takes_the_add_back() {
        let folder = tempfile::tempdir().unwrap();
        requirement_project(folder.path());
        let body = folder.path().join("web-shop.md");
        let original = std::fs::read(&body).unwrap();
        let mut shell = Shell::default();
        shell.open_path(folder.path());
        shell.handle(Request::Open("web-shop.md".into()));
        let ctx = egui::Context::default();
        theme::install(&ctx);
        frame(&ctx, &mut shell);
        shell.tabs[0].hierarchy_mut().unwrap().select("REQ-0001");

        // The ribbon shows the action with its key, as the standalone host's does.
        let situation = shell.situation();
        let below = &situation.actions[0].actions[0];
        assert_eq!(below.label, "New requirement below");
        assert_eq!(
            below.shortcut,
            Some(adp_context::Shortcut {
                key: "Enter".into(),
                primary: true,
                shift: false,
                alt: false
            })
        );

        // Run from the ribbon: written directly below it, and its title open for typing.
        shell.ribbon_command(Command::Run(below.id.clone()));
        let written = std::fs::read_to_string(&body).unwrap();
        let at = written.find("REQ-0001 ").unwrap();
        let next = written[at..].split("\r\n").nth(1).unwrap();
        assert!(next.trim_start().contains("New requirement"), "directly below: {next}");
        let page = shell.tabs[0].hierarchy().unwrap();
        let field = page.field.as_ref().expect("its title is open");
        assert_eq!(field.text, "New requirement");
        assert_eq!(page.selected, field.node_id);

        // Undo is the page's: the file as it was.
        shell.ribbon_command(Command::Undo);
        assert_eq!(std::fs::read(&body).unwrap(), original);
    }

    /// Two causal loop diagrams of the parity fixtures in a project of their own.
    fn causal_loops() -> tempfile::TempDir {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parity/fixtures/systems/causal-loop-diagram");
        let folder = tempfile::tempdir().unwrap();
        for (example, name) in [
            ("reference", "reference.adp"),
            ("reference", "reference.cld"),
            ("on-call", "on-call.adp"),
            ("on-call", "on-call.cld"),
        ] {
            std::fs::copy(fixtures.join(example).join(name), folder.path().join(name)).unwrap();
        }
        let dependency =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../adp-diagram/tests/fixtures/dependency-graph/example-1");
        for name in ["services.adp", "services.dgr"] {
            std::fs::copy(dependency.join(name), folder.path().join(name)).unwrap();
        }
        folder
    }

    /// Every text a frame of the window paints.
    fn painted(ctx: &egui::Context, shell: &mut Shell) -> Vec<String> {
        fn texts(shape: &egui::Shape, into: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => into.push(text.galley.text().to_owned()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| texts(s, into)),
                _ => {}
            }
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| shell.show(ui));
        output.textures_delta.clear();
        let mut found = Vec::new();
        for clipped in &output.shapes {
            texts(&clipped.shape, &mut found);
        }
        found
    }

    /// The ribbon's entry on a causal loop diagram shows and switches the choice between the original tool and the
    /// one run from its description; the choice is kept, applies from the next diagram opened, and a diagram opened
    /// with the described tool has the mark on its tab (etalii.adp spec 094, tasks T008 and T009).
    #[test]
    fn a_causal_loop_diagram_is_switched_to_its_described_tool_from_the_ribbon_and_marked_on_its_tab() {
        const ORIGIN: &str = adp_diagram_causal_loop::ORIGIN;
        let folder = causal_loops();
        let state = tempfile::tempdir().unwrap();
        let mut shell = Shell::with_state(StateFolder::at(state.path()));
        shell.open_path(folder.path());
        let ctx = egui::Context::default();
        ctx.enable_accesskit();

        // A tool type with no described tool has no choice.
        shell.handle(Request::Open("services.adp".into()));
        assert_eq!(shell.situation().described, None);

        // A causal loop diagram has, and it starts with the original.
        shell.handle(Request::Open("reference.adp".into()));
        let choice = shell.situation().described.expect("the choice");
        assert_eq!((choice.origin.as_str(), choice.on), (ORIGIN, false));
        assert!(
            choice.hint().contains("opens with its original tool"),
            "{}",
            choice.hint()
        );
        let texts = painted(&ctx, &mut shell);
        assert!(
            texts.iter().any(|t| t == crate::ribbon::RUN_FROM_DESCRIPTION),
            "{texts:?}"
        );
        assert!(!texts.iter().any(|t| t == DESCRIBED_MARK), "the original has no mark");

        // Switched: kept in the settings, and said.
        shell.ribbon_command(Command::RunFromDescription {
            origin: ORIGIN.to_owned(),
            on: true,
        });
        assert!(
            StateFolder::at(state.path())
                .load_settings()
                .runs_from_description(ORIGIN)
        );
        assert!(
            shell
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("tool run from its description")),
            "{:?}",
            shell.notice
        );
        let choice = shell.situation().described.expect("the choice");
        assert!(choice.on && choice.hint().contains("original tool again"));
        // The diagram that is open keeps the tool it was opened with.
        assert!(!shell.tabs[shell.active].diagram().unwrap().described);
        assert!(!painted(&ctx, &mut shell).iter().any(|t| t == DESCRIBED_MARK));

        // The next one opened has the described tool, and the mark with what it says.
        shell.handle(Request::Open("on-call.adp".into()));
        assert!(shell.tabs[shell.active].diagram().unwrap().described);
        let texts = painted(&ctx, &mut shell);
        assert_eq!(texts.iter().filter(|t| *t == DESCRIBED_MARK).count(), 1, "{texts:?}");

        // The next start opens with it too.
        let mut again = Shell::with_state(StateFolder::at(state.path()));
        again.open_path(folder.path());
        again.handle(Request::Open("reference.adp".into()));
        assert!(again.tabs[again.active].diagram().unwrap().described);
        assert!(again.situation().described.is_some_and(|c| c.on));

        // Switched back: the next opening is the original's again, and the settings say nothing.
        again.ribbon_command(Command::RunFromDescription {
            origin: ORIGIN.to_owned(),
            on: false,
        });
        assert_eq!(
            std::fs::read_to_string(StateFolder::at(state.path()).settings()).unwrap(),
            "{}\n"
        );
        again.handle(Request::Open("on-call.adp".into()));
        assert!(!again.tabs[again.active].diagram().unwrap().described);
        assert!(again.tabs.iter().any(|t| t.diagram().is_some_and(|d| d.described)));
    }

    /// A described tool that cannot be built: the diagram opens with the original, and the reason is said once
    /// (etalii.adp spec 094, task T010).
    #[test]
    fn a_described_tool_that_cannot_be_built_opens_the_original_and_says_why_once() {
        const ORIGIN: &str = adp_diagram_causal_loop::ORIGIN;
        let folder = causal_loops();
        let mut shell = Shell::default();
        shell.open_path(folder.path());
        shell
            .host()
            .tools
            .describe(ORIGIN, || Err("The description does not check.".to_owned()));
        shell.ribbon_command(Command::RunFromDescription {
            origin: ORIGIN.to_owned(),
            on: true,
        });

        shell.handle(Request::Open("reference.adp".into()));
        assert!(!shell.tabs[shell.active].diagram().unwrap().described);
        assert_eq!(
            shell.notice.as_deref(),
            Some(
                "Opened reference.adp with its original tool, not the one run from its description: The description \
                 does not check."
            )
        );

        shell.handle(Request::Open("on-call.adp".into()));
        assert!(!shell.tabs[shell.active].diagram().unwrap().described);
        assert_eq!(
            shell.notice.as_deref(),
            Some("Opened on-call.adp as systems/causal-loop-diagram"),
            "said once"
        );
    }

    /// The flow page export reads a causal loop diagram from outside its tool: it is offered, and writes the same
    /// page, whichever tool has the diagram open (etalii.adp spec 094, FR-010).
    #[test]
    fn the_flow_page_export_gives_the_same_page_with_either_tool() {
        const ORIGIN: &str = adp_diagram_causal_loop::ORIGIN;
        let page = |described: bool| {
            let folder = causal_loops();
            let mut shell = Shell {
                open_page: opens_nothing,
                ..Shell::default()
            };
            shell.open_path(folder.path());
            if described {
                shell.ribbon_command(Command::RunFromDescription {
                    origin: ORIGIN.to_owned(),
                    on: true,
                });
            }
            shell.handle(Request::Open("reference.adp".into()));
            assert_eq!(shell.tabs[shell.active].diagram().unwrap().described, described);
            let button = export_button(&mut shell);
            assert_eq!(button.unavailable, None, "the export is offered");
            shell.ribbon_command(Command::Export(button.id));
            let pages = pages(folder.path());
            assert_eq!(pages.len(), 1, "{:?}", shell.notice);
            std::fs::read(folder.path().join(&pages[0])).unwrap()
        };
        assert!(page(true) == page(false), "the pages differ");
    }
}
