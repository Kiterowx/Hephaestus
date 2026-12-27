use image::{GrayImage, Luma, RgbImage};
use ort::{
    ep::{self, ExecutionProvider},
    session::Session,
    value::Tensor,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf};

#[derive(Clone, Deserialize)]
pub struct Settings {
    pub home: PathBuf,
    #[serde(default = "auto")]
    pub device: String,
}

fn auto() -> String {
    "auto".into()
}

struct LoadedModel {
    session: Session,
    provider: &'static str,
}

pub struct Models {
    settings: Settings,
    sam: Option<LoadedModel>,
    lama: Option<LoadedModel>,
    runtime: Option<hephaestus_ort::Runtime>,
}

impl Models {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            sam: None,
            lama: None,
            runtime: None,
        }
    }

    fn runtime(&mut self) -> Result<&hephaestus_ort::Runtime, String> {
        if self.runtime.is_none() {
            self.runtime = Some(hephaestus_ort::Runtime::load(
                &self.settings.home,
                &self.settings.device,
            )?);
        }
        Ok(self.runtime.as_ref().unwrap())
    }

    pub fn providers(&mut self) -> Result<Vec<String>, String> {
        let mut names = vec!["CPU".to_owned()];
        if self.runtime()?.has_cuda_provider
            && ep::CUDA::default()
                .is_available()
                .map_err(|e| e.to_string())?
        {
            names.push("CUDA".into());
        }
        Ok(names)
    }

    pub fn check(&mut self, segment: bool) -> Result<(), String> {
        self.load(segment, false).map(|_| ())
    }

    pub fn check_provider(&mut self, segment: bool) -> Result<&'static str, String> {
        self.load(segment, false).map(|model| model.provider)
    }

    fn load(&mut self, sam: bool, cpu: bool) -> Result<&mut LoadedModel, String> {
        let cuda = self.runtime()?.has_cuda_provider;
        if sam {
            self.lama.take();
        } else {
            self.sam.take();
        }
        let target = if sam { &mut self.sam } else { &mut self.lama };
        if target.is_none() {
            let (filename, hash) = if sam {
                (
                    "image_segmentation_efficientsam_ti_2025april_int8.onnx",
                    "5ecc8d59a2802c32246e68553e1cf8ce74cf74ba707b84f206eb9181ff774b4e",
                )
            } else {
                (
                    "inpainting_lama_2025jan.onnx",
                    "7df918ac3921d3daf0aae1d219776cf0dc4e4935f035af81841b40adcf74fdf2",
                )
            };
            let dir = std::env::var_os("KITE_AUTOMASK_MODEL_DIR")
                .map(PathBuf::from)
                .or_else(|| {
                    hephaestus_ort::resource("models").filter(|p| p.join(filename).is_file())
                })
                .unwrap_or_else(|| self.settings.home.join("models"));
            let path = dir.join(filename);
            let mut data = fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let mut digest = Sha256::new();
            std::io::copy(&mut data, &mut digest).map_err(|e| e.to_string())?;
            if format!("{:x}", digest.finalize()) != hash {
                return Err(format!("Invalid model checksum: {filename}"));
            }
            let requested = if cpu {
                "cpu"
            } else {
                self.settings.device.as_str()
            };
            let devices: &[&str] = match requested {
                "auto" if cuda => &["cuda", "cpu"],
                "auto" | "cpu" => &["cpu"],
                "cuda" if cuda => &["cuda"],
                "cuda" => return Err("Import the CUDA provider for Mask or select Auto.".into()),
                _ => return Err(format!("Unknown compute device: {requested}")),
            };
            let mut errors = Vec::new();
            for &name in devices {
                let result = (|| -> Result<Session, String> {
                    let builder = Session::builder()
                        .map_err(|e| e.to_string())?
                        .with_intra_threads(hephaestus_ort::inference_threads())
                        .map_err(|e| e.to_string())?
                        .with_intra_op_spinning(false)
                        .map_err(|e| e.to_string())?;
                    let builder = if name == "cuda" && !sam {
                        builder.with_quant_qdq(false).map_err(|e| e.to_string())?
                    } else {
                        builder
                    };
                    let mut builder = match name {
                        "cuda" => {
                            let ep = ep::CUDA::default().with_arena_extend_strategy(
                                ep::ArenaExtendStrategy::SameAsRequested,
                            );
                            let ep = if sam {
                                ep
                            } else {
                                ep.with_conv_algorithm_search(
                                    ep::cuda::ConvAlgorithmSearch::Heuristic,
                                )
                                .with_conv_max_workspace(false)
                            };
                            if !ep.is_available().map_err(|e| e.to_string())? {
                                return Err("CUDA is unavailable".into());
                            }
                            builder
                                .with_execution_providers([ep.build().error_on_failure()])
                                .map_err(|e| e.to_string())?
                        }
                        _ => builder,
                    };
                    builder.commit_from_file(&path).map_err(|e| e.to_string())
                })();
                match result {
                    Ok(s) => {
                        *target = Some(LoadedModel {
                            session: s,
                            provider: if name == "cuda" { "CUDA" } else { "CPU" },
                        });
                        break;
                    }
                    Err(e) => errors.push(format!("{name}: {e}")),
                }
            }
            if target.is_none() {
                return Err(errors.join("\n"));
            }
        }
        Ok(target.as_mut().unwrap())
    }

    fn infer(
        &mut self,
        sam: bool,
        inputs: &[(&str, Tensor<f32>)],
    ) -> Result<Vec<ort::value::DynValue>, String> {
        let run = |s: &mut Session| {
            let args = inputs
                .iter()
                .map(|(name, tensor)| (*name, tensor))
                .collect::<Vec<_>>();
            s.run(args)
                .map(|outputs| outputs.into_iter().map(|(_, v)| v).collect())
                .map_err(|e| e.to_string())
        };
        match run(&mut self.load(sam, false)?.session) {
            Err(e) if self.settings.device == "auto" => {
                if sam {
                    self.sam.take();
                } else {
                    self.lama.take();
                }
                run(&mut self.load(sam, true)?.session).map_err(|cpu| format!("{e}\nCPU: {cpu}"))
            }
            result => result,
        }
    }

    pub fn check_points(count: usize, boxed: bool) -> Result<(), String> {
        match (count, boxed) {
            (5.., true) => Err("Use up to four points with a box.".into()),
            (7.., false) => Err("Use up to six points without a box.".into()),
            _ => Ok(()),
        }
    }

    pub fn segment(
        &mut self,
        image: &RgbImage,
        prompts: &[[i32; 3]],
        box_: Option<[i32; 4]>,
        guide: Option<&GrayImage>,
    ) -> Result<GrayImage, String> {
        let (w, h) = image.dimensions();
        Self::check_points(prompts.len(), box_.is_some())?;
        let mut points = prompts.to_vec();
        if points.is_empty() && box_.is_none() {
            return Err("Add a point or a box.".into());
        }
        if points.iter().any(|[x, y, c]| {
            *x < 0 || *y < 0 || *x >= w as i32 || *y >= h as i32 || !matches!(c, 0 | 1)
        }) {
            return Err("Invalid mask point.".into());
        }
        if let Some(g) = guide
            && prompts
                .iter()
                .any(|&[x, y, c]| c == 1 && g[(x as u32, y as u32)][0] == 0)
        {
            return Err("Place positive points inside the clip.".into());
        }
        let mut bounds: Vec<_> = points.iter().map(|p| (p[0], p[1])).collect();
        if let Some(g) = guide {
            let mut bbox = [w, h, 0, 0];
            for (x, y, _) in g.enumerate_pixels().filter(|(_, _, p)| p[0] != 0) {
                bbox = [
                    bbox[0].min(x),
                    bbox[1].min(y),
                    bbox[2].max(x),
                    bbox[3].max(y),
                ];
            }
            if bbox[0] <= bbox[2] {
                bounds.extend([
                    (bbox[0] as i32, bbox[1] as i32),
                    (bbox[2] as i32, bbox[3] as i32),
                ]);
            }
        }
        if let Some([x0, y0, x1, y1]) = box_ {
            if x0 < 0 || y0 < 0 || x1 < x0 || y1 < y0 || x1 >= w as i32 || y1 >= h as i32 {
                return Err("Invalid mask box.".into());
            }
            bounds.extend([(x0, y0), (x1, y1)]);
        }
        let (x0, y0, x1, y1) = bounds
            .iter()
            .fold((i32::MAX, i32::MAX, 0, 0), |(a, b, c, d), &(x, y)| {
                (a.min(x), b.min(y), c.max(x), d.max(y))
            });
        let span = 384.max((((x1 - x0).max(y1 - y0) as f64) * 1.8).round_ties_even() as i32);
        let left = ((x0 + x1) / 2 - span / 2).clamp(0, w as i32 - span.min(w as i32)) as u32;
        let top = ((y0 + y1) / 2 - span / 2).clamp(0, h as i32 - span.min(h as i32)) as u32;
        let rw = (w - left).min(span as u32);
        let rh = (h - top).min(span as u32);
        let scale = 1024.0 / rw.max(rh) as f64;
        let sw = ((rw as f64 * scale).round_ties_even() as u32).clamp(1, 1024);
        let sh = ((rh as f64 * scale).round_ties_even() as u32).clamp(1, 1024);
        let crop = image::imageops::crop_imm(image, left, top, rw, rh).to_image();
        let scaled = super::resize(&crop, sw, sh);
        let mut canvas = vec![0f32; 3 * 1024 * 1024];
        for (x, y, p) in scaled.enumerate_pixels() {
            for c in 0..3 {
                canvas[c * 1024 * 1024 + y as usize * 1024 + x as usize] = f32::from(p[c]) / 255.;
            }
        }
        let mut coords = vec![0f32; 12];
        let mut labels = vec![-1f32; 6];
        if let Some([a, b, c, d]) = box_ {
            points.splice(..0, [[a, b, 2], [c, d, 3]]);
        }
        for (i, [x, y, l]) in points.iter().copied().enumerate() {
            coords[i * 2] = ((x - left as i32) as f64 * scale) as f32;
            coords[i * 2 + 1] = ((y - top as i32) as f64 * scale) as f32;
            labels[i] = l as f32;
        }
        self.check(true)?;
        let result = self.infer(
            true,
            &[
                (
                    "batched_images",
                    Tensor::from_array(([1, 3, 1024, 1024], canvas)).map_err(|e| e.to_string())?,
                ),
                (
                    "batched_point_coords",
                    Tensor::from_array(([1, 1, 6, 2], coords)).map_err(|e| e.to_string())?,
                ),
                (
                    "batched_point_labels",
                    Tensor::from_array(([1, 1, 6], labels)).map_err(|e| e.to_string())?,
                ),
            ],
        )?;
        let (shape, masks) = result[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| e.to_string())?;
        let (_, scores) = result[1]
            .try_extract_tensor::<f32>()
            .map_err(|e| e.to_string())?;
        if shape.len() != 5 || scores.is_empty() {
            return Err("Unexpected segmentation tensor.".into());
        }
        let mh = shape[3] as usize;
        let mw = shape[4] as usize;
        let valid_h = ((mh as f64 * sh as f64 / 1024.).round_ties_even() as usize).max(1);
        let valid_w = ((mw as f64 * sw as f64 / 1024.).round_ties_even() as usize).max(1);
        let mut candidates: Vec<_> = (0..scores.len()).collect();
        candidates.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]).then(b.cmp(&a)));
        for idx in candidates {
            let m = &masks[idx * mw * mh..(idx + 1) * mw * mh];
            let mut full = GrayImage::new(w, h);
            for y in 0..rh {
                let (uy, vy, fy) = super::coord(y, rh, valid_h as u32);
                for x in 0..rw {
                    let (ux, vx, fx) = super::coord(x, rw, valid_w as u32);
                    let topv = m[uy * mw + ux] * (1. - fx) + m[uy * mw + vx] * fx;
                    let bot = m[vy * mw + ux] * (1. - fx) + m[vy * mw + vx] * fx;
                    if topv * (1. - fy) + bot * fy >= 0. {
                        full.put_pixel(left + x, top + y, Luma([255]));
                    }
                }
            }
            if prompts.iter().all(|&[x, y, label]| {
                let p = (x as u32, y as u32);
                let selected = full[p][0] > 0 && guide.is_none_or(|g| g[p][0] > 0);
                selected == (label == 1)
            }) {
                return Ok(full);
            }
        }
        Err("No mask matches all points. Adjust the points or box.".into())
    }

    pub(super) fn lama_tile(&mut self, bgr: Vec<f32>, mask: Vec<f32>) -> Result<Vec<u8>, String> {
        self.check(false)?;
        let outputs = self.infer(
            false,
            &[
                (
                    "image",
                    Tensor::from_array(([1, 3, 512, 512], bgr)).map_err(|e| e.to_string())?,
                ),
                (
                    "mask",
                    Tensor::from_array(([1, 1, 512, 512], mask)).map_err(|e| e.to_string())?,
                ),
            ],
        )?;
        let (_, values) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| e.to_string())?;
        if values.len() != 3 * 512 * 512 {
            return Err("Unexpected inpainting tensor.".into());
        }
        Ok(values.iter().map(|v| v.clamp(0., 255.) as u8).collect())
    }
}
