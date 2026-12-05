use hephaestus_mask::{Models, Settings};
use hephaestus_ui::{Device, Finding, Report};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
};

const SCRIPTS: [(&str, &[&str]); 7] = [
    ("blur", &["Core", "UI", "AssContext"]),
    ("drawing", &["UI", "Core", "ShapeOptimizer"]),
    ("mask", &["UI", "Core", "ShapeOptimizer"]),
    (
        "motion",
        &["MotionEngine", "UI", "AssContext", "ShapeOptimizer"],
    ),
    ("muxing", &[]),
    ("timing", &["Timing"]),
    ("warp", &["Core", "AssContext", "MotionEngine"]),
];

pub fn report(home: &Path, profile: &Path, module: &str, device: Device) -> Result<Report, String> {
    use std::os::windows::process::CommandExt;
    let program = hephaestus_package::installed_program(home).map_err(|e| e.to_string())?;
    let run = std::process::Command::new(&program)
        .arg("doctor")
        .arg("--home")
        .arg(home)
        .args(["--module", module, "--device", device.as_str()])
        .creation_flags(0x08000000)
        .output()
        .map_err(|e| e.to_string())?;
    let value: Value = serde_json::from_slice(&run.stdout).map_err(|_| {
        format!(
            "Diagnostics failed: {}",
            String::from_utf8_lossy(&run.stderr)
        )
    })?;
    if !value["checks"].is_object() || !value["version"].is_string() {
        return Err("Invalid diagnostics report.".into());
    }
    let mut findings: Vec<Finding> = value["checks"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, check)| Finding {
            name: name.clone(),
            ready: check["ready"] == true,
            required: check["required"] != false,
            detail: check["detail"].as_str().unwrap_or_default().to_owned(),
        })
        .collect();
    let root = program
        .parent()
        .and_then(Path::parent)
        .ok_or("Invalid installation path.")?;
    let mut file = |name: String, path: PathBuf| {
        let exists = path.is_file();
        let owned = matches!(name.as_str(), "Automation script" | "Lua kite.Automatons");
        let ready = exists
            && (!owned
                || path.strip_prefix(profile).is_ok_and(|relative| {
                    fs::read(root.join(relative)).is_ok_and(|expected| {
                        fs::read(&path).is_ok_and(|actual| expected == actual)
                    })
                }));
        findings.push(Finding {
            name,
            ready,
            required: true,
            detail: if ready {
                path.strip_prefix(profile)
                    .unwrap_or(&path)
                    .display()
                    .to_string()
            } else if exists {
                format!("Different from the installed version: {}", path.display())
            } else {
                format!("Missing {}", path.display())
            },
        });
    };
    let automation = profile.join("automation");
    file(
        "Automation script".into(),
        automation.join("autoload").join("kite.Hephaestus.lua"),
    );
    let include = automation.join("include").join("kite");
    let mut scripts = BTreeSet::from(["Automatons"]);
    for (id, names) in SCRIPTS {
        if module == "all" || module == id {
            scripts.extend(names.iter().copied());
        }
    }
    for name in scripts {
        let lua = include.join(format!("{name}.lua"));
        let moon = include.join(format!("{name}.moon"));
        file(
            format!("Lua kite.{name}"),
            if moon.is_file() { moon } else { lua },
        );
    }
    if module == "all" || module == "timing" {
        for tool in ["ffmpeg", "ffprobe"] {
            file(
                tool.into(),
                root.join("tools").join("bin").join(format!("{tool}.exe")),
            );
        }
    }
    Ok(Report {
        version: value["version"].as_str().unwrap_or_default().to_owned(),
        ready: run.status.success()
            && value["ready"] == true
            && findings.iter().all(|f| f.ready || !f.required),
        findings,
    })
}

fn collect(home: &Path, module: &str, device: &str) -> Result<Value, String> {
    let all = module == "all";
    if hephaestus_ui::Device::parse(device).is_none() {
        return Err("Unknown compute device.".into());
    }
    if !all
        && ![
            "blur", "drawing", "mask", "motion", "muxing", "timing", "warp",
        ]
        .contains(&module)
    {
        return Err("Unknown module.".into());
    }
    let mut checks = Map::new();
    let mut add = |label: &str, result: Result<String, String>| {
        checks.insert(
            label.to_owned(),
            match result {
                Ok(detail) => json!({"ready":true,"detail":detail}),
                Err(detail) => json!({"ready":false,"detail":detail}),
            },
        );
    };
    if all || ["blur", "drawing", "mask", "warp"].contains(&module) {
        add(
            "libass",
            hephaestus_ass::Renderer::installed(64, 64).map(|_| "Renderer loaded".into()),
        );
    }
    if all || module == "motion" {
        add(
            "Motion CPU",
            std::thread::available_parallelism()
                .map(|n| format!("Native tracker, {n} logical processors available"))
                .map_err(|e| e.to_string()),
        );
        add("Motion CUDA", hephaestus_motion::cuda_device());
    }
    if all || module == "mask" {
        add(
            "ONNX Runtime",
            Models::providers(home).map(|p| p.join(", ")),
        );
        let mut models = Models::new(Settings {
            home: home.to_owned(),
            device: device.into(),
        });
        for (name, segment) in [("EfficientSAM", true), ("LaMa", false)] {
            add(
                name,
                models
                    .check(segment)
                    .map(|_| "Model verified and session loaded".into()),
            );
        }
    }
    if all || module == "timing" {
        add(
            "Vocal separation runtime",
            hephaestus_timing::check_vocal_runtime(home),
        );
        add(
            "Silero VAD",
            hephaestus_timing::check_voice(home)
                .map(|_| "Model verified and session loaded".into()),
        );
    }
    if all || module == "muxing" {
        add("MKVToolNix", hephaestus_muxing::versions());
    }
    let mut ready = true;
    for (name, check) in &mut checks {
        let required = match name.as_str() {
            "Motion CUDA" => device == "cuda",
            "Vocal separation runtime" => {
                hephaestus_package::installed_vocal_profiles(home).contains("quality")
            }
            _ => true,
        };
        check["required"] = json!(required);
        ready &= !required || check["ready"] == true;
    }
    Ok(json!({"version":env!("CARGO_PKG_VERSION"),"device":device,"ready":ready,"checks":checks}))
}
pub fn run(args: &[OsString]) -> Result<(), String> {
    const USAGE: &str = "hephaestus doctor --home DIRECTORY [--module all|blur|drawing|mask|motion|muxing|timing|warp] [--device auto|cpu|cuda|directml]";
    if let [flag, path] = args
        && flag == "--session"
    {
        let label = path.to_string_lossy();
        let token = label.strip_prefix(r"\\.\pipe\hephaestus-").unwrap_or("");
        if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Invalid diagnostics session.".into());
        }
        let mut pipe = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| e.to_string())?;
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
                v["module"].as_str().unwrap_or("all"),
                v["device"].as_str().unwrap_or("auto"),
            )
        })()
        .unwrap_or_else(|error| json!({"ready":false,"error":error}));
        return pipe
            .write_all(result.to_string().as_bytes())
            .map_err(|e| e.to_string());
    }
    let mut home: Option<PathBuf> = None;
    let mut module = "all";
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
            Some("--module") => module = value.to_str().ok_or(USAGE)?,
            Some("--device") => device = value.to_str().ok_or(USAGE)?,
            _ => return Err(USAGE.into()),
        }
    }
    let result = collect(&home.ok_or(USAGE)?, module, device)?;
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
