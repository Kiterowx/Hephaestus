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

const MANAGE: &str = "hephaestus manage [--home DIRECTORY] [--aegisub DIRECTORY]";
const OPEN_AEGISUB: &str = "hephaestus open-aegisub [--home DIRECTORY] [--aegisub DIRECTORY]";
const COMMANDS: &str = "hephaestus manage [--home DIRECTORY] [--aegisub DIRECTORY]\nhephaestus open-aegisub [--home DIRECTORY] [--aegisub DIRECTORY]\nhephaestus doctor --home DIRECTORY [--module MODULE]\nhephaestus install --help\nhephaestus mask --help\nhephaestus blur --request INPUT --output OUTPUT\nhephaestus drawing --help\nhephaestus motion --help\nhephaestus muxing --help\nhephaestus timing --help\nhephaestus warp --request INPUT --output OUTPUT";

static SERVICES: Services = Services {
    doctor: doctor::report,
    load_settings,
    devices,
    save,
};

fn aegisub_profile() -> Result<PathBuf, String> {
    Ok(
        PathBuf::from(env::var_os("APPDATA").ok_or("Aegisub profile location is unavailable.")?)
            .join("Aegisub"),
    )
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

fn devices(home: &Path) -> (Vec<Device>, Option<String>) {
    let adapter = hephaestus_motion::cuda_device().ok();
    let mut available = vec![Device::Auto, Device::Cpu];
    if adapter.is_some() {
        available.push(Device::Cuda);
    }
    if hephaestus_mask::Models::providers(home).is_ok_and(|p| p.iter().any(|v| v == "DirectML")) {
        available.push(Device::DirectMl);
    }
    (available, adapter)
}

fn save(profile: &Path, settings: &Settings) -> Result<(), String> {
    if !settings.home.join("native.json").is_file() {
        return Err("Install Hephaestus in this folder before saving its settings.".into());
    }
    let path = |p: &Option<PathBuf>| p.as_ref().map(|p| json!(p.to_string_lossy()));
    let folder = profile.join("config");
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    update_json(
        &folder.join("kite.Automatons.json"),
        &[
            ("version", Some(json!(1))),
            ("home", Some(json!(settings.home.to_string_lossy()))),
            ("device", Some(json!(settings.device.as_str()))),
            ("separator", path(&settings.separator)),
            ("separator_models", path(&settings.separator_models)),
        ],
    )
}

fn load_settings(profile: &Path, home: &Path) -> Settings {
    let config = profile.join("config");
    let stored = read_json(&config.join("kite.Automatons.json"));
    let path = |value: &Value| {
        value
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
    };
    Settings {
        separator: path(&stored["separator"]),
        separator_models: path(&stored["separator_models"]),
        device: stored["device"]
            .as_str()
            .and_then(Device::parse)
            .unwrap_or_default(),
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
        Some((cmd, rest)) if cmd == "doctor" => doctor::run(rest),
        Some((cmd, rest)) if cmd == "blur" => hephaestus_blur::run(rest),
        Some((cmd, rest)) if cmd == "drawing" => hephaestus_drawing::run(rest),
        Some((cmd, rest)) if cmd == "timing" => hephaestus_timing::run(rest),
        Some((cmd, [op, flag, pipe])) if cmd == "motion" && op == "history" && flag == "--session" => {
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
