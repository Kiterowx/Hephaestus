use super::*;
use ort::{ep, session::Session, value::TensorRef};
use sha2::{Digest, Sha256};
use std::io::{Seek, SeekFrom};
use std::time::Instant;
pub(super) const SIZE: u64 = 59_074_342;
pub(super) const CHECKSUM: &str =
    "811cb24095d865763752310848b7ec86aeede0626cb05749ab35350e46897000";
pub(super) const NAMES: [&str; 2] = ["mdx-net.onnx", "UVR-MDX-NET-Inst_HQ_5.onnx"];
const RATE: usize = 44100;
const OVERLAP: usize = 4 * RATE;

fn session(path: &Path, cuda: bool) -> ort::Result<Session> {
    let mut b = Session::builder()?
        .with_intra_threads(super::inference_threads())?
        .with_intra_op_spinning(false)?;
    if !cuda {
        b = b.with_memory_pattern(false)?;
    }
    if cuda {
        let provider = ep::CUDA::default()
            .with_conv_algorithm_search(ep::cuda::ConvAlgorithmSearch::Heuristic)
            .with_arena_extend_strategy(ep::ArenaExtendStrategy::SameAsRequested);
        b = b.with_execution_providers([provider.build().error_on_failure()])?;
    }
    b.commit_from_file(path)
}

fn audio_offset(file: &mut File) -> std::io::Result<u64> {
    let mut header = [0; 12];
    file.read_exact(&mut header)?;
    if !matches!(&header[..4], b"RIFF" | b"RF64") || &header[8..] != b"WAVE" {
        return Err(std::io::Error::other("Expected a WAV or RF64 stream."));
    }
    let mut format_ok = false;
    loop {
        let mut header = [0u8; 8];
        file.read_exact(&mut header)?;
        let n = u32::from_le_bytes(header[4..].try_into().unwrap()) as i64;
        if &header[..4] == b"data" {
            if !format_ok {
                return Err(std::io::Error::other("Expected stereo 44100 Hz float PCM."));
            }
            return file.stream_position();
        }
        let next = file.stream_position()? + (n + (n & 1)) as u64;
        if &header[..4] == b"fmt " && n >= 16 {
            let mut fmt = [0; 40];
            file.read_exact(&mut fmt[..n.min(40) as usize])?;
            let kind = u16::from_le_bytes([fmt[0], fmt[1]]);
            format_ok = (kind == 3
                || (kind == 0xfffe && n >= 40 && fmt[24..28] == 3u32.to_le_bytes()))
                && fmt[2..4] == 2u16.to_le_bytes()
                && fmt[4..8] == (RATE as u32).to_le_bytes()
                && fmt[12..14] == 8u16.to_le_bytes()
                && fmt[14..16] == 32u16.to_le_bytes();
        }
        file.seek(SeekFrom::Start(next))?;
    }
}

fn read_block(file: &mut File, offset: u64, mix: &mut [[f32; 2]]) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(bytemuck::cast_slice_mut(mix))?;
    #[cfg(target_endian = "big")]
    for v in mix.iter_mut().flatten() {
        *v = f32::from_bits(v.to_bits().swap_bytes());
    }
    Ok(())
}

fn write_block(file: &mut File, offset: u64, mix: &mut [[f32; 2]]) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    #[cfg(target_endian = "big")]
    for v in mix.iter_mut().flatten() {
        *v = f32::from_bits(v.to_bits().swap_bytes());
    }
    file.write_all(bytemuck::cast_slice(mix))
}

pub(super) fn verified_model(model: &Path) -> Result<PathBuf, String> {
    let model = NAMES
        .iter()
        .map(|s| model.join(s))
        .find(|s| s.is_file())
        .ok_or("Missing MDX-Net model.")?;
    let mut hash = Sha256::new();
    std::io::copy(
        &mut File::open(&model).map_err(|e| e.to_string())?,
        &mut hash,
    )
    .map_err(|e| e.to_string())?;
    if format!("{:x}", hash.finalize()) != CHECKSUM {
        return Err("Invalid MDX-Net model checksum.".into());
    }
    Ok(model)
}

pub(super) fn load_runtime(
    home: &Path,
    device: &str,
) -> Result<(hephaestus_ort::Runtime, bool), String> {
    let runtime = hephaestus_ort::Runtime::load(home, device)?;
    let gpu = device != "cpu" && runtime.has_cuda_provider;
    if device == "cuda" && !gpu {
        return Err("Install the CUDA provider for Timing.".into());
    }
    Ok((runtime, gpu))
}

pub(super) fn open_model(
    model: &Path,
    mut gpu: bool,
    device: &str,
) -> Result<(VocalSession, bool), String> {
    let session = match session(model, gpu) {
        Err(_) if gpu && device == "auto" => {
            gpu = false;
            session(model, false)
        }
        v => v,
    }
    .map_err(|e| e.to_string())?;
    Ok((
        VocalSession {
            session,
            _model_dir: None,
        },
        gpu,
    ))
}

pub(super) fn separate(
    r: &Export,
    model: &Path,
    device: &str,
    temp: &Path,
    ffmpeg: &Path,
    p: &mut Progress,
) -> Result<PathBuf, String> {
    let quality = r.profile.as_deref().unwrap_or("quality") == "quality";
    let name = if quality { "BS-RoFormer" } else { "MDX-Net" };
    let (start, end) = p.window();
    let split = start + (end - start) / 10;
    let path = temp.join("vocals-pcm.wav");
    let duration = media_duration_us(ffmpeg, &r.source, &format!("a:{}", r.stream));
    p.stage(start, split, "Decoding audio")?;
    convert(
        ffmpeg,
        &r.source,
        r.stream,
        &path,
        &[
            "-map_metadata",
            "-1",
            "-ac",
            "2",
            "-af",
            "aresample=first_pts=0",
            "-ar",
            "44100",
            "-c:a",
            "pcm_f32le",
            "-rf64",
            "auto",
        ],
        |us| p.media("Decoding audio", us, duration),
    )?;
    let started = Instant::now();
    p.stage(split, end, &format!("Verifying {name}"))?;
    let model = if quality {
        quality::verified_model(model)?
    } else {
        verified_model(model)?
    };
    p.stage(split, end, "Starting ONNX Runtime")?;
    let (_runtime, gpu) = load_runtime(r.home.as_deref().unwrap_or(Path::new(".")), device)?;
    let init = Instant::now();
    p.stage(split, end, &format!("Opening {name}"))?;
    let (mut loaded_model, gpu) = if quality {
        quality::open_model(&model, gpu, device)?
    } else {
        open_model(&model, gpu, device)?
    };
    let loaded = Instant::now();
    let mut file = File::options()
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    let offset = audio_offset(&mut file).map_err(|e| e.to_string())?;
    let bytes = file
        .metadata()
        .map_err(|e| e.to_string())?
        .len()
        .saturating_sub(offset);
    if bytes == 0 || bytes % 8 != 0 {
        return Err("Invalid decoded stereo samples.".into());
    }
    let frames = usize::try_from(bytes / 8).map_err(|_| "Audio too long.")?;
    let mut mix = Vec::new();
    let mut active = if gpu { "cuda" } else { "cpu" };
    let mut base = 0;
    let mut tail = Vec::<[f32; 2]>::new();
    let mut first = None;
    while base < frames {
        let remaining = frames - base;
        let n = if remaining < 605 * RATE {
            remaining
        } else {
            600 * RATE
        };
        let block = offset + 8 * base as u64;
        mix.resize(n, [0f32; 2]);
        read_block(&mut file, block, &mut mix).map_err(|e| e.to_string())?;
        let mut infer = |tensor: &mut [f32], i: usize, total: usize| {
            if crate::monitor::cancelled() {
                return Err("Cancelled.".into());
            }
            let label = if first.is_none() {
                format!("First {name} window on {active}")
            } else {
                format!("Separating vocals on {active} · {}/{}", i + 1, total)
            };
            p.fraction((base + n * i / total) as f64 / frames as f64, &label);
            let before = Instant::now();
            let mut run = |session: &mut Session| -> Result<(), String> {
                let input = if quality {
                    TensorRef::from_array_view((
                        [
                            tensor.len() / crate::roformer::WIDTH,
                            crate::roformer::WIDTH,
                        ],
                        &*tensor,
                    ))
                } else {
                    TensorRef::from_array_view(([1usize, 4, 2560, 256], &*tensor))
                }
                .map_err(|e| e.to_string())?;
                let out = session
                    .run(ort::inputs![input])
                    .map_err(|e| e.to_string())?;
                let output = out[0]
                    .try_extract_tensor::<f32>()
                    .map_err(|e| e.to_string())?
                    .1;
                if quality {
                    crate::roformer::apply_mask(tensor, output)?;
                } else {
                    if output.len() != tensor.len() || output.iter().any(|x| !x.is_finite()) {
                        return Err("Invalid MDX-Net output.".into());
                    }
                    tensor.copy_from_slice(output);
                }
                Ok(())
            };
            if let Err(err) = run(&mut loaded_model.session) {
                if active != "cuda" || device != "auto" {
                    return Err(err);
                }
                p.fraction(
                    (base + n * i / total) as f64 / frames as f64,
                    "Retrying the window on CPU",
                );
                loaded_model = if quality {
                    quality::open_model(&model, false, "cpu")?.0
                } else {
                    open_model(&model, false, "cpu")?.0
                };
                active = "cpu";
                run(&mut loaded_model.session)?;
            }
            if first.is_none() {
                first = Some(before.elapsed().as_secs_f64());
            }
            Ok(())
        };
        if quality {
            crate::roformer::vocals(&mut mix, &mut infer)?;
        } else {
            crate::mdx::vocals(&mut mix, &mut infer)?;
        }
        if !tail.is_empty() {
            mix[..RATE].copy_from_slice(&tail[..RATE]);
            for i in RATE..3 * RATE {
                let a = (0.5
                    - 0.5
                        * (std::f64::consts::PI * (i - RATE) as f64 / (2 * RATE - 1) as f64).cos())
                    as f32;
                for c in 0..2 {
                    mix[i][c] = tail[i][c] * (1. - a) + mix[i][c] * a;
                }
            }
        }
        let count = if n == remaining { n } else { n - OVERLAP };
        tail.clear();
        tail.extend_from_slice(&mix[count..]);
        write_block(&mut file, block, &mut mix[..count]).map_err(|e| e.to_string())?;
        base += count;
    }
    file.flush().map_err(|e| e.to_string())?;
    drop(file);
    let report = json!({"profile": if quality { "quality" } else { "fast" },
        "engine":"native","model":model.file_name().and_then(|s| s.to_str()),"device":active,
        "audio_seconds":frames as f64/RATE as f64,"startup_seconds":(init-started).as_secs_f64(),
        "load_seconds":(loaded-init).as_secs_f64(),"first_window_seconds":first,"inference_seconds":loaded.elapsed().as_secs_f64()});
    fs::write(temp.join("separation.json"), report.to_string()).map_err(|e| e.to_string())?;
    Ok(path)
}
