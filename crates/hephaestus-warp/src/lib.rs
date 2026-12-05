mod camera;
mod clip;
mod controls;
mod fit;
mod geometry;
mod mesh;
mod path;
mod preview;
mod shaping;
mod solid;
mod stage;
mod tags;
mod texture;
mod viewport;

use geometry::{Point, Projection, Quad};
use serde::Deserialize;
use serde_json::json;
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    path::Path,
};

#[derive(Deserialize)]
struct Glyph {
    quad: Quad,
    width: f64,
    height: f64,
    color: u32,
    #[serde(default)]
    paint: String,
    #[serde(default)]
    text: String,
    run: Option<shaping::Run>,
    #[serde(default)]
    run_text: String,
    shape: path::Shape,
    #[serde(skip)]
    surface_contours: Option<Vec<Vec<Point>>>,
}

impl Glyph {
    fn contours(&self) -> Result<Vec<Vec<Point>>, String> {
        if let Some(paths) = &self.surface_contours {
            return Ok(paths.clone());
        }
        let (w, h) = (self.width, self.height);
        let projection = Projection::new([[0., 0.], [w, 0.], [w, h], [0., h]], self.quad)?;
        self.shape
            .contours()?
            .into_iter()
            .map(|contour| contour.into_iter().map(|p| projection.point(p)).collect())
            .collect()
    }
}

#[derive(Deserialize)]
struct Layer {
    anchor: Option<Point>,
    quad: Quad,
    width: f64,
    height: f64,
    align: u8,
    clip: Option<path::Shape>,
    #[serde(default)]
    outline_only: bool,
    #[serde(default)]
    slot: usize,
    #[serde(default)]
    drawing: bool,
    event: Option<preview::Event>,
    #[serde(default)]
    glyphs: Vec<Glyph>,
}

#[derive(Deserialize)]
struct Samples {
    reference: Quad,
    quads: Vec<Quad>,
}

#[derive(Deserialize)]
struct Request {
    resolution: Point,
    scale: f64,
    source: Quad,
    target: Option<Quad>,
    layers: Vec<Layer>,
    frame: Option<hephaestus_frame::SharedFrame>,
    interactive: Option<bool>,
    samples: Option<Samples>,
    #[serde(default)]
    start_solid: bool,
    mesh: Option<mesh::Grid>,
    pose: Option<camera::Pose>,
    clips: Option<Vec<clip::Clip>>,
    solid: Option<solid::Scene>,
    #[serde(skip)]
    basis: std::cell::OnceCell<stage::Basis>,
    preview: Option<preview::Source>,
}

fn response(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut request: Request = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if !request
        .resolution
        .iter()
        .all(|v| v.is_finite() && *v > 0.0 && *v <= 131072.0)
        || request.layers.is_empty()
    {
        return Err("A script resolution and at least one subtitle layer are required.".into());
    }
    let mut font_renderer = None;
    for layer in &mut request.layers {
        for glyph in &mut layer.glyphs {
            if let Some(run) = &glyph.run {
                glyph.shape = run.shape(
                    if glyph.run_text.is_empty() {
                        &glyph.text
                    } else {
                        &glyph.run_text
                    },
                    [glyph.width, glyph.height],
                    &mut font_renderer,
                )?;
            }
            glyph.surface_contours = Some(glyph.contours()?);
        }
    }
    request
        .basis
        .set(stage::Basis::new(&request)?)
        .map_err(|_| "The scene is already initialized.")?;
    if request.start_solid && request.solid.is_none() {
        let basis = request.basis.get().unwrap();
        let mut scene = basis.scene();
        scene.output = "tags".into();
        basis.set_pivot(&mut scene, request.layers[0].slot, false)?;
        request.solid = Some(scene);
    }
    let source = request.source;
    let target = match &request.pose {
        Some(pose) => pose.quad()?,
        None => request.target.unwrap_or(source),
    };
    Projection::new(source, target)?;
    let grid = request
        .mesh
        .clone()
        .unwrap_or_else(|| mesh::Grid::regular(3, 3));
    if !grid.valid() {
        return Err("Invalid Warp mesh.".into());
    }
    let original: Vec<_> = request
        .layers
        .iter()
        .map(|l| clip::Clip::initial(l.clip.clone()))
        .collect();
    let clips = request.clips.clone().unwrap_or_else(|| original.clone());
    if clips.len() != request.layers.len() {
        return Err("Missing layer clip.".into());
    }
    let request = std::rc::Rc::new(request);
    let (target, grid, pose, clips, solid) = if request.interactive.unwrap_or(true) {
        let Some(result) = viewport::edit(request.clone(), target, grid, clips)? else {
            return Ok(b"null".to_vec());
        };
        result
    } else {
        (
            target,
            grid,
            request.pose.clone(),
            clips,
            request.solid.clone(),
        )
    };
    if let Some(samples) = &request.samples {
        if samples.quads.is_empty() || samples.quads.len() > 5000 {
            return Err("Invalid Motion frame count.".into());
        }
        let mut reply = br#"{"frames":["#.to_vec();
        let header = reply.len();
        for &q in &samples.quads {
            let track = Projection::new(samples.reference, q)?;
            let frame = pieces(&request, track.quad(target)?, &grid, &clips, solid.as_ref())?;
            let bytes = serde_json::to_vec(&frame).map_err(|e| e.to_string())?;
            if reply.len() + bytes.len() > 48 * 1024 * 1024 {
                if reply.len() == header {
                    return Err("A Warp frame exceeds 48 MiB.".into());
                }
                break;
            }
            if reply.len() > header {
                reply.push(b',');
            }
            reply.extend_from_slice(&bytes);
        }
        reply.extend_from_slice(b"]}");
        return Ok(reply);
    }
    let output = pieces(&request, target, &grid, &clips, solid.as_ref())?;
    let mut pin = json!({"source":source,"target":target});
    if let Some(solid) = solid {
        pin["solid"] = serde_json::to_value(solid).map_err(|e| e.to_string())?;
    }
    if clips != original || clips.iter().any(|c| c.shape.is_some()) {
        pin["clips"] = serde_json::to_value(clips).map_err(|e| e.to_string())?;
    }
    if let Some(pose) = pose {
        pin["pose"] = serde_json::to_value(pose).map_err(|e| e.to_string())?;
    }
    if grid.active() {
        pin["mesh"] = serde_json::to_value(grid).map_err(|e| e.to_string())?;
    }
    serde_json::to_vec(&json!({"state":{"corner_pin":pin},"lines":output}))
        .map_err(|e| e.to_string())
}

fn pieces(
    request: &Request,
    target: Quad,
    grid: &mesh::Grid,
    clips: &[clip::Clip],
    solid: Option<&solid::Scene>,
) -> Result<Vec<Vec<serde_json::Value>>, String> {
    let source = request.source;
    let scale = request.scale;
    let mapping = Projection::new(source, target)?;
    let surface = mesh::Surface::new(source, target, grid)?;
    let origin = [
        target.iter().map(|p| p[0]).sum::<f64>() / 4.,
        target.iter().map(|p| p[1]).sum::<f64>() / 4.,
    ];
    let mut output = Vec::with_capacity(request.layers.len());
    let art = request
        .basis
        .get()
        .unwrap()
        .artwork(request, solid, clips)?;
    let tag_surface = solid
        .filter(|s| s.output == "tags" && !grid.active())
        .map(|s| solid::Surface::new(request.basis.get().unwrap().bounds, s))
        .transpose()?;
    for (k, (layer, clip)) in request.layers.iter().zip(clips).enumerate() {
        if let Some(s) = tag_surface
            .as_ref()
            .filter(|_| !layer.drawing)
        {
            output.push(request.basis.get().unwrap().tags(
                request,
                k,
                s,
                clip,
                &surface,
                surface.point(s.camera(s.state.pivot)?)?,
                &art[k],
            )?);
            continue;
        }
        let mut pieces =
            if solid.is_some() || grid.active() || layer.outline_only {
                if layer.glyphs.is_empty() {
                    return Err("A deformed text layer requires glyph contours.".into());
                }
                let mut result = Vec::new();
                let mut index = 0;
                for run in layer
                    .glyphs
                    .chunk_by(|a, b| a.paint == b.paint && a.color == b.color)
                {
                    let first = index + 1;
                    let mut paths = Vec::new();
                    for _ in run {
                        paths.extend_from_slice(&art[k][index]);
                        index += 1;
                    }
                    let path = path::packed(&paths, &surface)?;
                    result.push(json!({"glyph":first,"last_glyph":index,"path":path}));
                }
                result
            } else {
                let quad = mapping.quad(layer.quad)?;
                let tags =
                    tags::encode(quad, layer.width, layer.height, layer.align, scale, origin)?;
                vec![json!({"quad":quad,"org":origin,"whole":true,"tags":tags})]
            };
        if let Some(shape) = clip
            .shape
            .as_ref()
            .filter(|_| solid.is_none() || !clip.linked)
        {
            let path = path::encode(&clip.visible(&surface)?, 8.);
            if !path.is_empty() || !shape.inverse {
                for piece in &mut pieces {
                    if !clip.linked && clip.shape == layer.clip {
                        piece["original_clip"] = true.into();
                    }
                    piece["clip"] = path.clone().into();
                    piece["inverse"] = shape.inverse.into();
                }
            }
        }
        output.push(pieces);
    }
    Ok(output)
}

fn query(input: impl Read, session: bool) -> Result<Vec<u8>, String> {
    let mut stream = BufReader::new(input.take(32 * 1024 * 1024 + 1));
    let mut bytes = Vec::new();
    if session {
        stream.read_until(b'\n', &mut bytes)
    } else {
        stream.read_to_end(&mut bytes)
    }
    .map_err(|e| e.to_string())?;
    if bytes.len() > 32 * 1024 * 1024 {
        return Err("Warp request exceeds 32 MiB.".into());
    }
    response(&bytes)
}

pub fn run(args: &[OsString]) -> Result<(), String> {
    match args {
        [flag, pipe] if flag == "--session" => {
            let token = pipe
                .to_str()
                .and_then(|s| s.strip_prefix(r"\\.\pipe\hephaestus-"))
                .unwrap_or("");
            if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("Invalid Warp session.".into());
            }
            let mut stream = OpenOptions::new()
                .read(true)
                .write(true)
                .open(pipe)
                .map_err(|e| e.to_string())?;
            match query(&stream, true) {
                Ok(bytes) => stream.write_all(&bytes).map_err(|e| e.to_string()),
                Err(error) => {
                    let _ = stream.write_all(error.as_bytes());
                    Err(error)
                }
            }
        }
        [flag, input, out, output] if flag == "--request" && out == "--output" => {
            let input = Path::new(input);
            let output = Path::new(output);
            if output.exists() && fs::canonicalize(input).ok() == fs::canonicalize(output).ok() {
                return Err("Choose separate input and output files.".into());
            }
            let bytes = query(File::open(input).map_err(|e| e.to_string())?, false)?;
            fs::write(output, bytes).map_err(|e| e.to_string())
        }
        _ => Err("Usage: hephaestus warp --request INPUT --output OUTPUT".into()),
    }
}
