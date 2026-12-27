use hephaestus_ort::Runtime;
use ort::{session::Session, value::Tensor};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

pub struct Voice {
    session: Session,
    _runtime: Runtime,
}

impl Voice {
    pub fn load(home: &Path) -> Result<Self, String> {
        let path = hephaestus_ort::resource("models/silero_vad.onnx")
            .filter(|p| p.is_file())
            .or_else(|| Some(home.join("models/silero_vad.onnx")).filter(|p| p.is_file()))
            .ok_or("Silero VAD is not installed.")?;
        let model = fs::read(path).map_err(|e| e.to_string())?;
        if format!("{:x}", Sha256::digest(&model))
            != "1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3"
        {
            return Err("The Silero VAD model does not match its expected digest.".into());
        }
        let runtime = Runtime::load(home, "cpu")?;
        let session = Session::builder()
            .map_err(|e| e.to_string())?
            .with_intra_threads(1)
            .map_err(|e| e.to_string())?
            .commit_from_memory(&model)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            session,
            _runtime: runtime,
        })
    }

    pub fn intervals(&mut self, pcm: &[i16], offset: i64) -> Result<Vec<(i64, i64)>, String> {
        self.normalized_intervals(pcm.len(), |i| f32::from(pcm[i]) / 32768., offset, |_| {})
    }
    pub fn normalized_intervals(
        &mut self,
        length: usize,
        sample: impl Fn(usize) -> f32,
        offset: i64,
        mut progress: impl FnMut(usize),
    ) -> Result<Vec<(i64, i64)>, String> {
        let mut input =
            Tensor::from_array(([1usize, 576], vec![0f32; 576])).map_err(|e| e.to_string())?;
        let mut state =
            Tensor::from_array(([2usize, 1, 128], vec![0f32; 256])).map_err(|e| e.to_string())?;
        let rate =
            Tensor::from_array(([] as [usize; 0], vec![16000i64])).map_err(|e| e.to_string())?;
        let mut start = None;
        let mut quiet = None;
        let mut intervals = Vec::new();
        let mut close = |a: i64, b: i64| {
            if b - a >= 80 {
                intervals.push((
                    offset + (a - 15).max(0),
                    offset + (b + 15).min((length as i64 + 15) / 16),
                ));
            }
        };
        for (i, base) in (0..length).step_by(512).enumerate() {
            let x = input.extract_tensor_mut().1;
            x.copy_within(512.., 0);
            let n = (length - base).min(512);
            for (j, out) in x[64..64 + n].iter_mut().enumerate() {
                *out = sample(base + j);
            }
            x[64 + n..].fill(0.);
            let out = self
                .session
                .run(ort::inputs![
                    "input" => &input, "state" => &state, "sr" => &rate
                ])
                .map_err(|e| e.to_string())?;
            let p = out["output"]
                .try_extract_tensor::<f32>()
                .map_err(|e| e.to_string())?
                .1[0];
            let next = out["stateN"]
                .try_extract_tensor::<f32>()
                .map_err(|e| e.to_string())?
                .1;
            let memory = state.extract_tensor_mut().1;
            if next.len() != memory.len() {
                return Err("Invalid Silero VAD state size.".into());
            }
            memory.copy_from_slice(next);
            let t = i as i64 * 32;
            if p >= 0.45 {
                start.get_or_insert(t);
                quiet = None;
            }
            if p < 0.30
                && let Some(a) = start
            {
                let b = *quiet.get_or_insert(t);
                if t - b >= 45 {
                    close(a, b);
                    start = None;
                    quiet = None;
                }
            }
            progress((base + 512).min(length));
        }
        if let Some(a) = start {
            close(a, (length as i64 + 15) / 16);
        }
        Ok(intervals)
    }
}
