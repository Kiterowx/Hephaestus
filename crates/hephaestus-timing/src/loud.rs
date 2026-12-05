use std::path::Path;

pub(super) fn analyze(
    ffmpeg: &Path,
    audio: &Path,
    track: usize,
    cfg: &serde_json::Value,
    lines: &serde_json::Value,
    p: &mut crate::progress::Progress,
) -> Result<serde_json::Value, String> {
    use std::io::{BufRead, BufReader, Read};
    use std::process::{Command, Stdio};
    fn median(v: &mut [f64]) -> f64 {
        v.sort_by(f64::total_cmp);
        let n = v.len();
        if n % 2 == 1 {
            v[n / 2]
        } else {
            (v[n / 2 - 1] + v[n / 2]) / 2.0
        }
    }
    let num = |k: &str| {
        cfg[k]
            .as_f64()
            .ok_or_else(|| format!("Invalid config value: {k}"))
    };
    let (sample_db, min_samples, avg_min, loud_ratio, robust_z) = (
        num("scream_sample_db")?,
        num("scream_min_samples")?,
        num("scream_avg_db")?,
        num("scream_loud_ratio")?,
        num("scream_robust_z")?,
    );
    let items = lines
        .as_array()
        .ok_or("Lines must be an array")?
        .iter()
        .map(|l| {
            Ok((
                l["id"].clone(),
                l["start_ms"].as_f64().ok_or("Line missing start_ms")?,
                l["end_ms"].as_f64().ok_or("Line missing end_ms")?,
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let total = items.iter().map(|i| i.2).fold(0.0, f64::max).max(1.0);
    p.stage(0, 99, "Measuring dialogue peaks")?;
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-nostats", "-nostdin", "-v", "error", "-i"])
        .arg(audio)
        .arg("-map")
        .arg(format!("0:a:{track}"))
        .args([
            "-af",
            "astats=metadata=1:reset=1,ametadata=print:key=lavfi.astats.Overall.Peak_level:file=-",
            "-f",
            "null",
            "NUL",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start FFmpeg: {e}"))?;
    let out = child.stdout.take().ok_or("FFmpeg stdout unavailable")?;
    let err = child.stderr.take().map(|mut e| {
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = e.read_to_string(&mut s);
            s
        })
    });
    crate::monitor::track(&child);
    let read = (|| -> Result<Vec<(f64, f64)>, String> {
        let (mut v, mut t, mut shown) = (Vec::new(), None, 0.0);
        for line in BufReader::new(out).lines() {
            if crate::monitor::cancelled() {
                return Err("Cancelled".into());
            }
            let line = line.map_err(|e| format!("Failed to read FFmpeg output: {e}"))?;
            if let Some((_, x)) = line.split_once("pts_time:") {
                t = x.trim().parse::<f64>().ok().map(|s| s * 1000.0);
            } else if let (Some(ms), Some(d)) =
                (t, line.strip_prefix("lavfi.astats.Overall.Peak_level="))
            {
                v.push((
                    ms,
                    d.trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|x| !x.is_nan())
                        .unwrap_or(-120.0)
                        .max(-120.0),
                ));
                t = None;
                let f = (ms / total).min(1.0);
                if f - shown >= 0.01 {
                    shown = f;
                    let _ = p.fraction(f, "Measuring dialogue peaks");
                }
            }
        }
        if crate::monitor::cancelled() {
            return Err("Cancelled".into());
        }
        Ok(v)
    })();

    if read.is_err() {
        let _ = child.kill();
    }
    let status = child
        .wait()
        .map_err(|e| format!("Failed to wait for FFmpeg: {e}"))?;
    let err = err.and_then(|h| h.join().ok()).unwrap_or_default();
    let mut samples = read?;
    if !status.success() {
        return Err(format!("FFmpeg failed: {}", err.trim()));
    }
    samples.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut gaps: Vec<f64> = samples
        .windows(2)
        .map(|w| w[1].0 - w[0].0)
        .filter(|g| *g > 0.0)
        .collect();
    let last_gap = if gaps.is_empty() {
        0.0
    } else {
        median(&mut gaps)
    };
    let spans: Vec<(f64, f64, f64)> = samples
        .iter()
        .enumerate()
        .map(|(i, &(s, db))| (s, samples.get(i + 1).map_or(s + last_gap, |n| n.0), db))
        .collect();
    let scores: Vec<Option<(f64, f64, usize)>> = items
        .iter()
        .map(|&(_, s, e)| {
            let (mut w, mut pw, mut loud, mut n) = (0.0, 0.0, 0usize, 0usize);
            for &(a, b, db) in &spans[spans.partition_point(|x| x.1 <= s)..] {
                if a >= e {
                    break;
                }
                let o = b.min(e) - a.max(s);
                if o > 0.0 {
                    w += o;
                    pw += o * 10f64.powf(db / 10.0);
                    n += 1;
                    if db >= sample_db {
                        loud += 1;
                    }
                }
            }
            (w > 0.0).then(|| (10.0 * (pw / w).log10(), loud as f64 / n as f64, n))
        })
        .collect();
    let mut avgs: Vec<f64> = scores.iter().flatten().map(|s| s.0).collect();
    let robust = (avgs.len() >= 5)
        .then(|| {
            let m = median(&mut avgs);
            let mut d: Vec<f64> = avgs.iter().map(|x| (x - m).abs()).collect();
            (m, 1.4826 * median(&mut d))
        })
        .filter(|r| r.1 >= 0.25);
    Ok(items
        .iter()
        .zip(&scores)
        .map(|((id, ..), sc)| match sc {
            Some((db, frac, n)) => serde_json::json!({
                "id": id,
                "hit": *n as f64 >= min_samples && *db >= avg_min && frac * 100.0 >= loud_ratio
                    && (robust_z <= 0.0 || robust.is_none_or(|(m, sg)| (db - m) / sg >= robust_z)),
                "db": db
            }),
            None => serde_json::json!({"id": id, "hit": false, "db": null}),
        })
        .collect())
}
