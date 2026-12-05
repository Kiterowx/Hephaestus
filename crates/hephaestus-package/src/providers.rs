use crate::Result;
use serde_json::Value;
use std::{os::windows::process::CommandExt, path::Path, process::Command};

pub(super) fn preserve(home: &Path, old: &Value, python: &Path) -> Result<()> {
    let bin = python.parent().ok_or("Missing Python directory.")?;
    let runtime = if bin.ends_with("Scripts") {
        bin.parent().ok_or("Missing runtime directory.")?
    } else {
        bin
    };
    let site = runtime.join("Lib/site-packages");
    let models = old.get("audio_models").filter(|v| v.is_object());
    if !site.join("audio_separator").is_dir()
        && !site
            .join("onnxruntime/capi/onnxruntime_providers_cuda.dll")
            .is_file()
        && models.is_none()
        && !home.join("models/audio").is_dir()
    {
        return Ok(());
    }
    let result = Command::new(python.canonicalize()?)
        .creation_flags(0x08000000)
        .args([
            "-I",
            "-S",
            "-B",
            "-X",
            "utf8",
            "-c",
            include_str!("preserve_providers.py"),
        ])
        .arg(home)
        .arg(site)
        .arg(serde_json::to_string(&models)?)
        .output()?;
    if !result.status.success() {
        return Err(format!(
            "Could not preserve the installed providers: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        )
        .into());
    }
    Ok(())
}
