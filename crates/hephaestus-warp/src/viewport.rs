#[path = "gestures.rs"]
mod gestures;
#[path = "inspector.rs"]
mod inspector;
#[path = "solid_ui.rs"]
mod solid_ui;
#[path = "workspace.rs"]
mod workspace;
use super::camera::Pose;
use super::clip::Clip;
use super::mesh::{Form, FormKind, Grid, Surface, UNIT};
use super::preview::{Mode, Preview};
use super::solid::{Kind, Scene};
use super::{Point, Projection, Quad, Request};
use crate::controls::Control;
use gpui::{
    App, Application, Bounds, Context, MouseButton, PathBuilder, Pixels, RenderImage, Window,
    WindowBounds, WindowOptions, canvas, div, fill, point, prelude::*, px, rgb, size,
};
use hephaestus_frame::number::{NumberEditor, NumberSpec, NumberState, number, number_key};
use i_overlay::{
    core::{fill_rule::FillRule, overlay_rule::OverlayRule},
    float::single::SingleFloatOverlay,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};
use workspace::Navigation;

type ScreenPoint = gpui::Point<Pixels>;
type Edit = (Quad, Grid, Option<Pose>, Vec<Clip>, Option<Scene>);
type Outcome = Rc<RefCell<Result<Option<Edit>, String>>>;
#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Corners,
    Mesh,
    Camera,
    Clip,
    Solid,
}
struct Ink {
    layer: usize,
    glyph: usize,
    color: u32,
    contours: Vec<Vec<Point>>,
}

struct MeshDrag {
    index: usize,
    start: ScreenPoint,
    handle: Point,
    origin: ScreenPoint,
    scale: f64,
    moved: bool,
}

struct View {
    mesh_drag: Option<MeshDrag>,
    source: Quad,
    target: Quad,
    corner_start: Option<(Point, Quad)>,
    grid: Grid,
    clips: Vec<Clip>,
    layer: usize,
    tool: Tool,
    pose: Option<Pose>,
    local: bool,
    rotating: bool,
    vanishing: Option<bool>,
    show_tangents: bool,
    mesh_node: usize,
    start: Option<(ScreenPoint, Pose)>,
    preview: Preview,
    resolution: Point,
    ink: Arc<Vec<Ink>>,
    solid: Option<Scene>,
    solid_stamp: Option<(Option<Scene>, Vec<Clip>)>,
    request: Rc<Request>,
    axis: usize,
    control: Control,
    whole_sign: bool,
    letter: Option<usize>,
    solid_start: Option<(Point, Scene)>,
    depth_control: bool,
    frame: Option<Arc<RenderImage>>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    dragging: Option<usize>,
    navigation: Navigation,
    pan_start: Option<(ScreenPoint, Point)>,
    view_panel: bool,
    advanced: bool,
    numbers: NumberState,
    guides: bool,
    previous: Option<Edit>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    focus: gpui::FocusHandle,
    reference: Option<Arc<RenderImage>>,
    message: Option<String>,
    result: Outcome,
}

fn fit(bounds: Bounds<Pixels>, resolution: Point, navigation: Navigation) -> (ScreenPoint, f64) {
    let scale = (f32::from(bounds.size.width) as f64 / resolution[0])
        .min(f32::from(bounds.size.height) as f64 / resolution[1])
        * navigation.zoom;
    let center = bounds.center();
    (
        point(
            center.x - px((navigation.center[0] * scale) as f32),
            center.y - px((navigation.center[1] * scale) as f32),
        ),
        scale,
    )
}

fn to_screen(origin: ScreenPoint, scale: f64, [x, y]: Point) -> ScreenPoint {
    point(
        origin.x + px((x * scale) as f32),
        origin.y + px((y * scale) as f32),
    )
}

impl View {
    fn update_ink(&mut self) {
        if self.solid_stamp.as_ref().is_some_and(|(scene, clips)| {
            scene == &self.solid && (self.solid.is_none() || clips == &self.clips)
        }) {
            return;
        }
        match ink(&self.request, self.solid.as_ref(), &self.clips) {
            Ok(art) => self.ink = Arc::new(art),
            Err(e) => {
                self.ink = Arc::default();
                self.message = Some(e);
            }
        }
        self.solid_stamp = Some((
            self.solid.clone(),
            if self.solid.is_some() {
                self.clips.clone()
            } else {
                Vec::new()
            },
        ));
    }
    fn form(&mut self, kind: FormKind) {
        let q = self.source;
        let length = |a: Point, b: Point| (a[0] - b[0]).hypot(a[1] - b[1]);
        let aspect =
            (length(q[0], q[1]) + length(q[3], q[2])) / (length(q[0], q[3]) + length(q[1], q[2]));
        let degrees = self.grid.form.map(|f| f.degrees).unwrap_or(45.);
        self.grid.form = Some(Form {
            kind,
            degrees,
            aspect,
        });
    }
    fn set_pose(&mut self, pose: Pose) {
        if let Ok(quad) = pose.quad() {
            self.target = quad;
            self.pose = Some(pose);
        }
    }
    fn handles(&self) -> Vec<Point> {
        match self.tool {
            Tool::Clip => {
                if self.solid.is_some() && self.clips[self.layer].linked {
                    return Vec::new();
                }
                return Surface::new(self.source, self.target, &self.grid)
                    .and_then(|s| self.clips[self.layer].handles(&s))
                    .unwrap_or_default();
            }
            Tool::Solid => return self.solid_handles().unwrap_or_default(),
            Tool::Corners => {
                let mut points = self.target.to_vec();
                for i in 0..4 {
                    points.push(std::array::from_fn(|a| {
                        (self.target[i][a] + self.target[(i + 1) % 4][a]) * 0.5
                    }));
                }
                return points;
            }
            Tool::Camera => {
                let (_, scale) = fit(self.bounds.get(), self.resolution, self.navigation);
                return self
                    .pose
                    .as_ref()
                    .and_then(|p| p.handles(self.local, 50.0 / scale.max(0.01)).ok())
                    .map(Vec::from)
                    .unwrap_or_default();
            }
            Tool::Mesh => {}
        }
        let Ok(s) = Surface::new(self.source, self.target, &self.grid) else {
            return Vec::new();
        };
        let mut points: Vec<_> = (0..self.grid.offsets.len())
            .filter_map(|i| s.map_uv(self.grid.node(i)).ok())
            .collect();
        if self.show_tangents {
            let node = self.mesh_node.min(self.grid.offsets.len() - 1);
            if let Ok(plane) = Projection::new(UNIT, self.target) {
                points.extend(
                    self.grid
                        .sides(node)
                        .iter()
                        .filter_map(|&side| plane.point(self.grid.handle(node, side)).ok()),
                );
            }
        }
        points
    }
    fn hit(&self, p: ScreenPoint) -> Option<usize> {
        let (origin, scale) = fit(self.bounds.get(), self.resolution, self.navigation);
        if !self.guides {
            return None;
        }
        self.handles()
            .iter()
            .enumerate()
            .filter_map(|(i, &q)| {
                let a = to_screen(origin, scale, q);
                let distance = f32::from(a.x - p.x).hypot(f32::from(a.y - p.y));
                (distance <= 14.0).then_some((i, distance))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }
}

fn button(label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(label)
        .px_3()
        .py_1()
        .rounded_md()
        .bg(rgb(0x33383f))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(0x4a5059)))
        .child(label)
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.tool != Tool::Mesh || self.dragging.is_none() {
            self.mesh_drag = None;
        }
        self.record();
        let navigation = self.navigation;
        let guides = self.guides;
        let texture_pivot = self.tool == Tool::Solid && self.control == Control::Texture;
        let mesh_node = self.mesh_node.min(self.grid.offsets.len() - 1);
        let (source, target, res) = (self.source, self.target, self.resolution);
        let (grid, handles, tool) = (self.grid.clone(), self.handles(), self.tool);
        let manipulating = self.dragging.is_some() || self.numbers.dragging();
        let solid_drag = manipulating && tool == Tool::Solid;
        let rings = self.rings();
        let mut wire = if tool == Tool::Solid {
            self.wire().unwrap_or_default()
        } else {
            Vec::new()
        };
        if (solid_drag
            || (tool == Tool::Solid && self.control == Control::Texture && self.letter.is_some()))
            && let Some(scene) = &self.solid
        {
            if let Ok(surface) = Surface::new(source, target, &grid) {
                let basis = self.request.basis.get().unwrap();
                if let Ok(outlines) =
                    basis.selection_boxes(scene, &self.request.layers[self.layer], self.letter)
                {
                    wire.extend(
                        outlines
                            .iter()
                            .filter_map(|outline| surface.contour(outline).ok()),
                    );
                }
            }
        }
        let solid = self.solid.is_some();
        let overlay = if manipulating {
            None
        } else {
            self.preview
                .update(target, &grid, &self.clips, self.solid.as_ref())
        };
        let (clips, active_layer) = (self.clips.clone(), self.layer);
        let geometry = !solid_drag
            && (manipulating
                || self.preview.mode == Mode::Geometry
                || self.preview.error.is_some());
        if geometry {
            self.update_ink();
        }
        let (ink, frame, box_cell) = (
            self.ink.clone(),
            self.reference.clone().or_else(|| self.frame.clone()),
            self.bounds.clone(),
        );
        let drawing = canvas(
            move |bounds, _, _| {
                box_cell.set(bounds);
            },
            move |bounds, _, window, _| {
                let (origin, scale) = fit(bounds, res, navigation);
                let screen = |p| to_screen(origin, scale, p);
                let video = Bounds::new(
                    origin,
                    size(px((res[0] * scale) as f32), px((res[1] * scale) as f32)),
                );
                window.paint_quad(fill(video, rgb(0x14181c)));
                if let Some(frame) = frame {
                    let _ = window.paint_image(video, Default::default(), frame, 0, false);
                }
                if let Some(overlay) = overlay {
                    let [x, y, w, h] = overlay.rect;
                    let bounds = Bounds::new(
                        screen([res[0] * x, res[1] * y]),
                        size(
                            px((res[0] * w * scale) as f32),
                            px((res[1] * h * scale) as f32),
                        ),
                    );
                    let _ = window.paint_image(bounds, Default::default(), overlay.image, 0, false);
                }
                if (geometry || (guides && matches!(tool, Tool::Clip | Tool::Mesh)))
                    && let Ok(surface) = Surface::new(source, target, &grid)
                {
                    let masks: Vec<_> = clips
                        .iter()
                        .map(|clip| {
                            clip.shape.as_ref().and_then(|s| {
                                clip.visible(&surface).ok().map(|paths| (s.inverse, paths))
                            })
                        })
                        .collect();
                    for glyph in ink.iter().filter(|_| geometry) {
                        let mut path = PathBuilder::fill();
                        let mut contours: Vec<_> = glyph
                            .contours
                            .iter()
                            .filter_map(|p| surface.contour(p).ok())
                            .collect();
                        if let Some((inverse, mask)) = masks[glyph.layer]
                            .as_ref()
                            .filter(|_| !solid || !clips[glyph.layer].linked)
                        {
                            contours = contours
                                .overlay(
                                    mask,
                                    if *inverse {
                                        OverlayRule::Difference
                                    } else {
                                        OverlayRule::Intersect
                                    },
                                    FillRule::NonZero,
                                )
                                .into_iter()
                                .flatten()
                                .collect();
                        }
                        for points in contours {
                            let mut projected = points.into_iter();
                            let Some(first) = projected.next() else {
                                continue;
                            };
                            path.move_to(screen(first));
                            for p in projected {
                                path.line_to(screen(p));
                            }
                            path.close();
                        }
                        if let Ok(path) = path.build() {
                            window.paint_path(path, rgb(glyph.color));
                        }
                    }
                    if guides && tool == Tool::Clip {
                        if let Some((_, mask)) = masks[active_layer]
                            .as_ref()
                            .filter(|_| !solid || !clips[active_layer].linked)
                        {
                            let mut outline = PathBuilder::stroke(px(2.));
                            for contour in mask {
                                if let Some((first, rest)) = contour.split_first() {
                                    outline.move_to(screen(*first));
                                    for p in rest {
                                        outline.line_to(screen(*p));
                                    }
                                    outline.close();
                                }
                            }
                            if let Ok(path) = outline.build() {
                                window.paint_path(path, rgb(0x6ae6da));
                            }
                        }
                    }
                    if guides && tool == Tool::Mesh {
                        let mut lines = PathBuilder::stroke(px(1.));
                        for (n, vertical) in [(grid.rows, false), (grid.cols, true)] {
                            for i in 0..n {
                                for j in 0..=48 {
                                    let (a, b) = (i as f64 / (n - 1) as f64, j as f64 / 48.);
                                    let uv = if vertical { [a, b] } else { [b, a] };
                                    if let Ok(p) = surface.map_uv(uv) {
                                        if j == 0 {
                                            lines.move_to(screen(p));
                                        } else {
                                            lines.line_to(screen(p));
                                        }
                                    }
                                }
                            }
                        }
                        if let Ok(path) = lines.build() {
                            window.paint_path(path, rgb(0x68c8bd));
                        }
                    }
                }
                if !guides && !solid_drag {
                    return;
                }
                let mut path = PathBuilder::stroke(px(1.5));
                path.move_to(screen(target[0]));
                for &p in &target[1..] {
                    path.line_to(screen(p));
                }
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, rgb(0xffba67));
                }
                if !wire.is_empty() {
                    let mut lines = PathBuilder::stroke(px(1.));
                    for line in wire {
                        let mut pts = line.into_iter();
                        if let Some(first) = pts.next() {
                            lines.move_to(screen(first));
                            for p in pts {
                                lines.line_to(screen(p));
                            }
                        }
                    }
                    if let Ok(path) = lines.build() {
                        window.paint_path(path, rgb(0x68c8bd));
                    }
                }
                for (axis, ring) in rings.into_iter().enumerate() {
                    let mut line = PathBuilder::stroke(px(2.));
                    for (i, p) in ring.into_iter().enumerate() {
                        if i == 0 {
                            line.move_to(screen(p));
                        } else {
                            line.line_to(screen(p));
                        }
                    }
                    if let Ok(path) = line.build() {
                        window.paint_path(path, rgb([0xed756e, 0x85c784, 0x67a4ef][axis]));
                    }
                }
                if tool == Tool::Camera && handles.len() == 4 {
                    for (i, &p) in handles[1..].iter().enumerate() {
                        let mut axis = PathBuilder::stroke(px(3.));
                        axis.move_to(screen(handles[0]));
                        axis.line_to(screen(p));
                        if let Ok(path) = axis.build() {
                            window.paint_path(path, rgb([0xed756e, 0x85c784, 0x67a4ef][i]));
                        }
                    }
                }
                if tool == Tool::Mesh && handles.len() > grid.offsets.len() {
                    let mut lines = PathBuilder::stroke(px(1.5));
                    for &p in &handles[grid.offsets.len()..] {
                        lines.move_to(screen(handles[mesh_node]));
                        lines.line_to(screen(p));
                    }
                    if let Ok(path) = lines.build() {
                        window.paint_path(path, rgb(0xa78bfa));
                    }
                }
                for (i, p) in handles.into_iter().enumerate() {
                    let p = screen(p);
                    if texture_pivot {
                        for (thick, span, col) in [(5., 23., 0x162329), (2., 20., 0x6ae6da)] {
                            for (w, h) in [(span, thick), (thick, span)] {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(p.x - px(w * 0.5), p.y - px(h * 0.5)),
                                        size(px(w), px(h)),
                                    ),
                                    rgb(col),
                                ));
                            }
                        }
                        continue;
                    }
                    window.paint_quad(fill(
                        Bounds::new(point(p.x - px(5.), p.y - px(5.)), size(px(10.), px(10.))),
                        rgb(if tool == Tool::Camera {
                            [0xffffff, 0xed756e, 0x85c784, 0x67a4ef][i]
                        } else if tool == Tool::Mesh && i >= grid.offsets.len() {
                            0xa78bfa
                        } else if tool == Tool::Clip {
                            0x6ae6da
                        } else {
                            0xffba67
                        }),
                    ));
                }
            },
        )
        .size_full();
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e: &gpui::KeyDownEvent, w, cx| {
                if number_key(v, e, w, cx) {
                    return;
                }
                let k = &e.keystroke;
                if k.modifiers.control && (k.key == "z" || k.key == "y") {
                    v.history(k.key == "y" || k.modifiers.shift);
                    cx.notify();
                } else if !k.modifiers.control
                    && !k.modifiers.alt
                    && !k.modifiers.platform
                    && v.shortcut(&k.key)
                {
                    cx.notify();
                } else if k.key == "f5" && v.preview.available() {
                    v.preview.mode = if v.preview.mode == Mode::Result {
                        Mode::Original
                    } else {
                        Mode::Result
                    };
                    cx.notify();
                }
            }))
            .size_full()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .bg(rgb(0x20252b))
            .text_color(rgb(0xf2efe9))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        button("Corners")
                            .when(self.tool == Tool::Corners, |b| b.bg(rgb(0x805c38)))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.tool = Tool::Corners;
                                v.vanishing = None;
                                v.dragging = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        button("Mesh")
                            .when(self.tool == Tool::Mesh, |b| b.bg(rgb(0x805c38)))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.tool = Tool::Mesh;
                                v.dragging = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        button("3D")
                            .when(self.tool == Tool::Camera, |b| b.bg(rgb(0x805c38)))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.pose
                                    .get_or_insert_with(|| Pose::new(v.target, v.resolution));
                                v.tool = Tool::Camera;
                                v.dragging = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        button("Clip")
                            .when(self.tool == Tool::Clip, |b| b.bg(rgb(0x805c38)))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.tool = Tool::Clip;
                                v.dragging = None;
                                cx.notify();
                            })),
                    )
                    .when(self.clips.iter().any(|c| c.shape.is_some()), |bar| {
                        let all = self.clips.iter().filter(|c| c.shape.is_some()).all(|c| c.linked);
                        let any = self.clips.iter().any(|c| c.shape.is_some() && c.linked);
                        bar.child(button(if all { "Deform clips · On" } else if any { "Deform clips · Mixed" } else { "Deform clips · Off" })
                            .when(all, |b| b.bg(rgb(0x805c38)))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                let mut clips = v.clips.clone();
                                let result = Surface::new(v.source, v.target, &v.grid).and_then(|surface| {
                                    for (clip, layer) in clips.iter_mut().zip(&v.request.layers) {
                                        if clip.shape.is_none() || clip.linked != all {
                                            continue;
                                        }
                                        if clip.shape == layer.clip {
                                            clip.linked = !all;
                                        } else {
                                            clip.toggle_link(&surface)?;
                                        }
                                    }
                                    Ok(())
                                });
                                match result {
                                    Ok(()) => v.clips = clips,
                                    Err(e) => v.message = Some(e),
                                }
                                v.dragging = None;
                                cx.notify();
                            })))
                    })
                    .when(self.tool != Tool::Solid, |bar| {
                        bar.child(button("Texture [T]").on_click(cx.listener(|v, _, _, cx| {
                            v.use_control(Control::Texture);
                            cx.notify();
                        })))
                    })
                    .child(
                        button("Faces")
                            .when(self.tool == Tool::Solid, |b| b.bg(rgb(0x805c38)))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.tool = Tool::Solid;
                                v.dragging = None;
                                cx.notify();
                            })),
                    )
                    .when(self.tool == Tool::Corners, |bar| {
                        bar.child(button("Horizontal vanishing point").on_click(cx.listener(
                            |v, _, _, cx| {
                                v.vanishing = Some(false);
                                cx.notify();
                            },
                        )))
                        .child(button("Vertical vanishing point").on_click(cx.listener(
                            |v, _, _, cx| {
                                v.vanishing = Some(true);
                                cx.notify();
                            },
                        )))
                        .when(self.vanishing.is_some(), |bar| {
                            bar.child("Place the vanishing point")
                        })
                    })
                    .when(self.tool == Tool::Clip, |bar| {
                        let clip = &self.clips[self.layer];
                        bar.when(self.clips.len() > 1, |bar| {
                            bar.child(number(
                                NumberSpec::new("Layer", 1., self.clips.len() as f64, 1., 1.),
                                self.layer as f64 + 1.,
                                &self.numbers,
                                cx,
                            ))
                        })
                        .child(button("Rectangle").on_click(cx.listener(|v, _, _, cx| {
                            let clip = &mut v.clips[v.layer];
                            clip.set_paths(&[if clip.linked {
                                v.source.to_vec()
                            } else {
                                v.target.to_vec()
                            }]);
                            cx.notify();
                        })))
                        .child(
                            button(if clip.linked { "Linked" } else { "Independent" }).on_click(
                                cx.listener(|v, _, _, cx| {
                                    if let Ok(surface) = Surface::new(v.source, v.target, &v.grid) {
                                        v.message = v.clips[v.layer].toggle_link(&surface).err();
                                    }
                                    cx.notify();
                                }),
                            ),
                        )
                        .when(self.solid.is_some() && clip.linked && clip.shape.is_some(), |bar| {
                            bar.child("Unlink to edit points in 3D")
                        })
                        .when(clip.shape.is_some(), |bar| {
                            bar.child(
                                button(if clip.shape.as_ref().is_some_and(|s| s.inverse) {
                                    "iclip"
                                } else {
                                    "clip"
                                })
                                .on_click(cx.listener(
                                    |v, _, _, cx| {
                                        if let Some(s) = &mut v.clips[v.layer].shape {
                                            s.inverse = !s.inverse;
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(button("Remove").on_click(cx.listener(|v, _, _, cx| {
                                v.clips[v.layer].shape = None;
                                cx.notify();
                            })))
                        })
                    })
                    .when(self.tool == Tool::Camera, |bar| {
                        bar.child(
                            button(if self.local { "Local" } else { "Global" }).on_click(
                                cx.listener(|v, _, _, cx| {
                                    v.local = !v.local;
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            button(if self.rotating { "Rotate" } else { "Translate" }).on_click(
                                cx.listener(|v, _, _, cx| {
                                    v.rotating = !v.rotating;
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(number(
                            NumberSpec::new(
                                "Focal length",
                                1.,
                                1e7,
                                1.,
                                self.resolution[0].max(self.resolution[1]),
                            )
                            .logarithmic(),
                            self.pose.as_ref().map_or(1., |p| p.focal),
                            &self.numbers,
                            cx,
                        ))
                    })
                    .when(self.tool == Tool::Mesh, |bar| {
                        bar.child(format!("{} \u{d7} {}", self.grid.cols, self.grid.rows))
                            .child(button("− column").on_click(cx.listener(|v, _, _, cx| {
                                v.grid = v
                                    .grid
                                    .resize(v.grid.rows, v.grid.cols.saturating_sub(1).max(2));
                                cx.notify();
                            })))
                            .child(button("+ column").on_click(cx.listener(|v, _, _, cx| {
                                v.grid = v.grid.resize(v.grid.rows, (v.grid.cols + 1).min(16));
                                cx.notify();
                            })))
                            .child(button("− row").on_click(cx.listener(|v, _, _, cx| {
                                v.grid = v
                                    .grid
                                    .resize(v.grid.rows.saturating_sub(1).max(2), v.grid.cols);
                                cx.notify();
                            })))
                            .child(button("+ row").on_click(cx.listener(|v, _, _, cx| {
                                v.grid = v.grid.resize((v.grid.rows + 1).min(16), v.grid.cols);
                                cx.notify();
                            })))
                    }),
            )
            .when(self.tool == Tool::Solid, |view| {
                view.child(
                    div()
                        .id("surface-inspector")
                        .max_h(gpui::relative(0.44))
                        .overflow_y_scroll()
                        .child(self.solid_panel(cx)),
                )
            })
            .when(self.tool == Tool::Mesh, |view| {
                view.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(button("Arc").on_click(cx.listener(|v, _, _, cx| {
                            v.form(FormKind::Arc);
                            cx.notify();
                        })))
                        .child(button("Cylinder").on_click(cx.listener(|v, _, _, cx| {
                            v.form(FormKind::Cylinder);
                            cx.notify();
                        })))
                        .child(button("Page").on_click(cx.listener(|v, _, _, cx| {
                            v.form(FormKind::Page);
                            cx.notify();
                        })))
                        .child(
                            button(if self.show_tangents {
                                "Hide tangents"
                            } else {
                                "Tangents"
                            })
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.show_tangents = !v.show_tangents;
                                cx.notify();
                            })),
                        )
                        .when_some(self.grid.form, |bar, f| {
                            bar.child(number(
                                NumberSpec::new("Bend angle", -160., 160., 0.1, 45.),
                                f.degrees,
                                &self.numbers,
                                cx,
                            ))
                            .child(
                                button("Remove deformer").on_click(cx.listener(|v, _, _, cx| {
                                    v.grid.form = None;
                                    cx.notify();
                                })),
                            )
                        }),
                )
            })
            .when(self.view_panel, |v| v.child(self.view_tools(cx)))
            .child(
                div()
                    .on_scroll_wheel(cx.listener(|v, e: &gpui::ScrollWheelEvent, _, cx| {
                        let dy = f64::from(f32::from(e.delta.pixel_delta(px(16.)).y));
                        v.zoom_at(e.position, (dy / 110.).clamp(-1., 1.).exp());
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(|v, e: &gpui::MouseDownEvent, _, _| {
                            v.pan_start = Some((e.position, v.navigation.center));
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|v, e: &gpui::MouseDownEvent, _, _| {
                            v.pan_start = Some((e.position, v.navigation.center));
                        }),
                    )
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                            if view.tool == Tool::Corners {
                                if let Some(vertical) = view.vanishing {
                                    let (o, s) =
                                        fit(view.bounds.get(), view.resolution, view.navigation);
                                    let p = [
                                        f64::from(f32::from(event.position.x - o.x)) / s,
                                        f64::from(f32::from(event.position.y - o.y)) / s,
                                    ];
                                    if let Ok(q) =
                                        super::geometry::align_vanishing(view.target, vertical, p)
                                    {
                                        view.target = q;
                                        view.pose = None;
                                        view.vanishing = None;
                                    }
                                    view.dragging = None;
                                    cx.notify();
                                    return;
                                }
                            }
                            let p = view.local_point(event.position);
                            let hit = view.hit(event.position);
                            if view.solid.is_some()
                                && event.modifiers.alt
                                && !(view.tool == Tool::Solid
                                    && matches!(view.control, Control::Mesh | Control::Vertex))
                            {
                                if let Some((layer, glyph)) = view.glyph_at(p) {
                                    view.layer = layer;
                                    view.letter = Some(glyph);
                                    view.whole_sign = false;
                                    view.use_control(Control::Texture);
                                    cx.notify();
                                }
                                return;
                            }
                            view.dragging = hit;
                            view.mesh_drag = None;
                            if view.tool == Tool::Corners {
                                view.begin_corners(p, event.modifiers.shift, hit);
                            }
                            if view.tool == Tool::Mesh {
                                if let Some(index) = hit {
                                    let (origin, scale) =
                                        fit(view.bounds.get(), view.resolution, view.navigation);
                                    view.mesh_drag =
                                        view.handles().get(index).map(|&handle| MeshDrag {
                                            start: event.position,
                                            handle,
                                            origin,
                                            scale,
                                            index,
                                            moved: false,
                                        });
                                }
                                if let Some(i) =
                                    view.dragging.filter(|i| *i < view.grid.offsets.len())
                                {
                                    view.mesh_node = i;
                                    cx.notify();
                                }
                            }
                            if view.tool == Tool::Solid {
                                view.solid_start = view.solid.clone().map(|scene| (p, scene));
                                if view.solid_start.is_some() {
                                    match view.control {
                                        Control::Rotate => view.dragging = Some(view.ring_at(p)),
                                        Control::Scale => view.dragging = Some(0),
                                        Control::Pivot => {
                                            view.dragging = Some(0);
                                            view.solid_drag(0, p, false);
                                            cx.notify();
                                        }
                                        Control::Texture if hit.is_none() => {
                                            if let Some((layer, _)) = view.glyph_at(p) {
                                                if !view.whole_sign && view.layer != layer {
                                                    view.layer = layer;
                                                    view.letter = None;
                                                }
                                            }
                                            view.dragging = Some(1);
                                        }
                                        _ => (),
                                    }
                                }
                            }
                            view.start = if view.tool == Tool::Camera {
                                view.pose.clone().map(|pose| (event.position, pose))
                            } else {
                                None
                            };
                        }),
                    )
                    .on_mouse_move(cx.listener(|view, event: &gpui::MouseMoveEvent, _, cx| {
                        if matches!(
                            event.pressed_button,
                            Some(MouseButton::Middle | MouseButton::Right)
                        ) {
                            if let Some((p, center)) = view.pan_start {
                                let (_, s) =
                                    fit(view.bounds.get(), view.resolution, view.navigation);
                                view.navigation.center = [
                                    center[0] - f64::from(f32::from(event.position.x - p.x)) / s,
                                    center[1] - f64::from(f32::from(event.position.y - p.y)) / s,
                                ];
                                cx.notify();
                            }
                            return;
                        }
                        view.pan_start = None;
                        if !event.dragging() {
                            view.dragging = None;
                            return;
                        }
                        if let Some(i) = view.dragging {
                            let (origin, scale) =
                                fit(view.bounds.get(), view.resolution, view.navigation);
                            if scale <= 0. {
                                return;
                            }
                            let position = [
                                f32::from(event.position.x - origin.x) as f64 / scale,
                                f32::from(event.position.y - origin.y) as f64 / scale,
                            ];
                            if view.tool == Tool::Camera {
                                if let Some((start, mut pose)) = view.start.clone() {
                                    let dx = f32::from(event.position.x - start.x) as f64;
                                    let dy = f32::from(event.position.y - start.y) as f64;
                                    if i == 0 {
                                        if view.rotating {
                                            pose.rotate(1, view.local, dx * 0.01);
                                            pose.rotate(0, view.local, -dy * 0.01);
                                        } else {
                                            pose.translate(0, false, dx / scale);
                                            pose.translate(1, false, dy / scale);
                                        }
                                    } else if let Ok(axis) = pose.handles(view.local, 50. / scale) {
                                        let direction = [
                                            (axis[i][0] - axis[0][0]) * scale / 50.,
                                            (axis[i][1] - axis[0][1]) * scale / 50.,
                                        ];
                                        let d = dx * direction[0] + dy * direction[1];
                                        if view.rotating {
                                            pose.rotate(i - 1, view.local, d * 0.015);
                                        } else {
                                            pose.translate(i - 1, view.local, d / scale);
                                        }
                                    }
                                    view.set_pose(pose);
                                }
                            } else if view.tool == Tool::Solid
                                && matches!(view.control, Control::Rotate | Control::Scale)
                            {
                                view.turn_or_scale(i, position, scale);
                            } else if view.tool == Tool::Solid {
                                let special = view
                                    .solid_start
                                    .as_ref()
                                    .map(|(p, _)| *p)
                                    .is_some_and(|start| {
                                        view.texture_drag(start, position, scale, event.modifiers)
                                    });
                                if !special {
                                    view.solid_drag(i, position, event.modifiers.alt);
                                }
                            } else if view.tool == Tool::Clip {
                                if let Ok(surface) =
                                    Surface::new(view.source, view.target, &view.grid)
                                {
                                    let _ =
                                        view.clips[view.layer].move_point(i, position, &surface);
                                }
                            } else if view.tool == Tool::Mesh {
                                let Some(drag) = view.mesh_drag.as_mut() else {
                                    return;
                                };
                                if drag.index != i || drag.origin != origin || drag.scale != scale {
                                    view.mesh_drag = None;
                                    view.dragging = None;
                                    return;
                                }
                                let dx = f64::from(f32::from(event.position.x - drag.start.x));
                                let dy = f64::from(f32::from(event.position.y - drag.start.y));
                                if !drag.moved && dx.hypot(dy) < 2. {
                                    return;
                                }
                                drag.moved = true;
                                let position =
                                    [drag.handle[0] + dx / scale, drag.handle[1] + dy / scale];
                                if let Ok(uv) = Projection::new(view.target, UNIT)
                                    .and_then(|p| p.point(position))
                                {
                                    if i >= view.grid.offsets.len() {
                                        let node = view.mesh_node.min(view.grid.offsets.len() - 1);
                                        if let Some(&side) =
                                            view.grid.sides(node).get(i - view.grid.offsets.len())
                                        {
                                            view.grid.move_handle(node, side, uv);
                                        }
                                        cx.notify();
                                        return;
                                    }
                                    let base = view.grid.node(i);
                                    let delta = view.grid.form_offset(base);
                                    view.grid.offsets[i] =
                                        [uv[0] - base[0] - delta[0], uv[1] - base[1] - delta[1]];
                                }
                            } else {
                                view.move_corners(i, position);
                            }
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            view.dragging = None;
                            view.solid_start = None;
                            view.corner_start = None;
                            cx.notify();
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            if view.dragging.take().is_some() {
                                view.solid_start = None;
                                view.corner_start = None;
                                cx.notify();
                            }
                        }),
                    )
                    .child(drawing),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .when(self.preview.available(), |bar| {
                        bar.child(button("Outlines").on_click(cx.listener(|v, _, _, cx| {
                            v.preview.mode = Mode::Geometry;
                            cx.notify();
                        })))
                        .child(button("Original").on_click(cx.listener(|v, _, _, cx| {
                            v.preview.mode = Mode::Original;
                            cx.notify();
                        })))
                        .child(button("ASS output").on_click(cx.listener(|v, _, _, cx| {
                            v.preview.mode = Mode::Result;
                            cx.notify();
                        })))
                    })
                    .children(self.preview.error.clone().or_else(|| self.message.clone()))
                    .child(button("Reset").on_click(cx.listener(|v, _, _, cx| {
                        v.target = v.source;
                        v.pose = if v.tool == Tool::Camera {
                            Some(Pose::new(v.source, v.resolution))
                        } else {
                            None
                        };
                        v.grid = Grid::regular(v.grid.rows, v.grid.cols);
                        cx.notify();
                    })))
                    .child(button("View").on_click(cx.listener(|v, _, _, cx| {
                        v.view_panel = !v.view_panel;
                        cx.notify();
                    })))
                    .child(button("Undo").on_click(cx.listener(|v, _, _, cx| {
                        v.history(false);
                        cx.notify();
                    })))
                    .child(button("Redo").on_click(cx.listener(|v, _, _, cx| {
                        v.history(true);
                        cx.notify();
                    })))
                    .child(div().flex_1())
                    .child(button("Cancel").on_click(|_, window, _| window.remove_window()))
                    .child(button("Apply").on_click(cx.listener(|v, _, window, _| {
                        if let Some(s) = &mut v.solid {
                            s.selection = (v.control == Control::Texture).then_some(
                                super::solid::TextureSelection {
                                    layer: v.layer,
                                    whole: v.whole_sign,
                                    glyph: v.letter,
                                },
                            );
                        }
                        *v.result.borrow_mut() = Ok(Some((
                            v.target,
                            v.grid.clone(),
                            v.pose.clone(),
                            v.clips.clone(),
                            v.solid.clone(),
                        )));
                        window.remove_window();
                    }))),
            )
    }
}

fn ink(request: &Request, scene: Option<&Scene>, clips: &[Clip]) -> Result<Vec<Ink>, String> {
    let art = request
        .basis
        .get()
        .unwrap()
        .artwork(request, scene, clips)?;
    let mut output = Vec::new();
    for (i, layer) in art.into_iter().enumerate() {
        for (glyph, (g, contours)) in request.layers[i].glyphs.iter().zip(layer).enumerate() {
            output.push(Ink {
                layer: i,
                glyph,
                color: g.color,
                contours,
            });
        }
    }
    Ok(output)
}
pub fn edit(
    request: Rc<Request>,
    target: Quad,
    grid: Grid,
    clips: Vec<Clip>,
) -> Result<Option<Edit>, String> {
    let frame = request
        .frame
        .as_ref()
        .map(hephaestus_frame::SharedFrame::render_image)
        .transpose()?;
    let result: Outcome = Rc::new(RefCell::new(Ok(None)));
    let output = result.clone();
    let (source, resolution) = (request.source, request.resolution);
    Application::new().run(move |cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(960.), px(650.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        let selection = request
            .solid
            .as_ref()
            .and_then(|s| s.selection)
            .filter(|s| s.layer < request.layers.len());
        let data = View {
            mesh_drag: None,
            clips,
            layer: selection.map_or(0, |s| s.layer),
            source,
            target,
            corner_start: None,
            tool: if request.start_solid || request.solid.is_some() {
                Tool::Solid
            } else if grid.active() {
                Tool::Mesh
            } else if request.pose.is_some() {
                Tool::Camera
            } else {
                Tool::Corners
            },
            pose: request.pose.clone(),
            start: None,
            local: true,
            rotating: false,
            vanishing: None,
            show_tangents: false,
            mesh_node: 0,
            request: request.clone(),
            solid: request.solid.clone(),
            solid_stamp: None,
            axis: 1,
            control: if selection.is_some() {
                Control::Texture
            } else {
                Control::Vertex
            },
            letter: selection.and_then(|s| {
                s.glyph
                    .filter(|&i| !s.whole && i < request.layers[s.layer].glyphs.len())
            }),
            solid_start: None,
            depth_control: false,
            whole_sign: selection.is_some_and(|s| s.whole),
            preview: Preview::new(request),
            grid,
            resolution,
            ink: Arc::default(),
            frame,
            dragging: None,
            bounds: Rc::new(Cell::new(Bounds::default())),
            navigation: Navigation {
                zoom: 1.,
                center: resolution.map(|v| v / 2.),
            },
            pan_start: None,
            view_panel: false,
            advanced: false,
            numbers: NumberState::default(),
            guides: true,
            previous: None,
            undo: Vec::new(),
            redo: Vec::new(),
            focus: cx.focus_handle(),
            message: None,
            reference: None,
            result: output.clone(),
        };
        if let Err(err) = cx.open_window(options, move |window, cx| {
            window.set_window_title("Hephaestus \u{b7} Warp");
            window.focus(&data.focus);
            cx.new(|_| data)
        }) {
            *output.borrow_mut() = Err(err.to_string());
            cx.quit();
        } else {
            hephaestus_frame::activate(cx);
        }
    });
    result.replace(Ok(None))
}
