use hephaestus_mask::{Models, Settings};
use hephaestus_platform::CommandWindow;
use hephaestus_ui::{Device, Finding, Report};
use serde_json::{Map, Value, json};
use std::{
    ffi::OsString,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
};

fn check(result: Result<String, String>) -> Value {
    match result {
        Ok(detail) => json!({"ready":true,"detail":detail,"required":true}),
        Err(detail) => json!({"ready":false,"detail":detail,"required":true}),
    }
}

fn profile_checks(home: &Path, profile: &Path, checks: &mut Map<String, Value>) {
    checks.insert(
        "Aegisub".into(),
        check(
            hephaestus_package::host::detect(home, profile)
                .map(|p| p.display().to_string())
                .map_err(|e| e.to_string()),
        ),
    );
    checks.insert(
        "Automation".into(),
        check(
            hephaestus_package::check_profile(home, profile)
                .map(|count| format!("{count} launcher files verified"))
                .map_err(|e| e.to_string()),
        ),
    );
}

const MEDIA: [&str; 6] = ["motion", "drawing", "timing", "blur", "mask", "warp"];
const RENDERER: [&str; 4] = ["blur", "drawing", "mask", "warp"];

fn concerns(name: &str, module: &str) -> bool {
    if module == "all" {
        return true;
    }
    match name {
        "ffmpeg" | "ffprobe" => MEDIA.contains(&module),
        "libass" => RENDERER.contains(&module),
        "Motion CPU" | "Motion CUDA" => module == "motion",
        "ONNX Runtime" | "EfficientSAM" | "LaMa" => module == "mask",
        "MKVToolNix" => module == "muxing",
        n if n == "Silero VAD" || n.starts_with("Vocals (") => module == "timing",
        _ => true,
    }
}

pub fn report(
    home: &Path,
    profile: &Path,
    modules: &[&str],
    device: Device,
) -> Result<Vec<Report>, String> {
    let module = match modules {
        [] => return Ok(Vec::new()),
        [id] => *id,
        _ => "installed",
    };
    let program = hephaestus_package::installed_program(home).map_err(|e| e.to_string())?;
    let run = std::process::Command::new(&program)
        .arg("doctor")
        .arg("--home")
        .arg(home)
        .args(["--module", module, "--device", device.as_str()])
        .hidden()
        .output()
        .map_err(|e| e.to_string())?;
    let mut value: Value = serde_json::from_slice(&run.stdout).map_err(|_| {
        format!(
            "Diagnostics failed: {}",
            String::from_utf8_lossy(&run.stderr)
        )
    })?;
    if value["ready"].as_bool() != Some(run.status.success()) {
        return Err("Inconsistent diagnostics exit status.".into());
    }
    let version = value["version"]
        .as_str()
        .ok_or("Invalid diagnostics version.")?
        .to_owned();
    let checks = value["checks"]
        .as_object_mut()
        .ok_or("Invalid diagnostics report.")?;
    if checks.is_empty()
        || run.status.success()
            != checks
                .values()
                .all(|item| item["ready"] == true || item["required"] == false)
    {
        return Err("Inconsistent diagnostics report.".into());
    }
    if modules.len() > 1 {
        let installed = hephaestus_package::installed_modules(home);
        if modules.iter().any(|id| !installed.contains(*id)) {
            return Err("The installed tools changed. Reopen the manager.".into());
        }
    }
    profile_checks(home, profile, checks);
    Ok(modules
        .iter()
        .map(|module| {
            let findings: Vec<Finding> = checks
                .iter()
                .filter(|(name, _)| concerns(name, module))
                .map(|(name, check)| Finding {
                    name: name.clone(),
                    ready: check["ready"] == true,
                    required: check["required"] != false,
                    detail: check["detail"].as_str().unwrap_or_default().to_owned(),
                })
                .collect();
            Report {
                version: version.clone(),
                ready: findings.iter().all(|f| f.ready || !f.required),
                findings,
            }
        })
        .collect())
}

fn media_tool(root: &Path, name: &str) -> Result<String, String> {
    let path = hephaestus_platform::find_tool(root, name)
        .ok_or_else(|| format!("{name} was not found in tools/bin or on this system."))?;
    let out = std::process::Command::new(&path)
        .arg("-version")
        .hidden()
        .output()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !out.status.success() {
        return Err(format!("{name} failed to start ({})", out.status));
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .filter(|line| line.starts_with(name))
        .map(str::to_owned)
        .ok_or_else(|| format!("Unexpected {name} version output."))
}

fn collect(
    home: &Path,
    profile: Option<&Path>,
    module: &str,
    device: &str,
) -> Result<Value, String> {
    if Device::parse(device).is_none() {
        return Err("Unknown compute device.".into());
    }
    let program = hephaestus_package::installed_program(home).map_err(|e| e.to_string())?;
    if std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .map_err(|e| e.to_string())?
        != program.canonicalize().map_err(|e| e.to_string())?
    {
        let mut cmd = std::process::Command::new(&program);
        cmd.arg("doctor")
            .arg("--home")
            .arg(home)
            .args(["--module", module, "--device", device])
            .hidden();
        if let Some(path) = profile {
            cmd.arg("--aegisub").arg(path);
        }
        let result = cmd.output().map_err(|e| e.to_string())?;
        let value: Value = serde_json::from_slice(&result.stdout).map_err(|_| {
            format!(
                "Diagnostics failed: {}",
                String::from_utf8_lossy(&result.stderr)
            )
        })?;
        if !value["checks"].is_object()
            || !value["ready"].is_boolean()
            || value["ready"] != result.status.success()
        {
            return Err("Inconsistent diagnostics report.".into());
        }
        return Ok(value);
    }
    let root = program
        .parent()
        .and_then(Path::parent)
        .ok_or("Invalid installation path.")?;
    let verified = hephaestus_package::check_resources(home).map_err(|e| e.to_string())?;
    let installed = hephaestus_package::installed_modules(home);
    let requested = match module {
        "installed" => installed.clone(),
        "all" => hephaestus_package::MODULES.map(str::to_owned).into(),
        id if hephaestus_package::MODULES.contains(&id) => [id.to_owned()].into(),
        _ => return Err("Unknown module.".into()),
    };
    if requested.is_empty() {
        return Err("No tools are installed.".into());
    }
    let mut checks = Map::new();
    if let Some(profile) = profile {
        profile_checks(home, profile, &mut checks);
    }
    let mut add = |label: &str, result| {
        checks.insert(label.to_owned(), check(result));
    };
    add("Resources", Ok(format!("{verified} files verified")));
    for missing in requested.difference(&installed) {
        add(
            missing,
            Err(format!("The {missing} tool is not installed.")),
        );
    }
    let selected = |id: &str| requested.contains(id) && installed.contains(id);
    if MEDIA.into_iter().any(selected) {
        for tool in ["ffmpeg", "ffprobe"] {
            add(tool, media_tool(root, tool));
        }
    }
    if RENDERER.into_iter().any(selected) {
        add(
            "libass",
            hephaestus_ass::Renderer::installed(64, 64).map(|_| "Renderer loaded".into()),
        );
    }
    if selected("motion") {
        add(
            "Motion CPU",
            std::thread::available_parallelism()
                .map(|n| format!("Native tracker, {n} logical processors available"))
                .map_err(|e| e.to_string()),
        );
        if device != "cpu" {
            add("Motion CUDA", hephaestus_motion::cuda_device());
        }
    }
    if selected("mask") {
        let mut models = Models::new(Settings {
            home: home.to_owned(),
            device: device.into(),
        });
        add(
            "ONNX Runtime",
            models
                .providers()
                .map(|p| format!("Runtime supports {}", p.join(", "))),
        );
        for (name, segment) in [("EfficientSAM", true), ("LaMa", false)] {
            add(
                name,
                models
                    .check_provider(segment)
                    .map(|provider| format!("Verified model, {provider} session loaded")),
            );
        }
    }
    if selected("timing") {
        let mut profiles = hephaestus_package::installed_vocal_profiles(home);
        for profile in hephaestus_package::VOCAL_PROFILES {
            if hephaestus_timing::local_profile(home, profile) {
                profiles.insert(profile.to_owned());
            }
        }
        for profile in profiles {
            add(
                &format!("Vocals ({profile})"),
                hephaestus_timing::check_vocal_profile(home, &profile, device),
            );
        }
        add(
            "Silero VAD",
            hephaestus_timing::check_voice(home)
                .map(|_| "Model verified and session loaded".into()),
        );
    }
    if selected("muxing") {
        add("MKVToolNix", hephaestus_muxing::versions());
    }
    let mut ready = true;
    for (name, check) in &mut checks {
        let required = name != "Motion CUDA" || device == "cuda";
        check["required"] = json!(required);
        ready &= !required || check["ready"] == true;
    }
    Ok(json!({"version":env!("CARGO_PKG_VERSION"),"device":device,"ready":ready,"checks":checks}))
}
pub fn run(args: &[OsString]) -> Result<(), String> {
    const USAGE: &str = "hephaestus doctor [--home DIRECTORY] [--aegisub DIRECTORY] [--module installed|all|blur|drawing|mask|motion|muxing|timing|warp] [--device auto|cpu|cuda]";
    if let [flag, path] = args
        && flag == "--session"
    {
        let mut pipe = hephaestus_platform::session(path)?;
        let result = (|| -> Result<Value, String> {
            let mut bytes = Vec::new();
            BufReader::new(&pipe)
                .take(65537)
                .read_until(b'\n', &mut bytes)
                .map_err(|e| e.to_string())?;
            if bytes.len() > 65536 {
                return Err("Diagnostics request exceeds 64 KiB.".into());
            }
            let v: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            collect(
                Path::new(v["home"].as_str().ok_or(USAGE)?),
                v["aegisub"].as_str().map(Path::new),
                v["module"].as_str().unwrap_or("installed"),
                v["device"].as_str().unwrap_or("auto"),
            )
        })()
        .unwrap_or_else(|error| json!({"ready":false,"error":error}));
        return pipe
            .write_all(result.to_string().as_bytes())
            .map_err(|e| e.to_string());
    }
    let mut home: Option<PathBuf> = None;
    let mut profile = None;
    let mut module = "installed";
    let mut device = "auto";
    let mut iter = args.iter();
    while let Some(key) = iter.next() {
        if key == "--help" {
            println!("{USAGE}");
            return Ok(());
        }
        let value = iter.next().ok_or(USAGE)?;
        match key.to_str() {
            Some("--home") => home = Some(PathBuf::from(value)),
            Some("--aegisub") => profile = Some(PathBuf::from(value)),
            Some("--module") => module = value.to_str().ok_or(USAGE)?,
            Some("--device") => device = value.to_str().ok_or(USAGE)?,
            _ => return Err(USAGE.into()),
        }
    }
    let home = match (home, &profile) {
        (Some(home), _) => home,
        (None, Some(profile)) => {
            hephaestus_package::default_home(profile).map_err(|e| e.to_string())?
        }
        (None, None) => hephaestus_platform::local_home().ok_or(USAGE)?,
    };
    let result = collect(&home, profile.as_deref(), module, device).unwrap_or_else(|error| {
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "device": device,
            "ready": false,
            "checks": {"Installation":check(Err(error))}
        })
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?
    );
    if result["ready"] == true {
        Ok(())
    } else {
        Err("Required components are unavailable.".into())
    }
}
