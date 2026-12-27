use crate::Result;
use hephaestus_platform::{executable, find_tool};
use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

pub fn resolve(mode: &str, profile: &Path, home: &Path) -> Result<bool> {
    match mode {
        "managed" => Err("Use an existing Aegisub installation on Linux and macOS.".into()),
        "existing" | "auto" => {
            if !profile.join("config.json").is_file() && !profile.join("automation").is_dir() {
                detect(home, profile)?;
            }
            Ok(false)
        }
        _ => Err("Choose auto or existing for --host.".into()),
    }
}

pub fn detect(_home: &Path, profile: &Path) -> Result<PathBuf> {
    if let Some(value) = env::var_os("HEPHAESTUS_AEGISUB") {
        let path = PathBuf::from(value);
        if !path.is_absolute() || !executable(&path) {
            return Err("HEPHAESTUS_AEGISUB must name an executable with an absolute path.".into());
        }
        return Ok(path);
    }
    let portable = profile.join("aegisub");
    if executable(&portable) {
        return Ok(portable);
    }
    #[cfg(target_os = "macos")]
    for root in [
        Some(PathBuf::from("/Applications")),
        env::var_os("HOME").map(|h| PathBuf::from(h).join("Applications")),
    ]
    .into_iter()
    .flatten()
    {
        for file in [
            "Aegisub.app/Contents/MacOS/aegisub",
            "Aegisub.app/Contents/MacOS/Aegisub",
        ] {
            let exe = root.join(file);
            if executable(&exe) {
                return Ok(exe);
            }
        }
    }
    for name in ["aegisub", "aegisub-3.4", "aegisub-3.2"] {
        if let Some(path) = find_tool(Path::new("/"), name) {
            return Ok(path);
        }
    }
    Err("Aegisub was not found. Select the existing profile or set HEPHAESTUS_AEGISUB to the full executable path.".into())
}

pub fn launch(home: &Path, profile: &Path) -> Result<()> {
    let mut child = Command::new(detect(home, profile)?).spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
