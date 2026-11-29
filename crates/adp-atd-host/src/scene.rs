//! A document's drawing for a host that draws nodes and edges (`contracts/described-tool.md`, `view`): the scene
//! the desktop canvas paints, placed as it places it, and told as the frame's `Scene`: a node with its box, its
//! shape, its parts and its labels, an edge with its line, its ends' markers and its labels. Nothing here knows a
//! tool type: a primitive is told by its owner and its role alone.

use std::collections::{BTreeMap, HashMap};

use adp_diagram::ElementKind;
use adp_disl::DislEnv;
use adp_drawing::placement::{self, Mapping, Placed, Scales};
use adp_scene::definition::compartments::Folding;
use adp_scene::definition::labels::TextAnchor;
use adp_scene::notation::catalog::MarkerKind;
use adp_scene::scene::{
    EdgePrimitive, HookKind, MarkerShape, Owner, Primitive, Role, ShapePrimitive, StandardRoutePlugins, TextRun,
};
use adp_scene::style::{Colour, Stroke};
use adp_scene::{
    DiagramDefinition, EstimatedMetrics, Evaluator, Path, PathCommand, Point, Rect, Scene, SceneOptions, TextMetrics,
    Theme, build_scene, compile_notation,
};
use serde_json::{Map, Value as Json, json};

use crate::Reading;

/// How far above its baseline the middle of a line of text is, as a share of its font's size.
const MIDDLE: f64 = 0.35;
/// A line's height, as a share of its font's size, where a label has one line only.
const LINE: f64 = 1.3;

/// A document as it is drawn: the scene, where each node was placed and how, and the notation it was drawn by.
pub(crate) struct Drawn {
    pub scene: Scene,
    pub placed: Placed,
    /// How a point of the canvas with nothing on it reads in the diagram's units.
    pub drop_mapping: Mapping,
    pub definition: DiagramDefinition,
    /// The value of every token of the theme in each of its two modes.
    pub tokens: BTreeMap<String, (Option<String>, Option<String>)>,
}

impl Drawn {
    /// The id of the first label of `element` the scene draws: what an edit in place of the element edits.
    pub fn first_label(&self, element: &str) -> Option<String> {
        self.scene.primitives.iter().find_map(|p| match p {
            Primitive::Text(TextRun {
                owner: Owner::Element(id) | Owner::Relation(id),
                role: Role::Label { id: label, .. },
                ..
            }) if id == element => Some(label.clone()),
            _ => None,
        })
    }

    /// The node whose box holds `point`, the one drawn last first.
    pub fn node_at(&self, point: Point) -> Option<String> {
        let mut found = None;
        for primitive in &self.scene.primitives {
            if let Primitive::Shape(ShapePrimitive {
                owner: Owner::Element(id),
                role: Role::Body,
                ..
            }) = primitive
                && self.placed.rects.get(id).is_some_and(|r| r.contains(point))
            {
                found = Some(id.clone());
            }
        }
        found
    }
}

/// Draws the document of `reading` as the desktop canvas draws it, with text measured by estimate.
pub(crate) fn draw(reading: &Reading) -> Result<Drawn, String> {
    let documents = reading.workspace.documents();
    let document = documents.get(&reading.body_path).ok_or("The document is not open.")?;
    let specification = document.tool().definition.specification();
    let definition = compile_notation(specification).map_err(|e| e.to_string())?;
    let evaluator = Evaluator::new(
        &definition.specification,
        Theme::of(&definition.specification, None),
        DislEnv::default(),
    );
    let diagram = &document.model().diagram;
    document.bind_views();
    let laid_out = document.laid_out();
    let positions = laid_out.clone().unwrap_or_else(|| document.positions());
    let extents = document.extents();
    let module = document.tool().module.as_deref();
    let time_axis = placement::time_axis(specification);
    let time_scale = time_axis.and_then(|axis| {
        placement::fitted_time_scale(positions.iter().map(|(id, (x, _))| {
            let width = match extents.get(id).and_then(|e| e.width) {
                Some(adp_diagram::Length::Domain(width)) => width,
                _ => 0.0,
            };
            (*x, x + width)
        }))
        .or(Some(axis.units_per_second))
    });
    let placed = placement::place(
        &definition,
        &evaluator,
        diagram,
        &positions,
        &extents,
        &EstimatedMetrics,
        laid_out.is_some(),
        module,
        time_scale,
    );
    let folding = Folding::default();
    let options = SceneOptions {
        selection: &[],
        folding: &folding,
        metrics: &EstimatedMetrics,
        plugins: &StandardRoutePlugins,
        shown: None,
    };
    let scene = build_scene(&definition, &evaluator, diagram, &placed.rects, &options);
    let drop_mapping = placement::drop_mapping(
        specification,
        diagram,
        Scales {
            time: time_scale,
            module: module.is_some_and(|m| m.position_at(0.0, 0.0).is_some()),
        },
    );
    // Every token a colour of the scene names, in the two modes a host draws in.
    let (light, dark) = (
        Theme::of(&definition.specification, Some("light")),
        Theme::of(&definition.specification, Some("dark")),
    );
    let mut tokens = BTreeMap::new();
    let mut note = |colour: &Option<Colour>| {
        if let Some(token) = colour.as_ref().and_then(|c| c.token.clone()) {
            let values = (light.text_of(&token), dark.text_of(&token));
            tokens.entry(token).or_insert(values);
        }
    };
    for primitive in &scene.primitives {
        match primitive {
            Primitive::Shape(shape) => {
                note(&shape.fill);
                note(&shape.stroke.as_ref().and_then(|s| s.colour.clone()));
            }
            Primitive::Text(text) => note(&text.font.colour),
            Primitive::Edge(edge) => note(&edge.stroke.colour),
            Primitive::Hook(_) => {}
        }
    }
    Ok(Drawn {
        scene,
        placed,
        drop_mapping,
        definition,
        tokens,
    })
}

fn round(value: f64) -> Json {
    let rounded = (value * 1000.0).round() / 1000.0;
    json!(if rounded == 0.0 { 0.0 } else { rounded })
}

fn box_of(rect: &Rect) -> Json {
    json!({ "x": round(rect.x), "y": round(rect.y), "width": round(rect.width), "height": round(rect.height) })
}

/// A colour as the frame's paint: the token it names where it names one, else its value.
fn paint(colour: &Option<Colour>) -> Json {
    match colour {
        Some(Colour { token: Some(token), .. }) => json!({ "token": token }),
        Some(Colour { value: Some(value), .. }) => json!(value),
        _ => json!("none"),
    }
}

fn stroke_of(stroke: Option<&Stroke>) -> Json {
    match stroke {
        Some(stroke) => {
            let mut one = Map::new();
            one.insert("color".into(), paint(&stroke.colour));
            one.insert("width".into(), round(stroke.width));
            if !stroke.dash.is_empty() {
                one.insert("dash".into(), json!(stroke.dash));
            }
            Json::Object(one)
        }
        None => json!({ "width": 0 }),
    }
}

fn style_of(shape: &ShapePrimitive) -> Json {
    let mut style = Map::new();
    style.insert("fill".into(), paint(&shape.fill));
    style.insert("stroke".into(), stroke_of(shape.stroke.as_ref()));
    if shape.opacity < 1.0 {
        style.insert("opacity".into(), round(shape.opacity));
    }
    Json::Object(style)
}

/// A path's steps as the frame's; an arc, which the frame has no step for, as the lines along it.
fn commands(path: &Path) -> Vec<Json> {
    let point = |op: &str, to: &Point| json!({ "op": op, "x": round(to.x), "y": round(to.y) });
    if path.commands.iter().any(|c| matches!(c, PathCommand::ArcTo { .. })) {
        let mut steps: Vec<Json> = path
            .points_every(2.0)
            .iter()
            .enumerate()
            .map(|(index, to)| point(if index == 0 { "M" } else { "L" }, to))
            .collect();
        if matches!(path.commands.last(), Some(PathCommand::Close)) {
            steps.push(json!({ "op": "Z" }));
        }
        return steps;
    }
    path.commands
        .iter()
        .map(|command| match command {
            PathCommand::MoveTo(to) => point("M", to),
            PathCommand::LineTo(to) => point("L", to),
            PathCommand::QuadTo { control, to } => json!({
                "op": "Q", "cx": round(control.x), "cy": round(control.y), "x": round(to.x), "y": round(to.y),
            }),
            PathCommand::CubicTo { first, second, to } => json!({
                "op": "C", "c1x": round(first.x), "c1y": round(first.y), "c2x": round(second.x),
                "c2y": round(second.y), "x": round(to.x), "y": round(to.y),
            }),
            PathCommand::ArcTo { to, .. } => point("L", to),
            PathCommand::Close => json!({ "op": "Z" }),
        })
        .collect()
}

fn shape_of(shape: &ShapePrimitive, name: &str) -> Json {
    let bounds = shape.path.bounds().unwrap_or_default();
    json!({ "kind": "path", "name": name, "box": box_of(&bounds), "commands": commands(&shape.path) })
}

/// What a role is called as the id of a part.
fn part_id(role: &Role, index: usize) -> String {
    match role {
        Role::Part(id) | Role::Decoration(id) | Role::Link(id) => id.clone(),
        Role::Segment(n) => format!("segment-{n}"),
        Role::Divider(n) => format!("divider-{n}"),
        _ => format!("part-{index}"),
    }
}

/// The lines of one label, as they are drawn.
#[derive(Default)]
struct LabelRuns<'a> {
    runs: Vec<&'a TextRun>,
}

impl<'a> LabelRuns<'a> {
    /// The label's lines in their order, the box they are spread over, and how they are held in it.
    fn laid_out(&self) -> (Vec<&'a TextRun>, Rect, &'static str) {
        let mut runs = self.runs.clone();
        runs.sort_by_key(|run| match run.role {
            Role::Label { line, .. } => line,
            _ => 0,
        });
        let first = runs[0];
        let size = first.font.size;
        // The lines are spread evenly over the box, each drawn about its middle: the box is as tall as the lines are
        // apart, times their number, and starts half a line above the first one's middle.
        let pitch = match runs.as_slice() {
            [a, b, ..] => (b.position.y - a.position.y).abs().max(1.0),
            _ => size * LINE,
        };
        let top = first.position.y - size * MIDDLE - pitch / 2.0;
        let width = runs
            .iter()
            .map(|run| EstimatedMetrics.width(&run.text, run.font.size))
            .fold(0.0, f64::max);
        let (x, align) = match first.anchor {
            TextAnchor::Start => (first.position.x, "start"),
            TextAnchor::Middle => (first.position.x - width / 2.0, "center"),
            TextAnchor::End => (first.position.x - width, "end"),
        };
        let area = Rect::new(x, top, width, pitch * runs.len() as f64);
        (runs, area, align)
    }
}

/// A label as the frame draws one held at its point: its text, the box its lines are spread over, and how it is
/// held in it.
fn label_of(id: &str, label: &LabelRuns<'_>, edit_text: Option<String>) -> Json {
    let (runs, area, align) = label.laid_out();
    let first = runs[0];
    let size = first.font.size;
    let text: Vec<&str> = runs.iter().map(|run| run.text.as_str()).collect();
    let text = text.join("\n");
    let mut font = Map::new();
    font.insert("color".into(), paint(&first.font.colour));
    if first.font.weight != 400 {
        font.insert("weight".into(), json!(first.font.weight));
    }
    if first.font.underline {
        font.insert("decoration".into(), json!("underline"));
    }
    let mut one = Map::new();
    one.insert("id".into(), json!(id));
    one.insert("editText".into(), json!(edit_text.unwrap_or_else(|| text.clone())));
    one.insert("text".into(), json!(text));
    one.insert("box".into(), box_of(&area));
    one.insert("position".into(), json!("outside"));
    one.insert("align".into(), json!(align));
    one.insert("fontSize".into(), round(size));
    one.insert("style".into(), json!({ "font": font }));
    one.insert(
        "editable".into(),
        if first.editable { json!("inline") } else { json!(false) },
    );
    one.insert("wrap".into(), json!("none"));
    one.insert("overflow".into(), json!("visible"));
    if let Some(tooltip) = &first.tooltip {
        one.insert("tooltip".into(), json!(tooltip));
    }
    Json::Object(one)
}

/// A marker by the name the frame draws it by (DISL Appendix B.3).
fn marker_name(marker: Option<&MarkerShape>) -> &'static str {
    match marker.map(|m| (m.kind, m.filled)) {
        None | Some((MarkerKind::None, _)) => "none",
        Some((MarkerKind::Arrow, _)) => "arrowFilled",
        Some((MarkerKind::OpenArrow, _)) => "arrow",
        Some((MarkerKind::Diamond, true)) => "diamondFilled",
        Some((MarkerKind::Diamond, false)) => "diamond",
        Some((MarkerKind::Circle, true)) => "circleFilled",
        Some((MarkerKind::Circle, false)) => "circle",
    }
}

/// The strokes of a shape that crosses a line, each as a bar at its middle, turned as it is drawn.
fn bars(shape: &ShapePrimitive) -> Vec<Json> {
    let mut found = Vec::new();
    let mut from: Option<Point> = None;
    for command in &shape.path.commands {
        match command {
            PathCommand::MoveTo(to) => from = Some(*to),
            PathCommand::LineTo(to) => {
                if let Some(start) = from {
                    let (dx, dy) = (to.x - start.x, to.y - start.y);
                    found.push(json!({
                        "marker": "bar",
                        "params": { "width": round(dx.hypot(dy)) },
                        "x": round((start.x + to.x) / 2.0),
                        "y": round((start.y + to.y) / 2.0),
                        // The frame draws a bar upright and turns it: a stroke that is upright is turned by nothing.
                        "angle": round(dy.atan2(dx).to_degrees() - 90.0),
                    }));
                }
                from = Some(*to);
            }
            _ => {}
        }
    }
    found
}

/// What the scene draws for one node or one edge, in the order it draws it.
#[derive(Default)]
struct Pieces<'a> {
    body: Option<&'a ShapePrimitive>,
    parts: Vec<&'a ShapePrimitive>,
    labels: Vec<(String, LabelRuns<'a>)>,
    edge: Option<&'a EdgePrimitive>,
    anchors: Vec<(String, Rect)>,
    resizes: bool,
    extent: Option<Rect>,
}

impl<'a> Pieces<'a> {
    fn label(&mut self, id: &str) -> &mut LabelRuns<'a> {
        if let Some(index) = self.labels.iter().position(|(known, _)| known == id) {
            return &mut self.labels[index].1;
        }
        self.labels.push((id.to_owned(), LabelRuns::default()));
        &mut self.labels.last_mut().expect("pushed").1
    }
}

/// The frame's `Scene` of a drawn document.
pub(crate) fn view(reading: &Reading, drawn: &Drawn) -> Json {
    let documents = reading.workspace.documents();
    let elements = reading.session.delivered();
    let by_id: HashMap<&str, &adp_diagram::DiagramElement> = elements.iter().map(|e| (e.id.as_str(), e)).collect();
    let mut order: Vec<(bool, String)> = Vec::new();
    let mut pieces: HashMap<(bool, String), Pieces<'_>> = HashMap::new();
    for primitive in &drawn.scene.primitives {
        let key = match primitive.owner() {
            Owner::Element(id) => (false, id.clone()),
            Owner::Relation(id) => (true, id.clone()),
            Owner::Canvas => continue,
        };
        if !pieces.contains_key(&key) {
            order.push(key.clone());
        }
        let entry = pieces.entry(key).or_default();
        match primitive {
            Primitive::Shape(shape) => {
                if let Some(area) = shape.path.bounds() {
                    entry.extent = Some(entry.extent.map_or(area, |e| e.union(&area)));
                }
                if shape.role == Role::Body && entry.body.is_none() {
                    entry.body = Some(shape);
                } else {
                    entry.parts.push(shape);
                }
            }
            Primitive::Text(text) => {
                // A line's label and a mark beside it are each a label of their own, held at their own point.
                let label = match &text.role {
                    Role::Label { id, .. } => id.clone(),
                    Role::LineLabel => format!("label-{}", entry.labels.len() + 1),
                    Role::Mark => format!("mark-{}", entry.labels.len() + 1),
                    _ => continue,
                };
                entry.label(&label).runs.push(text);
            }
            Primitive::Edge(edge) => {
                if entry.edge.is_none() {
                    entry.edge = Some(edge);
                }
            }
            Primitive::Hook(hook) => match &hook.kind {
                HookKind::Anchor { name, .. } => entry.anchors.push((name.clone(), hook.area)),
                HookKind::ResizeHandle(_) => entry.resizes = true,
                _ => {}
            },
        }
    }

    let connects = !drawn.definition.relation_types.is_empty();
    let (mut nodes, mut edges) = (Vec::new(), Vec::new());
    let mut bounds: Option<Rect> = None;
    for key in &order {
        let entry = &pieces[key];
        let (relation, id) = key;
        let type_name = by_id
            .get(id.as_str())
            .map(|e| e.element_type.clone())
            .unwrap_or_default();
        let labels: Vec<Json> = entry
            .labels
            .iter()
            .filter(|(_, label)| !label.runs.is_empty())
            .map(|(label, runs)| label_of(label, runs, reading.session.label_text(documents, id, label)))
            .collect();
        if *relation {
            let Some(line) = entry.edge else { continue };
            let element = by_id.get(id.as_str());
            let mut edge = Map::new();
            edge.insert("id".into(), json!(id));
            edge.insert("type".into(), json!(type_name));
            edge.insert(
                "source".into(),
                json!(element.and_then(|e| e.source.clone()).unwrap_or_default()),
            );
            edge.insert(
                "target".into(),
                json!(element.and_then(|e| e.target.clone()).unwrap_or_default()),
            );
            edge.insert("routing".into(), json!("bezier"));
            edge.insert("path".into(), Json::Array(commands(&line.path)));
            edge.insert("stroke".into(), stroke_of(Some(&line.stroke)));
            edge.insert("sourceMarker".into(), json!(marker_name(line.start.as_ref())));
            edge.insert("targetMarker".into(), json!(marker_name(line.end.as_ref())));
            if !labels.is_empty() {
                edge.insert("labels".into(), Json::Array(labels));
            }
            let mids: Vec<Json> = entry
                .parts
                .iter()
                .filter(|shape| shape.role == Role::Bars)
                .flat_map(|shape| bars(shape))
                .collect();
            if !mids.is_empty() {
                edge.insert("midMarkers".into(), Json::Array(mids));
            }
            if let Some(tooltip) = &line.tooltip {
                edge.insert("tooltip".into(), json!(tooltip));
            }
            edges.push(Json::Object(edge));
            continue;
        }
        // A node the scene places itself, at the middle of what it stands for, takes the room of what is drawn of it.
        let drawn_room = entry
            .labels
            .iter()
            .filter(|(_, label)| !label.runs.is_empty())
            .map(|(_, label)| label.laid_out().1)
            .fold(entry.extent, |room, area| Some(room.map_or(area, |r| r.union(&area))));
        let Some(area) = drawn.placed.rects.get(id).copied().or(drawn_room) else {
            continue;
        };
        bounds = Some(bounds.map_or(area, |b| b.union(&area)));
        let element_type = drawn.definition.element_type(&type_name);
        let draggable = element_type.is_some_and(|t| t.draggable);
        let corners = [
            (area.x, area.y),
            (area.x + area.width, area.y),
            (area.x + area.width, area.y + area.height),
            (area.x, area.y + area.height),
        ];
        let mut node = Map::new();
        node.insert("id".into(), json!(id));
        node.insert("type".into(), json!(type_name));
        node.insert("box".into(), box_of(&area));
        node.insert("system".into(), json!("canvas"));
        node.insert(
            "shape".into(),
            match entry.body {
                Some(body) => shape_of(body, "body"),
                None => json!({ "kind": "none", "name": "none", "box": box_of(&area) }),
            },
        );
        node.insert(
            "outline".into(),
            json!({ "kind": "polygon", "points": corners.iter().map(|(x, y)| json!({ "x": round(*x), "y": round(*y) })).collect::<Vec<_>>() }),
        );
        node.insert("style".into(), entry.body.map_or_else(|| json!({}), style_of));
        node.insert("params".into(), json!({}));
        node.insert(
            "parts".into(),
            Json::Array(
                entry
                    .parts
                    .iter()
                    .enumerate()
                    .map(|(index, shape)| {
                        let id = part_id(&shape.role, index);
                        let mut part = json!({
                            "id": id, "box": box_of(&shape.path.bounds().unwrap_or_default()),
                            "shape": shape_of(shape, &id), "style": style_of(shape), "hit": false,
                        });
                        if let Some(tooltip) = &shape.tooltip {
                            part["tooltip"] = json!(tooltip);
                        }
                        part
                    })
                    .collect(),
            ),
        );
        node.insert("handles".into(), json!([]));
        node.insert("labels".into(), Json::Array(labels));
        node.insert("compartments".into(), json!([]));
        node.insert("badges".into(), json!([]));
        node.insert("pinned".into(), json!(false));
        if let Some(tooltip) = entry.body.and_then(|b| b.tooltip.clone()) {
            node.insert("tooltip".into(), json!(tooltip));
        }
        node.insert("movable".into(), json!({ "x": draggable, "y": draggable }));
        node.insert("resizable".into(), json!({ "x": entry.resizes, "y": entry.resizes }));
        // A line may be drawn out of a node some relation may leave.
        let leaves = connects && !reading.session.relation_types_between(documents, id, None).is_empty();
        node.insert("connectable".into(), json!(leaves));
        if !entry.anchors.is_empty() {
            let anchors: Vec<Json> = entry
                .anchors
                .iter()
                .map(|(name, at)| {
                    let centre = at.centre();
                    json!({ "id": name, "x": round(centre.x), "y": round(centre.y) })
                })
                .collect();
            node.insert("anchors".into(), Json::Array(anchors));
        }
        node.insert("selectable".into(), json!(true));
        node.insert("deletable".into(), json!(element_type.is_some_and(|t| t.deletable)));
        node.insert("dimmed".into(), json!(false));
        nodes.push(Json::Object(node));
    }
    let _ = ElementKind::Node;

    let mut scene = Map::new();
    scene.insert("viewpoint".into(), json!(reading.session.viewpoint()));
    scene.insert("system".into(), json!("canvas"));
    scene.insert("nodes".into(), Json::Array(nodes));
    scene.insert("edges".into(), Json::Array(edges));
    scene.insert("filtered".into(), json!([]));
    if let Some(bounds) = bounds {
        scene.insert("bounds".into(), box_of(&bounds));
    }
    scene.insert("findings".into(), json!([]));
    if let Some(text) = &drawn.scene.empty_text {
        scene.insert("empty".into(), json!({ "text": text }));
    }
    let tokens: Map<String, Json> = drawn
        .tokens
        .iter()
        .map(|(token, (light, dark))| {
            let mut modes = Map::new();
            if let Some(light) = light {
                modes.insert("light".into(), json!(light));
            }
            if let Some(dark) = dark {
                modes.insert("dark".into(), json!(dark));
            }
            (token.clone(), Json::Object(modes))
        })
        .collect();
    scene.insert("tokens".into(), Json::Object(tokens));
    Json::Object(scene)
}
