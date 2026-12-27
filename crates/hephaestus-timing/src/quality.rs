use super::VocalSession;
use ort::{ep, session::Session};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{BufReader, Read, Write},
    path::{Path, PathBuf},
};

const GRAPH: &[u8] = include_bytes!("quality.onnx");
pub(super) const CHECKSUM: &str =
    "5b84f37e8d444c8cb30c79d77f613a41c05868ff9c9ac6c7049c00aefae115aa";
pub(super) const SIZE: u64 = 639_331_213;
const NAME: &str = "bs-roformer.ckpt";
pub(super) const NAMES: [&str; 2] = [NAME, "model_bs_roformer_ep_317_sdr_12.9755.ckpt"];

pub(super) fn verified_model(dir: &Path) -> Result<PathBuf, String> {
    let path = NAMES
        .iter()
        .map(|s| dir.join(s))
        .find(|p| p.is_file())
        .ok_or("Missing BS-RoFormer model.")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let file = File::open(&path).map_err(|e| e.to_string())?;
    if file.metadata().map_err(|e| e.to_string())?.len() != SIZE {
        return Err("Incomplete BS-RoFormer checkpoint.".into());
    }
    let mut hash = Sha256::new();
    let mut reader = BufReader::with_capacity(1024 * 1024, file);
    std::io::copy(&mut reader, &mut hash).map_err(|e| e.to_string())?;
    if format!("{:x}", hash.finalize()) != CHECKSUM {
        return Err("Invalid BS-RoFormer model checksum.".into());
    }
    Ok(path)
}

fn session(path: &Path, cuda: bool) -> Result<VocalSession, Box<dyn std::error::Error>> {
    let mut builder = Session::builder()?
        .with_intra_threads(super::inference_threads())?
        .with_intra_op_spinning(!cuda)?
        .with_config_entry("session.force_spinning_stop", "1")?
        .with_memory_pattern(!cuda)?;
    if cuda {
        let provider = ep::CUDA::default()
            .with_tf32(false)
            .with_arena_extend_strategy(ep::ArenaExtendStrategy::SameAsRequested);
        builder = builder.with_execution_providers([provider.build().error_on_failure()])?;
    }
    builder = builder
        .with_execution_providers([ep::CPU::default().with_arena_allocator(!cuda).build()])?;

    if let Ok(dir) = crate::audio_cache().and_then(tempfile::tempdir_in)
        && fs::hard_link(path, dir.path().join(NAME)).is_ok()
    {
        let graph = dir.path().join("quality.onnx");
        fs::write(&graph, GRAPH)?;
        return Ok(VocalSession {
            session: builder.commit_from_file(graph)?,
            _model_dir: Some(dir),
        });
    }
    if path.ends_with("providers/separator/models/quality/bs-roformer.ckpt")
        && let Some(parent) = path.parent()
        && let Ok(mut graph) = tempfile::Builder::new()
            .prefix(".hp-")
            .suffix(".onnx")
            .tempfile_in(parent)
        && graph.write_all(GRAPH).is_ok()
        && graph.flush().is_ok()
    {
        let graph = graph.into_temp_path();
        return Ok(VocalSession {
            session: builder.commit_from_file(&graph)?,
            _model_dir: None,
        });
    }
    let mut bytes = Vec::with_capacity(SIZE as usize);
    File::open(path)?.take(SIZE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != SIZE || format!("{:x}", Sha256::digest(&bytes)) != CHECKSUM {
        return Err("BS-RoFormer checkpoint changed while loading.".into());
    }
    builder = builder.with_external_initializer_file_in_memory(NAME, bytes.into())?;
    Ok(VocalSession {
        session: builder.commit_from_memory(GRAPH)?,
        _model_dir: None,
    })
}

pub(super) fn open_model(
    path: &Path,
    mut gpu: bool,
    device: &str,
) -> Result<(VocalSession, bool), String> {
    let session = match session(path, gpu) {
        Err(_) if gpu && device == "auto" => {
            gpu = false;
            session(path, false)
        }
        result => result,
    }
    .map_err(|e| format!("BS-RoFormer: {e}"))?;
    Ok((session, gpu))
}
