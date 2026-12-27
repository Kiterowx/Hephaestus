#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod doctor;
mod session;

use std::{
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
};

use hephaestus_ui::{Device, Services, Settings, install::InstallWindow};
use serde_json::{Map, Value, json};

const CUDA: &str = "hephaestus import-cuda DIRECTORY [--home DIRECTORY] [--aegisub DIRECTORY]";
const IMPORT: &str = "hephaestus import-model FILE [--home DIRECTORY] [--aegisub DIRECTORY]";
const MANAGE: &str = "hephaestus manage [--home DIRECTORY] [--aegisub DIRECTORY]";
const OPEN_AEGISUB: &str = "hephaestus open-aegisub [--home DIRECTORY] [--aegisub DIRECTORY]";
const COMMANDS: &str = "hephaestus manage [--home DIRECTORY] [--aegisub DIRECTORY]\nhephaestus open-aegisub [--home DIRECTORY] [--aegisub DIRECTORY]\nhephaestus doctor [--home DIRECTORY] [--aegisub DIRECTORY] [--module MODULE] [--device auto|cpu|cuda]\nhephaestus install --help\nhephaestus import-model FILE [--home DIRECTORY] [--aegisub DIRECTORY]\nhephaestus import-cuda DIRECTORY [--home DIRECTORY] [--aegisub DIRECTORY]\nhephaestus --version\nhephaestus mask --help\nhephaestus blur --request INPUT --output OUTPUT\nhephaestus drawing --help\nhephaestus motion --help\nhephaestus muxing --help\nhephaestus timing --help\nhephaestus warp --request INPUT --output OUTPUT";

static SERVICES: Services = Services {
    doctor: doctor::report,
    import_model,
    load_settings,
    devices,
    save,
};

fn import_model(home: &Path, path: &Path) -> Result<PathBuf, String> {
    if !hephaestus_package::installed_modules(home).contains("timing") {
        return Err("Install Audio (Timing) before importing vocal models.".into());
    }
    hephaestus_package::installed_program(home).map_err(|e| e.to_string())?;
    hephaestus_timing::import_model(home, path)
}

fn aegisub_profile() -> Result<PathBuf, String> {
    hephaestus_platform::profile().ok_or_else(|| "Aegisub profile location is unavailable.".into())
}

fn read_json(path: &Path) -> Value {
    fs::read(path)
        .ok()
        .and_then(|bytes| {
            serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes)).ok()
        })
        .unwrap_or_default()
}

fn update_json(path: &Path, entries: &[(&str, Option<Value>)]) -> Result<(), String> {
    let mut map: Map<String, Value> = match fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
                .map_err(|e| format!("Cannot read {}: {e}", path.display()))?
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(e) => return Err(e.to_string()),
    };
    for (key, value) in entries {
        match value {
            Some(value) => map.insert((*key).into(), value.clone()),
            None => map.remove(*key),
        };
    }
    hephaestus_package::atomic(path, format!("{:#}\n", Value::Object(map)).as_bytes())
        .map_err(|e| e.to_string())
}

fn devices() -> (Vec<Device>, Option<String>) {
    let adapter = hephaestus_motion::cuda_device().ok();
    let mut available = vec![Device::Auto, Device::Cpu];
    if adapter.is_some() {
        available.push(Device::Cuda);
    }
    (available, adapter)
}

fn save(_profile: &Path, settings: &Settings) -> Result<(), String> {
    if !settings.home.join("native.json").is_file() {
        return Err("Install Hephaestus in this folder before saving its settings.".into());
    }
    let path = |p: &Option<PathBuf>| {
        p.as_ref().map(|p| {
            json!(
                p.strip_prefix(&settings.home)
                    .unwrap_or(p)
                    .to_string_lossy()
            )
        })
    };
    let folder = settings.home.join("config");
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    update_json(
        &folder.join("kite.Automatons.json"),
        &[
            ("version", Some(json!(1))),
            ("home", None),
            ("device", Some(json!(settings.device.as_str()))),
            ("separator", path(&settings.separator)),
            ("separator_models", path(&settings.separator_models)),
        ],
    )
}

fn load_settings(profile: &Path, home: &Path) -> Settings {
    let config = home.join("config/kite.Automatons.json");
    let stored = if !config.is_file() && hephaestus_package::legacy_install(home) {
        let mut old = read_json(&profile.join("config/kite.Automatons.json"));
        if old.is_object() {
            old.as_object_mut().unwrap().remove("separator");
            if old["device"] == "cuda" {
                old["device"] = json!("auto");
            }
        }
        old
    } else {
        read_json(&config)
    };
    let path = |value: &Value| {
        value
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(|s| home.join(s))
    };
    Settings {
        separator: path(&stored["separator"]),
        separator_models: path(&stored["separator_models"]),
        device: match stored["device"].as_str() {
            Some("directml") => Device::Cpu,
            name => name.and_then(Device::parse).unwrap_or_default(),
        },
        home: home.to_owned(),
        available: Vec::new(),
        adapter: None,
    }
}

fn locations(args: &[OsString], usage: &str) -> Result<(PathBuf, PathBuf), String> {
    let (mut home, mut profile) = (None, None);
    let mut arguments = args.iter();
    while let Some(flag) = arguments.next() {
        let value = arguments.next().filter(|v| !v.is_empty()).ok_or(usage)?;
        match flag.to_str() {
            Some("--home") if home.is_none() => home = Some(PathBuf::from(value)),
            Some("--aegisub") if profile.is_none() => profile = Some(PathBuf::from(value)),
            _ => return Err(usage.into()),
        }
    }
    let profile = match profile {
        Some(profile) => profile,
        None => aegisub_profile()?,
    };
    let home = match home {
        Some(path) => path,
        None => hephaestus_package::default_home(&profile).map_err(|e| e.to_string())?,
    };
    Ok((home, profile))
}

fn manage(args: &[OsString], embedded: bool) -> Result<(), String> {
    let (home, profile) = locations(args, MANAGE)?;
    let settings = load_settings(&profile, &home);
    hephaestus_ui::install::open(InstallWindow::Setup {
        profile,
        settings,
        services: &SERVICES,
        embedded,
    })
}

fn run() -> Result<(), String> {
    #[cfg(unix)]
    let _active = hephaestus_package::active_release_lock().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::LibraryLoader::{
            LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_LIBRARY_SEARCH_USER_DIRS, SetDefaultDllDirectories,
        };
        if unsafe {
            SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_USER_DIRS)
        } == 0
        {
            return Err(io::Error::last_os_error().to_string());
        }
    }
    let args: Vec<_> = env::args_os().skip(1).collect();
    let args = session::authenticate(&args)?;
    match args.split_first() {
        None => manage(&[], false),
        Some((cmd, rest)) if cmd == "manage" => manage(rest, true),
        Some((cmd, [flag, rest @ ..])) if cmd == "install" && flag == "--progress-window" => {
            hephaestus_ui::install::open(InstallWindow::Progress(rest.to_vec()))
        }
        Some((cmd, rest)) if cmd == "install" => hephaestus_package::run(rest),
        Some((cmd, rest)) if cmd == "open-aegisub" => {
            let (home, profile) = locations(rest, OPEN_AEGISUB)?;
            hephaestus_package::host::launch(&home, &profile).map_err(|e| e.to_string())
        }
        Some((cmd, [path, rest @ ..])) if cmd == "import-cuda" => {
            if path == "--help" || path == "-h" {
                println!("{CUDA}");
                return Ok(());
            }
            let (home, _) = locations(rest, CUDA)?;
            let provider = hephaestus_package::import_cuda(&home, Path::new(path))
                .map_err(|e| e.to_string())?;
            println!(
                "{} (ONNX Runtime 1.24.4, requires CUDA 12 and cuDNN 9)",
                provider.display()
            );
            Ok(())
        }
        Some((cmd, [path, rest @ ..])) if cmd == "import-model" => {
            if path == "--help" || path == "-h" {
                println!("{IMPORT}");
                return Ok(());
            }
            let (home, _) = locations(rest, IMPORT)?;
            let model = import_model(&home, Path::new(path))?;
            println!("{}", model.display());
            Ok(())
        }
        Some((cmd, rest)) if cmd == "doctor" => doctor::run(rest),
        Some((cmd, rest)) if cmd == "blur" => hephaestus_blur::run(rest),
        Some((cmd, rest)) if cmd == "drawing" => hephaestus_drawing::run(rest),
        Some((cmd, rest)) if cmd == "timing" => hephaestus_timing::run(rest),
        Some((cmd, [op, flag, pipe]))
            if cmd == "motion" && op == "history" && flag == "--session" =>
        {
            hephaestus_ui::track_history::session(pipe)
        }
        Some((cmd, rest)) if cmd == "motion" => hephaestus_motion::run(rest),
        Some((cmd, [flag, pipe])) if cmd == "mask" && flag == "--session" => {
            hephaestus_mask::session(pipe, hephaestus_ui::mask::edit)
        }
        Some((cmd, rest)) if cmd == "mask" => hephaestus_mask::run(rest),
        Some((cmd, rest)) if cmd == "warp" => hephaestus_warp::run(rest),
        Some((cmd, [flag, pipe])) if cmd == "muxing" && flag == "--session" => {
            hephaestus_muxing::session(pipe, hephaestus_ui::muxing::edit)
        }
        Some((cmd, rest)) if cmd == "muxing" => hephaestus_muxing::run(rest),
        Some((cmd, [])) if cmd == "--version" || cmd == "-V" => {
            println!(
                "Hephaestus {} ({} {})",
                env!("CARGO_PKG_VERSION"),
                env::consts::OS,
                env::consts::ARCH
            );
            Ok(())
        }
        Some((cmd, [])) if cmd == "--help" || cmd == "-h" => {
            println!("{COMMANDS}");
            Ok(())
        }
        _ => Err(COMMANDS.into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            if message == "Installation cancelled." {
                ExitCode::from(130)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
