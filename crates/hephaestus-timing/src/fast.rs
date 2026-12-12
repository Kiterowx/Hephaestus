use super::*;
use ort::{ep, session::Session, value::TensorRef};
use sha2::{Digest, Sha256};
use std::io::Seek;
use std::time::Instant;
const RATE: usize = 44100;
const OVERLAP: usize = 4 * RATE;

fn session(path: &Path, cuda: bool) -> ort::Result<Session> {
    let mut b = Session::builder()?;
    if cuda {
        let provider = ep::CUDA::default()
            .with_conv_algorithm_search(ep::cuda::ConvAlgorithmSearch::Heuristic)
            .with_arena_extend_strategy(ep::ArenaExtendStrategy::SameAsRequested);
        b = b.with_execution_providers([provider.build().error_on_failure()])?;
    }
    b.commit_from_file(path)
}

fn audio_offset(file: &mut File) -> std::io::Result<u64> {
    file.seek_relative(12)?;
    loop {
        let mut header = [0u8; 8];
        file.read_exact(&mut header)?;
        if &header[..4] == b"data" {
            return file.stream_position();
        }
        let n = u32::from_le_bytes(header[4..].try_into().unwrap()) as i64;
        file.seek_relative(n + (n & 1))?;
    }
}

pub(super) fn verified_model(model: &Path) -> Result<PathBuf, String> {
    let model = ["mdx-net.onnx", "UVR-MDX-NET-Inst_HQ_5.onnx"]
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
    if format!("{:x}", hash.finalize())
        != "811cb24095d865763752310848b7ec86aeede0626cb05749ab35350e46897000"
    {
        return Err("Invalid MDX-Net model checksum.".into());
    }
    Ok(model)
}

pub(super) fn use_cuda(home: &Path, device: &str) -> Result<bool, String> {
    let runtime = hephaestus_ort::Runtime::load(home, device != "cpu")?;
    let gpu = device != "cpu" && runtime.has_cuda_provider;
    if device == "cuda" && !gpu {
        return Err("Install the CUDA provider for Timing.".into());
    }
    Ok(gpu)
}

pub(super) fn open_model(model: &Path, mut gpu: bool, device: &str) -> Result<(Session, bool), String> {
    let session = match session(model, gpu) {
        Err(_) if gpu && device == "auto" => {
            gpu = false;
            session(model, false)
        }
        v => v,
    }
    .map_err(|e| e.to_string())?;
    Ok((session, gpu))
}

pub(super) fn separate(
    r: &Export,
    model: &Path,
    device: &str,
    temp: &Path,
    ffmpeg: &Path,
    p: &mut Progress,
) -> Result<PathBuf, String> {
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
    p.stage(split, end, "Verifying MDX-Net")?;
    let model = verified_model(model)?;
    p.stage(split, end, "Starting ONNX Runtime")?;
    let gpu = use_cuda(r.home.as_deref().unwrap_or(Path::new(".")), device)?;
    let init = Instant::now();
    p.stage(split, end, "Opening MDX-Net")?;
    let (mut session, gpu) = open_model(&model, gpu, device)?;
    let loaded = Instant::now();
    let mut file = File::options()
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    let offset = audio_offset(&mut file).map_err(|e| e.to_string())? as usize;
    let mut data = unsafe { memmap2::MmapMut::map_mut(&file) }.map_err(|e| e.to_string())?;
    let samples = &mut data[offset..];
    let frames = samples.len() / 8;
    if frames == 0 || samples.len() % 8 != 0 {
        return Err("Invalid decoded stereo samples.".into());
    }
    let device = if gpu { "cuda" } else { "cpu" };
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
        let mut mix: Vec<[f32; 2]> = samples[base * 8..(base + n) * 8]
            .chunks_exact(8)
            .map(|v| {
                [
                    f32::from_le_bytes(v[..4].try_into().unwrap()),
                    f32::from_le_bytes(v[4..].try_into().unwrap()),
                ]
            })
            .collect();
        crate::mdx::vocals(&mut mix, |tensor, i, total| {
            if crate::monitor::cancelled() {
                return Err("Cancelled.".into());
            }
            let label = if first.is_none() {
                format!("First MDX-Net window on {device}")
            } else {
                format!("Separating vocals on {device} · {}/{}", i + 1, total)
            };
            p.fraction((base + n * i / total) as f64 / frames as f64, &label);
            let before = Instant::now();
            let input = TensorRef::from_array_view(([1usize, 4, 2560, 256], &*tensor))
                .map_err(|e| e.to_string())?;
            let out = session
                .run(ort::inputs![input])
                .map_err(|e| e.to_string())?;
            let output = out[0]
                .try_extract_tensor::<f32>()
                .map_err(|e| e.to_string())?
                .1;
            if output.len() != tensor.len() || output.iter().any(|x| !x.is_finite()) {
                return Err("Invalid MDX-Net output.".into());
            }
            tensor.copy_from_slice(output);
            if first.is_none() {
                first = Some(before.elapsed().as_secs_f64());
            }
            Ok(())
        })?;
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
        for (dest, v) in samples[base * 8..(base + count) * 8]
            .chunks_exact_mut(8)
            .zip(mix)
        {
            dest[..4].copy_from_slice(&v[0].to_le_bytes());
            dest[4..].copy_from_slice(&v[1].to_le_bytes());
        }
        base += count;
    }
    drop(data);
    let report = json!({"profile":"fast","engine":"native","model":"mdx-net.onnx","device":device,
        "audio_seconds":frames as f64/RATE as f64,"startup_seconds":(init-started).as_secs_f64(),
        "load_seconds":(loaded-init).as_secs_f64(),"first_window_seconds":first,"inference_seconds":loaded.elapsed().as_secs_f64()});
    fs::write(temp.join("separation.json"), report.to_string()).map_err(|e| e.to_string())?;
    Ok(path)
}
