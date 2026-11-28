//! The capability registry (ATD §13, research R14): the capabilities of `specifications/atd/capabilities/` whose code
//! the desktop host has, each moved (not rewritten) from the module that did it, and registered only once its
//! conformance fixtures pass (`tests/capabilities.rs`). A capability is named by its contract, never by a tool type;
//! one this host does not provide is absent, and the gestures that need it are refused.

pub mod banded_grid;
pub mod banded_layers;
pub mod bands;
pub mod crossing_order;
pub mod depth_columns;
pub mod flow_relaxation;
pub mod forward_bezier;
pub mod grid;
pub mod layered_columns;
pub mod layered_regions;
pub mod markdown;
pub mod nested_grid;
pub mod ranked_boundaries;
pub mod ranked_columns;
pub mod ring;
pub mod row_packed;
pub mod row_packing;
pub mod self_organising;
pub mod tidy_tree;
pub mod two_sided_tree;

use std::collections::BTreeMap;
use std::rc::Rc;

use adp_fbl::plugins::PersistencePlugin;
use adp_scene::scene::{RouteEnds, RoutePlugins};
use adp_scene::{Path, Point};
use serde_json::{Map, Value as Json, json};

/// Named numbers by node or edge id, each its names and numbers.
pub type Values = Vec<(String, Vec<(String, f64)>)>;

/// Routes by edge id, each its points in order.
pub type Routes = Vec<(String, Vec<(f64, f64)>)>;

/// A capability at the `layout` extension point: nodes with their sizes and pins (`$defs/LayoutInput`) to positions
/// (`$defs/LayoutResult`).
pub trait LayoutCapability {
    /// The top-left corner of every node placed, by id, in the order they are placed, as the algorithm computes them:
    /// not rounded, so that a host that places a node by its centre places it where the code it was moved from did.
    fn place(&self, input: &Json, args: &Json) -> Result<Vec<(String, f64, f64)>, String>;

    /// The arguments its contract types `query`: each evaluated once over the diagram, and given to [`place`] as the
    /// text of a CEL constant, as its fixtures state them.
    ///
    /// [`place`]: LayoutCapability::place
    fn query_arguments(&self) -> &'static [&'static str] {
        &[]
    }

    /// Whether a node is drawn at the size it was placed with, a fixed or a computed one, rather than at the size its
    /// notation defaults to: so the node is drawn where the layout put it.
    fn draws_its_sizes(&self) -> bool {
        false
    }

    /// Whether the capability is given each node's size as its expressions compute it, unrounded, rather than rounded
    /// to 0.01: a layout whose geometry is its data (`layout.flowRelaxation`).
    fn exact_sizes(&self) -> bool {
        false
    }

    /// Whether the capability keeps a pinned node at its pin (the law `pinnedStay`): one that does not leaves a stored
    /// position to the host, which draws the node there.
    fn consults_pins(&self) -> bool {
        true
    }

    /// The size the capability gives each node it resizes, by id (`$defs/LayoutResult`'s `sizes`): none by default.
    fn sizes(&self, input: &Json, args: &Json) -> Result<Vec<(String, f64, f64)>, String> {
        let _ = (input, args);
        Ok(Vec::new())
    }

    /// The route the capability gives each edge it routes, by id (`$defs/LayoutResult`'s `routes`): none by default.
    fn routes(&self, input: &Json, args: &Json) -> Result<Routes, String> {
        let _ = (input, args);
        Ok(Vec::new())
    }

    /// The numbers the capability gives each node or edge it places, by id and then by name (`$defs/LayoutResult`'s
    /// `values`, ATD §8.8): none by default.
    fn values(&self, input: &Json, args: &Json) -> Result<Values, String> {
        let _ = (input, args);
        Ok(Vec::new())
    }

    /// `$defs/LayoutResult` for `input` and the capability's `args`, the defaults filling what `args` leaves out: the
    /// corners rounded to 0.01, as the contract states, and the sizes and routes it gives where it gives any.
    fn layout(&self, input: &Json, args: &Json) -> Result<Json, String> {
        let positions: Map<String, Json> = self
            .place(input, args)?
            .into_iter()
            .map(|(id, x, y)| {
                (
                    id,
                    json!({"x": two_sided_tree::round2(x), "y": two_sided_tree::round2(y)}),
                )
            })
            .collect();
        let sizes: Map<String, Json> = self
            .sizes(input, args)?
            .into_iter()
            .map(|(id, width, height)| {
                let round = two_sided_tree::round2;
                (id, json!({"width": round(width), "height": round(height)}))
            })
            .collect();
        let routes: Map<String, Json> = self
            .routes(input, args)?
            .into_iter()
            .map(|(id, points)| {
                let round = two_sided_tree::round2;
                let points: Vec<Json> = points
                    .into_iter()
                    .map(|(x, y)| json!({"x": round(x), "y": round(y)}))
                    .collect();
                (id, Json::Array(points))
            })
            .collect();
        let mut result = Map::new();
        result.insert("positions".into(), Json::Object(positions));
        if !sizes.is_empty() {
            result.insert("sizes".into(), Json::Object(sizes));
        }
        if !routes.is_empty() {
            result.insert("routes".into(), Json::Object(routes));
        }
        let values: Map<String, Json> = self
            .values(input, args)?
            .into_iter()
            .map(|(id, named)| {
                (
                    id,
                    Json::Object(named.into_iter().map(|(k, v)| (k, json!(v))).collect()),
                )
            })
            .collect();
        if !values.is_empty() {
            result.insert("values".into(), Json::Object(values));
        }
        Ok(Json::Object(result))
    }
}

/// A number among a capability's arguments, the default where it is left out.
fn number_argument(args: &Json, name: &str, default: f64) -> f64 {
    args[name].as_f64().unwrap_or(default)
}

/// The text of a query argument, as a fixture writes it or a description's `(…)` lowers it.
fn query_text(value: &Json) -> Option<&str> {
    value.as_str().or_else(|| value["cel"].as_str())
}

/// A node of `$defs/LayoutInput` as a query reads it: `self.id`, `self.type` and its attributes by name, the text
/// `true` or `false` as a Boolean, since an input's attributes are text.
fn self_of(node: &Json) -> adp_cel::Value {
    let mut entries: Vec<(String, adp_cel::Value)> = Vec::new();
    for key in ["id", "type"] {
        if let Some(text) = node[key].as_str() {
            entries.push((key.to_owned(), adp_cel::Value::String(text.to_owned())));
        }
    }
    for (key, value) in node["attributes"].as_object().into_iter().flatten() {
        let read = match value {
            Json::Bool(flag) => adp_cel::Value::Bool(*flag),
            Json::Number(number) => number.as_f64().map_or(adp_cel::Value::Null, adp_cel::Value::Double),
            Json::String(text) if text == "true" => adp_cel::Value::Bool(true),
            Json::String(text) if text == "false" => adp_cel::Value::Bool(false),
            Json::String(text) => adp_cel::Value::String(text.clone()),
            Json::Array(items) => adp_cel::Value::list(
                items
                    .iter()
                    .map(|item| adp_cel::Value::String(item.as_str().unwrap_or_default().to_owned()))
                    .collect(),
            ),
            _ => adp_cel::Value::Null,
        };
        entries.push((key.clone(), read));
    }
    entries.into_iter().collect::<adp_cel::Map>().into()
}

/// The answer of the query argument `name` for `node`: evaluated here where `args` holds its text, as a fixture states
/// it, else what the host evaluated for the node and gave as the attribute of that name, as a runtime does.
fn query_of(node: &Json, args: &Json, name: &str) -> Result<Option<adp_cel::Value>, String> {
    if let Some(source) = query_text(&args[name]) {
        let program = adp_cel::Environment::standard(&["self"])
            .compile(source)
            .map_err(|e| format!("`{name}`: {e}"))?;
        let variables = std::collections::HashMap::from([("self".to_owned(), self_of(node))]);
        // A query that cannot be answered for a node says nothing of it.
        return Ok(program.evaluate(&variables).ok());
    }
    Ok(match node["attributes"][name].as_str() {
        Some("true") => Some(adp_cel::Value::Bool(true)),
        Some("false") => Some(adp_cel::Value::Bool(false)),
        Some(text) => text.parse().ok().map(adp_cel::Value::Double),
        None => None,
    })
}

/// The answer of a query argument for a node, as a fixture states it or as the host gave it: evaluated here where `args`
/// holds its text, else the attribute of that name, as its JSON value.
fn answer(node: &Json, args: &Json, name: &str) -> Result<Option<Json>, String> {
    if let Some(source) = query_text(&args[name]) {
        let program = adp_cel::Environment::standard(&["self"])
            .compile(source)
            .map_err(|e| format!("`{name}`: {e}"))?;
        let variables = std::collections::HashMap::from([("self".to_owned(), self_of(node))]);
        return Ok(program.evaluate(&variables).ok().map(|value| match value {
            adp_cel::Value::Bool(flag) => Json::Bool(flag),
            adp_cel::Value::List(items) => Json::Array(items.iter().map(|i| Json::String(i.to_string())).collect()),
            other => Json::String(other.to_string()),
        }));
    }
    Ok(node["attributes"].get(name).cloned())
}

/// A query argument's answer as a text.
fn text_query(node: &Json, args: &Json, name: &str) -> Result<Option<String>, String> {
    Ok(answer(node, args, name)?.and_then(|value| value.as_str().map(str::to_owned)))
}

/// A query argument's answer as a list of texts, none being the empty list.
fn list_query(node: &Json, args: &Json, name: &str) -> Result<Vec<String>, String> {
    Ok(answer(node, args, name)?
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect())
}

/// A query argument's answer as a number: evaluated where `args` holds its text, else the node's attribute of that name,
/// a number or the text of one.
fn number_query(node: &Json, args: &Json, name: &str) -> Result<Option<f64>, String> {
    Ok(answer(node, args, name)?.and_then(|value| match value {
        Json::Number(number) => number.as_f64(),
        Json::String(text) => text.parse().ok(),
        _ => None,
    }))
}

/// A query argument's answer as a Boolean.
fn bool_query(node: &Json, args: &Json, name: &str) -> Result<Option<bool>, String> {
    Ok(answer(node, args, name)?.and_then(|value| match value {
        Json::Bool(flag) => Some(flag),
        Json::String(text) => text.parse().ok(),
        _ => None,
    }))
}

/// `placed` with every pinned node of `nodes` at its pin: the law `pinnedStay`, which moves no other node.
fn pinned_over(placed: Vec<(String, f64, f64)>, nodes: &[Json]) -> Vec<(String, f64, f64)> {
    placed
        .into_iter()
        .map(|(id, x, y)| {
            let pin = nodes
                .iter()
                .find(|node| node["id"].as_str() == Some(id.as_str()))
                .and_then(|node| node["pinned"]["x"].as_f64().zip(node["pinned"]["y"].as_f64()));
            match pin {
                Some((x, y)) => (id, x, y),
                None => (id, x, y),
            }
        })
        .collect()
}

/// A capability's version: major, minor and patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u64, pub u64, pub u64);

impl Version {
    /// Whether this version is in `range`, read as npm's semver ranges are (ATD §13.2): comparators separated by
    /// spaces, all of which hold (`>=1.0 <2`), each `^`, `~`, `>=`, `>`, `<=`, `<`, `=` or none before a version whose
    /// minor and patch may be left out.
    pub fn satisfies(self, range: &str) -> bool {
        let comparators: Vec<&str> = range.split_whitespace().collect();
        !comparators.is_empty() && comparators.into_iter().all(|c| self.holds(c))
    }

    fn holds(self, comparator: &str) -> bool {
        let (operator, rest) = ["^", "~", ">=", "<=", ">", "<", "="]
            .iter()
            .find_map(|op| comparator.strip_prefix(op).map(|rest| (*op, rest)))
            .unwrap_or(("", comparator));
        let parts: Vec<Option<u64>> = rest
            .trim_start_matches('v')
            .split('.')
            .map(|p| p.parse().ok())
            .collect();
        if parts.is_empty() || parts.len() > 3 || parts.iter().any(Option::is_none) {
            return false;
        }
        let given = parts.len();
        let part = |i: usize| parts.get(i).copied().flatten().unwrap_or(0);
        let low = Version(part(0), part(1), part(2));
        // The first version past what a partial version names: 1 → 2.0.0, 1.2 → 1.3.0.
        let next = match given {
            1 => Version(low.0 + 1, 0, 0),
            2 => Version(low.0, low.1 + 1, 0),
            _ => Version(low.0, low.1, low.2 + 1),
        };
        match operator {
            "^" => {
                let high = if low.0 > 0 || given == 1 {
                    Version(low.0 + 1, 0, 0)
                } else if low.1 > 0 || given == 2 {
                    Version(0, low.1 + 1, 0)
                } else {
                    Version(0, 0, low.2 + 1)
                };
                low <= self && self < high
            }
            "~" => {
                let high = if given == 1 {
                    Version(low.0 + 1, 0, 0)
                } else {
                    Version(low.0, low.1 + 1, 0)
                };
                low <= self && self < high
            }
            ">=" => self >= low,
            ">" => self >= next,
            "<=" => self < next,
            "<" => self < low,
            _ => low <= self && self < next,
        }
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// A capability at the `routing` extension point: an edge's two end boxes to its route (`$defs/RoutingInput` to
/// `$defs/RoutingResult`).
pub trait RoutingCapability {
    /// The route from `from` to `to` between the end boxes, none where the capability does not route the edge.
    fn route(&self, from: Point, to: Point, ends: &RouteEnds) -> Option<Path>;

    /// `$defs/RoutingResult` for `input` and the capability's `args`, the points rounded to 0.01.
    fn routing(&self, input: &Json, args: &Json) -> Result<Json, String>;
}

/// A capability at the `arrange` extension point (ATD §13.3): `$defs/AnalysisInput` to `$defs/AnalysisResult`, whose
/// `move` actions the host stores as the elements' own positions.
pub trait ArrangeCapability {
    /// `$defs/AnalysisResult`, its numbers rounded to 0.01 as the contract states.
    fn arrange(&self, input: &Json, args: &Json) -> Result<Json, String>;

    /// The centre each element moves to, as the code computes it, not rounded, so that a host stores what the code it
    /// was moved from stored; or the refusal.
    fn moves(&self, input: &Json, args: &Json) -> Result<self_organising::Moves, String>;
}

/// A capability at the `render` extension point (ATD §13.3): `$defs/RenderInput` to `$defs/RenderResult`, text runs or
/// a drawing.
pub trait RenderCapability {
    fn render(&self, input: &Json, args: &Json) -> Result<Json, String>;
}

/// One finding a check source gives (ATD §10.2): where in the text it starts, in bytes, its severity (`error`,
/// `warning` or `information`) and its message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckFinding {
    pub start: usize,
    pub severity: &'static str,
    pub message: String,
}

/// The files a check source may read beside the document, by their path in the project, `/`-separated; none outside
/// it (etalii.adp spec 083, FR-006).
pub type ProjectFiles<'a> = &'a BTreeMap<String, String>;

/// A host's checks of an editor (`check with "<source>"`, ATD §10.2): the named sources it covers, and the findings of
/// all of them for a document, in the order the host's editor reports them. Each source applies the settings its
/// description gives as the host's editor does.
pub trait CheckSource {
    /// The source names this covers, such as `json` and `schema`.
    fn names(&self) -> &'static [&'static str];

    /// The findings for `text`, the document `document` of the project, whose encoding the host names `encoding`.
    fn check(&self, text: &str, document: &str, encoding: &str, files: ProjectFiles<'_>) -> Vec<CheckFinding>;
}

/// A capability at the `analysis` extension point (ATD §13.3): `$defs/AnalysisInput` to `$defs/AnalysisResult`, derived
/// elements, relations and findings.
pub trait AnalysisCapability {
    fn analyse(&self, input: &Json, args: &Json) -> Result<Json, String>;
}

/// `arrange.selfOrganising`.
struct SelfOrganising;

impl ArrangeCapability for SelfOrganising {
    fn arrange(&self, input: &Json, args: &Json) -> Result<Json, String> {
        self_organising::arrange(input, args)
    }

    fn moves(&self, input: &Json, args: &Json) -> Result<self_organising::Moves, String> {
        self_organising::moves(input, args)
    }
}

/// The capabilities this host provides, by name: layouts, routings, and readers (a reader is a persistence plugin, FBL
/// §11, named by its capability as a binding's family).
#[derive(Clone, Default)]
pub struct Capabilities {
    layouts: BTreeMap<&'static str, Rc<dyn LayoutCapability>>,
    routings: BTreeMap<&'static str, Rc<dyn RoutingCapability>>,
    readers: BTreeMap<&'static str, Rc<dyn PersistencePlugin>>,
    arrangers: BTreeMap<&'static str, Rc<dyn ArrangeCapability>>,
    renderers: BTreeMap<&'static str, Rc<dyn RenderCapability>>,
    /// The editors' check sources, each covering the names it lists (ATD §10.2).
    check_sources: Vec<Rc<dyn CheckSource>>,
    analyses: BTreeMap<&'static str, Rc<dyn AnalysisCapability>>,
}

impl Capabilities {
    /// Every capability of the desktop host.
    pub fn desktop() -> Self {
        let mut capabilities = Capabilities::default();
        capabilities
            .layouts
            .insert("layout.twoSidedTree", Rc::new(TwoSidedTree));
        capabilities
            .layouts
            .insert("layout.rankedBoundaries", Rc::new(ranked_boundaries::RankedBoundaries));
        capabilities
            .layouts
            .insert("layout.layeredColumns", Rc::new(layered_columns::LayeredColumns));
        capabilities.layouts.insert("layout.bands", Rc::new(bands::Bands));
        capabilities
            .layouts
            .insert("layout.bandedLayers", Rc::new(banded_layers::BandedLayers));
        capabilities
            .layouts
            .insert("layout.bandedGrid", Rc::new(banded_grid::BandedGrid));
        capabilities.layouts.insert("layout.grid", Rc::new(grid::Grid));
        capabilities
            .layouts
            .insert("layout.flowRelaxation", Rc::new(flow_relaxation::FlowRelaxation));
        capabilities
            .layouts
            .insert("layout.crossingOrder", Rc::new(crossing_order::CrossingOrder));
        capabilities
            .layouts
            .insert("layout.nestedGrid", Rc::new(nested_grid::NestedGrid));
        capabilities
            .layouts
            .insert("layout.depthColumns", Rc::new(depth_columns::DepthColumns));
        capabilities
            .layouts
            .insert("layout.layeredRegions", Rc::new(layered_regions::LayeredRegions));
        capabilities
            .layouts
            .insert("layout.tidyTree", Rc::new(tidy_tree::TidyTreeLayout));
        capabilities.layouts.insert("layout.ring", Rc::new(ring::Ring));
        capabilities
            .layouts
            .insert("layout.rankedColumns", Rc::new(ranked_columns::RankedColumns));
        capabilities
            .layouts
            .insert("layout.rowPacked", Rc::new(row_packed::RowPacked));
        capabilities
            .layouts
            .insert("layout.rowPacking", Rc::new(row_packing::RowPacking));
        capabilities
            .arrangers
            .insert("arrange.selfOrganising", Rc::new(SelfOrganising));
        capabilities
            .routings
            .insert("routing.forwardBezier", Rc::new(forward_bezier::ForwardBezier));
        capabilities
            .readers
            .insert("reader.markdown", Rc::new(markdown::MarkdownReader));
        capabilities
            .renderers
            .insert("render.markdown", Rc::new(markdown::MarkdownRenderer));
        capabilities
    }

    /// These capabilities with `reader` as the reader capability `name`.
    ///
    /// The reader answers to the capability's name, whatever id its module gives it, since a binding names it so.
    pub fn with_reader(mut self, name: &'static str, reader: Rc<dyn PersistencePlugin>) -> Self {
        let named: Rc<dyn PersistencePlugin> = if reader.id() == name {
            reader
        } else {
            Rc::new(Named { name, reader })
        };
        self.readers.insert(name, named);
        self
    }

    /// These capabilities with `renderer` as the render capability `name`.
    pub fn with_renderer(mut self, name: &'static str, renderer: Rc<dyn RenderCapability>) -> Self {
        self.renderers.insert(name, renderer);
        self
    }

    /// These capabilities with `source` among the check sources.
    pub fn with_check_source(mut self, source: Rc<dyn CheckSource>) -> Self {
        self.check_sources.push(source);
        self
    }

    /// The first check source that covers every one of `names`, as an editor's checks name them.
    pub fn check_source(&self, names: &[&str]) -> Option<Rc<dyn CheckSource>> {
        self.check_sources
            .iter()
            .find(|source| names.iter().all(|name| source.names().contains(name)))
            .cloned()
    }

    /// These capabilities with `analysis` as the analysis capability `name`.
    pub fn with_analysis(mut self, name: &'static str, analysis: Rc<dyn AnalysisCapability>) -> Self {
        self.analyses.insert(name, analysis);
        self
    }

    pub fn layout(&self, name: &str) -> Option<Rc<dyn LayoutCapability>> {
        self.layouts.get(name).cloned()
    }

    pub fn routing(&self, name: &str) -> Option<Rc<dyn RoutingCapability>> {
        self.routings.get(name).cloned()
    }

    pub fn reader(&self, name: &str) -> Option<Rc<dyn PersistencePlugin>> {
        self.readers.get(name).cloned()
    }

    pub fn renderer(&self, name: &str) -> Option<Rc<dyn RenderCapability>> {
        self.renderers.get(name).cloned()
    }

    pub fn arranger(&self, name: &str) -> Option<Rc<dyn ArrangeCapability>> {
        self.arrangers.get(name).cloned()
    }

    /// The version of capability `name` this host provides, none when it provides none. Every capability is at the
    /// version its contract in the catalogue states, 1.0.0 for all of them today.
    pub fn version(&self, name: &str) -> Option<Version> {
        let provided = self.layouts.contains_key(name)
            || self.routings.contains_key(name)
            || self.readers.contains_key(name)
            || self.arrangers.contains_key(name)
            || self.renderers.contains_key(name)
            || self.analyses.contains_key(name);
        provided.then_some(Version(1, 0, 0))
    }

    /// Why this host cannot run a description that requires capability `name` in `range` (ATD §13.2, §13.4): it
    /// provides no such capability, or none of the versions the range allows; none when it can.
    pub fn lacks(&self, name: &str, range: &str) -> Option<String> {
        match self.version(name) {
            None => Some(format!("This host does not provide the capability `{name}`.")),
            Some(version) if !version.satisfies(range) => Some(format!(
                "This host provides the capability `{name}` at {version}, which `{range}` does not allow."
            )),
            Some(_) => None,
        }
    }

    /// The names of every capability, in order.
    pub fn names(&self) -> Vec<&'static str> {
        let mut names: Vec<&'static str> = self
            .layouts
            .keys()
            .chain(self.routings.keys())
            .chain(self.readers.keys())
            .chain(self.arrangers.keys())
            .chain(self.renderers.keys())
            .chain(self.analyses.keys())
            .copied()
            .collect();
        names.sort_unstable();
        names
    }

    /// The output of capability `name` for a fixture's `input` and `args` (`$defs/CapabilityFixture`).
    pub fn run(&self, name: &str, fixture: &Json) -> Result<Json, String> {
        let empty = json!({});
        let args = fixture.get("args").unwrap_or(&empty);
        if let Some(layout) = self.layout(name) {
            return layout.layout(&fixture["input"], args);
        }
        if let Some(arranger) = self.arranger(name) {
            return arranger.arrange(&fixture["input"], args);
        }
        if let Some(renderer) = self.renderer(name) {
            return renderer.render(&fixture["input"], args);
        }
        if let Some(reader) = self.reader(name) {
            return reader_result(reader.as_ref(), &fixture["input"]);
        }
        if let Some(analysis) = self.analyses.get(name) {
            return analysis.analyse(&fixture["input"], args);
        }
        match self.routing(name) {
            Some(routing) => routing.routing(&fixture["input"], args),
            None => Err(format!("This host provides no capability `{name}`.")),
        }
    }
}

/// A module's reader under its capability's name.
struct Named {
    name: &'static str,
    reader: Rc<dyn PersistencePlugin>,
}

impl PersistencePlugin for Named {
    fn id(&self) -> &str {
        self.name
    }

    fn read(&self, request: &adp_fbl::plugins::PluginReadRequest) -> adp_fbl::plugins::PluginReadResult {
        self.reader.read(request)
    }

    fn plan(&self, request: &adp_fbl::plugins::PluginPlanRequest<'_>) -> adp_fbl::plugins::PluginPlanResult {
        self.reader.plan(request)
    }

    fn template(&self, request: &adp_fbl::plugins::PluginTemplateRequest) -> Vec<u8> {
        self.reader.template(request)
    }

    fn watch(&self, last: &adp_fbl::plugins::PluginReadResult) -> Vec<String> {
        self.reader.watch(last)
    }
}

/// `$defs/ReaderResult` of a reader for `$defs/ReaderInput`: the body handed as the file it reads, and each file of
/// `files` (a registration, by its name) handed beside it. Its elements, each with its `parent` (null at the top), its
/// relations and its findings, each with its rule, severity, line (null where it has none) and message, as a
/// conformance case records them.
pub fn reader_result(reader: &dyn PersistencePlugin, input: &Json) -> Result<Json, String> {
    use adp_fbl::plugins::{PluginFile, PluginReadRequest};

    let body = input["body"].as_str().ok_or("The input has no `body`.")?;
    let mut files = vec![PluginFile::new("", body.as_bytes().to_vec())];
    for (name, text) in input["files"].as_object().into_iter().flatten() {
        files.push(PluginFile::new(
            name.clone(),
            text.as_str().unwrap_or_default().as_bytes().to_vec(),
        ));
    }
    // FBL 0.26: a folder's listing, the paths the plugin learns of without their bytes.
    let listing: Vec<String> = input["listing"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.as_str().map(str::to_owned))
        .collect();
    let read = reader.read(&PluginReadRequest {
        files,
        supplementary_entries: listing,
    });
    let mut elements = Vec::new();
    let mut relations = Vec::new();
    for element in &read.elements {
        let attributes: Map<String, Json> = element
            .attributes
            .iter()
            .map(|(key, value)| (key.clone(), json_of(value)))
            .collect();
        let mut entry = Map::new();
        entry.insert("id".into(), json!(element.id));
        entry.insert("type".into(), json!(element.type_name));
        if element.is_relation {
            entry.insert("source".into(), json!(element.source));
            entry.insert("target".into(), json!(element.target));
        } else {
            entry.insert("parent".into(), json!(element.parent_id));
        }
        entry.insert("attributes".into(), Json::Object(attributes));
        if element.is_relation {
            relations.push(Json::Object(entry));
        } else {
            elements.push(Json::Object(entry));
        }
    }
    let findings: Vec<Json> = read
        .findings
        .iter()
        .map(|finding| {
            let mut entry = Map::new();
            entry.insert("rule".into(), json!(finding.code));
            entry.insert(
                "severity".into(),
                json!(format!("{:?}", finding.severity).to_lowercase()),
            );
            entry.insert("line".into(), json!(finding.location.as_ref().map(|l| l.line)));
            entry.insert("message".into(), json!(finding.message));
            Json::Object(entry)
        })
        .collect();
    Ok(json!({"elements": elements, "relations": relations, "findings": findings}))
}

/// A CEL value as JSON.
fn json_of(value: &adp_cel::Value) -> Json {
    match value {
        adp_cel::Value::Null => Json::Null,
        adp_cel::Value::Bool(flag) => json!(flag),
        adp_cel::Value::Int(number) => json!(number),
        adp_cel::Value::Double(number) => json!(number),
        adp_cel::Value::String(text) => json!(text),
        adp_cel::Value::List(items) => Json::Array(items.iter().map(json_of).collect()),
        adp_cel::Value::Map(map) => Json::Object(map.iter().map(|(k, v)| (k.clone(), json_of(v))).collect()),
        other => json!(other.to_string()),
    }
}

/// The routings of these capabilities, as a scene draws a `routing: { plugin }` (DISL §6.10) by its capability's name.
impl RoutePlugins for Capabilities {
    fn route(&self, name: &str, from: Point, to: Point, ends: &RouteEnds) -> Option<Path> {
        self.routings.get(name)?.route(from, to, ends)
    }
}

/// `layout.twoSidedTree` over `$defs/LayoutInput`: the tree is the nodes' `parent` and `order`, from the first of
/// `roots` (else the node without a parent); a node's `side` attribute fixes a first-level node to `right` or `left`,
/// and a node whose `folded` or `collapsed` attribute is true hides its descendants.
struct TwoSidedTree;

impl LayoutCapability for TwoSidedTree {
    fn place(&self, input: &Json, args: &Json) -> Result<Vec<(String, f64, f64)>, String> {
        use two_sided_tree::{Gaps, Side, TreeNode, layout};

        let defaults = Gaps::default();
        let number = |name: &str, default: f64| args.get(name).and_then(Json::as_f64).unwrap_or(default);
        let gaps = Gaps {
            spacing: number("spacing", defaults.spacing),
            level_gap: number("levelGap", defaults.level_gap),
            minimum_gap_ratio: number("minimumGapRatio", defaults.minimum_gap_ratio),
        };

        let nodes = input["nodes"].as_array().ok_or("The input has no `nodes`.")?;
        let mut children: BTreeMap<&str, Vec<(i64, usize)>> = BTreeMap::new();
        let mut collapsed = Vec::new();
        for (index, node) in nodes.iter().enumerate() {
            if let Some(parent) = node["parent"].as_str() {
                let order = node["order"].as_i64().unwrap_or(index as i64);
                children.entry(parent).or_default().push((order, index));
            }
            let attributes = &node["attributes"];
            if [&attributes["folded"], &attributes["collapsed"]]
                .iter()
                .any(|v| v.as_bool() == Some(true))
            {
                collapsed.push(node["id"].as_str().unwrap_or_default().to_owned());
            }
        }
        for list in children.values_mut() {
            list.sort();
        }
        let root = input["roots"]
            .as_array()
            .and_then(|r| r.first())
            .and_then(Json::as_str)
            .and_then(|id| nodes.iter().position(|n| n["id"].as_str() == Some(id)))
            .or_else(|| nodes.iter().position(|n| n["parent"].is_null()))
            .ok_or("The input has no root.")?;

        fn tree(nodes: &[Json], index: usize, children: &BTreeMap<&str, Vec<(i64, usize)>>, depth: usize) -> TreeNode {
            let node = &nodes[index];
            let id = node["id"].as_str().unwrap_or_default();
            let side = match node["attributes"]["side"].as_str().map(str::to_lowercase).as_deref() {
                Some("left") => Some(Side::Left),
                Some("right") => Some(Side::Right),
                _ => None,
            };
            TreeNode {
                id: id.to_owned(),
                width: node["width"].as_f64().unwrap_or(0.0),
                height: node["height"].as_f64().unwrap_or(0.0),
                side,
                children: children
                    .get(id)
                    .into_iter()
                    .flatten()
                    .filter(|_| depth < nodes.len())
                    .map(|(_, child)| tree(nodes, *child, children, depth + 1))
                    .collect(),
            }
        }

        let boxes = layout(&tree(nodes, root, &children, 0), &gaps, &|id| {
            collapsed.iter().any(|c| c == id)
        });
        Ok(boxes.into_iter().map(|(id, rect)| (id, rect.x, rect.y)).collect())
    }
}
