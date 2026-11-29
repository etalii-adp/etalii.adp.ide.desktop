//! A diagram tool type of the catalogue, loaded for opening documents: its DISL specification and the FBL binding its
//! bodies are read and written with (etalii.adp spec 030, FR-030 and FR-031; data-model.md, ToolType).
//!
//! The standalone host bundled each module's specification and binding as embedded resources (`BundledDefinition`,
//! `BundledBinding`) and loaded them once per module; the desktop host loads them from the vendored files the
//! catalogue names, once per tool type, through [`DiagramTools`].

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::rc::Rc;

use adp_core::{Catalogue, ToolKind, ToolType};
use adp_disl::DislPluginFunctions;
use adp_disl::model::{attribute_types, natural_ids};
use adp_fbl::documents::{self, FblBinding};
use adp_fbl::{FblOptions, RegistrationDocument};

use adp_fbl::plugins::PersistencePlugin;

use crate::definition::DiagramDefinition;
use crate::disl_definition::DislDiagramDefinition;
use crate::module::{DiagramModule, Export};

/// A diagram tool type whose specification and binding are loaded.
#[derive(Debug)]
pub struct DiagramTool {
    pub origin: String,
    pub display_name: String,
    pub definition: DislDiagramDefinition,
    pub binding: Rc<FblBinding>,
    /// The extensions it opens, lower case with their dot.
    pub extensions: Vec<String>,
    /// What its module adds, when it has one ([`DiagramTools::with_module`]).
    pub module: Option<Rc<dyn DiagramModule>>,
}

impl DiagramTool {
    /// Loads `tool_type`'s specification and its first binding, with the host's implementations of the
    /// specification's plugin functions; the reason, in a sentence, when it cannot be opened.
    pub fn load(tool_type: &ToolType, plugins: &DislPluginFunctions) -> Result<DiagramTool, String> {
        if tool_type.kind != ToolKind::Diagram {
            return Err(format!("'{}' is not a diagram.", tool_type.origin));
        }
        let Some(specification) = tool_type.specification.as_deref() else {
            return Err(format!("'{}' diagrams cannot be opened yet.", tool_type.origin));
        };
        let bytes = fs::read(specification).map_err(|e| format!("{}: {e}", specification.display()))?;
        let definition = DislDiagramDefinition::load(&bytes, None, plugins)?;
        let wire_block = DislDiagramDefinition::wire_block_of(definition.specification());
        let definition = DislDiagramDefinition::of(
            definition.specification().clone(),
            definition.diagnostics().to_vec(),
            wire_block.as_deref(),
        );
        let (Some(reference), Some(file)) = (tool_type.bindings.first(), tool_type.binding_files.first()) else {
            return Err(format!(
                "'{}' names no format binding, so its documents cannot be read.",
                tool_type.origin
            ));
        };
        let binding = load_binding(file, reference)?;
        Ok(DiagramTool {
            origin: tool_type.origin.clone(),
            display_name: tool_type.display_name.clone(),
            definition,
            binding: Rc::new(binding),
            extensions: tool_type.extensions.clone(),
            module: None,
        })
    }

    /// The persistence plugin the binding names as its reader, when the module provides it; none for a binding read
    /// by its declared rules, and none when the host lacks the plugin.
    pub fn persistence(&self) -> Option<Rc<dyn PersistencePlugin>> {
        let reader = self.binding.plugin.as_ref()?;
        self.module.as_ref()?.persistence(&reader.plugin)
    }

    /// The tool type as the host's definition: its origin, its title and the extension of its bodies.
    pub fn diagram_definition(&self) -> DiagramDefinition {
        DiagramDefinition {
            origin: self.origin.clone(),
            title: self.display_name.clone(),
            extension: self.binding.claims.extensions.first().cloned().unwrap_or_default(),
            ..DiagramDefinition::default()
        }
    }

    /// The text of a new, empty body: the binding's template.
    pub fn empty_body(&self) -> Option<String> {
        self.binding.template.as_ref().map(|t| t.text.clone())
    }

    /// The settings for reading a body named `file_name` through the binding: the specification's id strategy and
    /// attribute types, and what the registration it was opened through says: the reading's origin, the view it reads
    /// inside and the resource it selects (FBL sections 5.1, 8.2 and 9.3). Without a registration the reading's origin is
    /// the tool type's.
    pub fn options(&self, file_name: &str, registration: Option<&RegistrationDocument>) -> FblOptions {
        let specification = self.definition.specification();
        let mut options = FblOptions {
            file_name: file_name.to_owned(),
            derive_id: Some(natural_ids::of(specification)),
            attribute_type: Some(attribute_types::of(specification)),
            many: Some(attribute_types::many(specification)),
            time_attributes: attribute_types::time_attributes(specification, &self.binding),
            rule_observer: self.module.as_ref().and_then(|m| m.rule_observer()),
            origin: Some(self.origin.clone()),
            ephemeral_missing_ids: specification
                .root()
                .pointer("/persistence/ids/missing")
                .and_then(serde_json::Value::as_str)
                == Some("ephemeral"),
            ..FblOptions::default()
        };
        if let Some(registration) = registration {
            options.registration_headers = registration
                .headers
                .iter()
                .map(|h| (h.key.clone(), h.value.clone()))
                .collect();
            options.origin = Some(registration.origin.clone())
                .filter(|origin| !origin.is_empty())
                .or(options.origin);
            options.view = registration.view().map(str::to_owned);
            options.resource = registration.resource().map(str::to_owned);
            options.identities = registration.identity_map();
        }
        options
    }
}

/// Loads binding `reference` (`file.fbl#name`, or an address ending so) from `file`.
fn load_binding(file: &Path, reference: &str) -> Result<FblBinding, String> {
    let (problems, document) = documents::load_file(file);
    let Some(document) = document else {
        return Err(format!(
            "The binding {} does not load: {}",
            file.display(),
            problems.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
        ));
    };
    let name = reference.rsplit_once('#').map(|(_, name)| name);
    let binding = match name {
        Some(name) => document.binding(name),
        None => document.bindings.first().map(|(_, binding)| binding),
    };
    binding
        .cloned()
        .ok_or_else(|| format!("{} has no binding '{}'.", file.display(), name.unwrap_or_default()))
}

/// The diagram tool types of the catalogue, each loaded the first time a document of it is opened.
pub struct DiagramTools {
    catalogue: Catalogue,
    plugins: Box<dyn Fn(&str) -> DislPluginFunctions>,
    modules: HashMap<String, Rc<dyn DiagramModule>>,
    loaded: HashMap<String, Result<Rc<DiagramTool>, String>>,
    /// What builds the described tool of an origin: the tool type run from its tool description (etalii.adp spec 094).
    described: HashMap<String, DescribedLoader>,
    /// The origins whose documents open with their described tool.
    switched: HashSet<String>,
    /// The described tool of each origin asked for, built once, or why it could not be.
    loaded_described: HashMap<String, Result<Rc<DiagramTool>, String>>,
}

/// What builds a tool type's described tool, or says why it cannot be built.
type DescribedLoader = Box<dyn Fn() -> Result<Rc<DiagramTool>, String>>;

impl DiagramTools {
    /// The tool types of `catalogue`, whose plugin functions `plugins` gives by origin.
    pub fn new(catalogue: Catalogue, plugins: impl Fn(&str) -> DislPluginFunctions + 'static) -> Self {
        DiagramTools {
            catalogue,
            plugins: Box::new(plugins),
            modules: HashMap::new(),
            loaded: HashMap::new(),
            described: HashMap::new(),
            switched: HashSet::new(),
            loaded_described: HashMap::new(),
        }
    }

    /// These tool types with a described tool for `origin` beside its original: the tool type run from its tool
    /// description, which `loader` builds the first time a document asks for it. The original stays what `get` gives
    /// until the origin is switched ([`DiagramTools::switch`]).
    pub fn with_described(
        mut self,
        origin: &str,
        loader: impl Fn() -> Result<Rc<DiagramTool>, String> + 'static,
    ) -> Self {
        self.describe(origin, loader);
        self
    }

    /// Sets what builds the described tool of `origin`, in place of what built it before; a described tool already
    /// built is forgotten, and the documents open with it keep it.
    pub fn describe(&mut self, origin: &str, loader: impl Fn() -> Result<Rc<DiagramTool>, String> + 'static) {
        self.described.insert(origin.to_owned(), Box::new(loader));
        self.loaded_described.remove(origin);
    }

    /// Whether `origin` has a described tool beside its original.
    pub fn has_described(&self, origin: &str) -> bool {
        self.described.contains_key(origin)
    }

    /// Opens the documents of `origin` with its described tool from now on (`on`), or with its original again. A
    /// document already open keeps the tool it was opened with; an origin without a described tool is not switched.
    pub fn switch(&mut self, origin: &str, on: bool) {
        if on && self.described.contains_key(origin) {
            self.switched.insert(origin.to_owned());
        } else {
            self.switched.remove(origin);
        }
    }

    /// Whether the documents of `origin` open with its described tool.
    pub fn is_switched(&self, origin: &str) -> bool {
        self.switched.contains(origin)
    }

    /// The origins whose documents open with their described tool, in order.
    pub fn switched(&self) -> Vec<String> {
        let mut origins: Vec<String> = self.switched.iter().cloned().collect();
        origins.sort();
        origins
    }

    /// Whether `tool` is a described tool: one a loader built, not a tool type's original.
    pub fn is_described(&self, tool: &Rc<DiagramTool>) -> bool {
        self.loaded_described
            .values()
            .any(|built| built.as_ref().is_ok_and(|described| Rc::ptr_eq(described, tool)))
    }

    /// Why the documents of `origin`, switched to its described tool, open with its original all the same: the
    /// described tool could not be built. None when they open as asked.
    pub fn fell_back(&self, origin: &str) -> Option<&str> {
        if !self.switched.contains(origin) {
            return None;
        }
        self.loaded_described.get(origin)?.as_ref().err().map(String::as_str)
    }

    /// These tool types with `module` added to the tool type of `origin`: its plugin functions take the place of
    /// what `plugins` gives for that origin, and its session asks it what the specification cannot state.
    pub fn with_module(mut self, origin: &str, module: Rc<dyn DiagramModule>) -> Self {
        self.loaded.remove(origin);
        self.modules.insert(origin.to_owned(), module);
        self
    }

    pub fn catalogue(&self) -> &Catalogue {
        &self.catalogue
    }

    /// The tool type of `origin`, loaded, or why it cannot open anything.
    pub fn get(&mut self, origin: &str) -> Result<Rc<DiagramTool>, String> {
        // An origin switched to its described tool gives that, built once; one that cannot be built gives the
        // original, and `fell_back` says why.
        if self.switched.contains(origin)
            && let Some(loader) = self.described.get(origin)
        {
            let built = self.loaded_described.entry(origin.to_owned()).or_insert_with(loader);
            if let Ok(described) = built {
                return Ok(Rc::clone(described));
            }
        }
        if !self.loaded.contains_key(origin) {
            let loaded = match self.catalogue.by_origin(origin) {
                None => Err(format!("No tool type '{origin}' is known.")),
                Some(tool_type) => {
                    let module = self.modules.get(origin).cloned();
                    let plugins = match &module {
                        Some(module) => module.plugin_functions(),
                        None => (self.plugins)(origin),
                    };
                    DiagramTool::load(tool_type, &plugins).map(|mut tool| {
                        tool.module = module;
                        Rc::new(tool)
                    })
                }
            };
            self.loaded.insert(origin.to_owned(), loaded);
        }
        self.loaded[origin].clone()
    }

    /// The origins of the diagram tool types that open a file named `name` by its extension, in catalogue order, then
    /// those whose module opens such a body itself, in the order of their origins.
    pub fn for_file(&self, name: &str) -> Vec<String> {
        let mut origins: Vec<String> = self
            .catalogue
            .for_file(name)
            .into_iter()
            .filter(|t| t.kind == ToolKind::Diagram)
            .map(|t| t.origin.clone())
            .collect();
        let lower = name.to_lowercase();
        let mut owned: Vec<&String> = self
            .modules
            .iter()
            .filter(|(_, m)| m.opens_documents() && m.extensions().iter().any(|e| lower.ends_with(e.as_str())))
            .map(|(origin, _)| origin)
            .collect();
        owned.sort();
        for origin in owned {
            if !origins.contains(origin) {
                origins.push(origin.clone());
            }
        }
        origins
    }

    /// Every export a registered module offers, by its id, so that the ribbon can show one on any document.
    pub fn exports(&self) -> Vec<Export> {
        let mut exports: Vec<Export> = self.modules.values().flat_map(|m| m.exports()).collect();
        exports.sort_by(|a, b| a.id.cmp(&b.id));
        exports
    }

    /// The module registered for `origin`, when it has one.
    pub fn module(&self, origin: &str) -> Option<Rc<dyn DiagramModule>> {
        self.modules.get(origin).cloned()
    }

    /// Whether the documents of `origin` are read, drawn and edited by its module, without a specification.
    pub fn opened_by_module(&self, origin: &str) -> bool {
        self.modules.get(origin).is_some_and(|m| m.opens_documents())
    }
}
