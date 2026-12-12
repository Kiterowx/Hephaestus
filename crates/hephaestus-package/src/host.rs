use crate::{Result, load_object, release_id};
use memchr::memmem::find;
use std::{
    env,
    ffi::OsString,
    fs,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    process::Command,
};
use windows_sys::Win32::{
    Storage::FileSystem::GetShortPathNameW, System::Threading::WaitForSingleObject,
};

fn standard_profile(profile: &Path) -> bool {
    env::var_os("APPDATA").is_some_and(|path| {
        let standard = PathBuf::from(path).join("Aegisub");
        standard == profile
            || matches!(
                (standard.canonicalize(), profile.canonicalize()),
                (Ok(left), Ok(right)) if left == right
            )
    })
}

fn compatible(exe: &Path) -> bool {
    let Ok(bytes) = fs::read(exe) else {
        return false;
    };
    let Some(offset) = bytes.get(60..64) else {
        return false;
    };
    let pe = u32::from_le_bytes(offset.try_into().unwrap()) as usize;
    if !bytes.starts_with(b"MZ") || bytes.get(pe..pe + 6) != Some(b"PE\0\0\x64\x86") {
        return false;
    }
    let Some(pixel) = find(&bytes, b"\0getPixelFormatted\0") else {
        return false;
    };
    let methods = &bytes[pixel.saturating_sub(256)..(pixel + 256).min(bytes.len())];
    find(methods, b"\0data\0").is_some()
        && find(&bytes, b"\0get_frame\0").is_some()
        && find(&bytes, b"LuaJIT").is_some()
}

fn existing(profile: &Path) -> Option<PathBuf> {
    let portable = profile.join("aegisub.exe");
    if profile.join("config.json").is_file() && compatible(&portable) {
        return Some(portable);
    }
    if !standard_profile(profile) {
        return None;
    }
    let key = r"Software\Microsoft\Windows\CurrentVersion\App Paths\aegisub.exe";
    let registered = [
        windows_registry::CURRENT_USER,
        windows_registry::LOCAL_MACHINE,
    ]
    .into_iter()
    .filter_map(|root| root.open(key).ok()?.get_string("").ok())
    .map(|value| PathBuf::from(value.trim_matches('"')));
    let defaults = [
        ("ProgramFiles", "Aegisub"),
        ("LOCALAPPDATA", "Programs/Aegisub"),
    ]
    .into_iter()
    .filter_map(|(key, suffix)| {
        Some(
            PathBuf::from(env::var_os(key)?)
                .join(suffix)
                .join("aegisub.exe"),
        )
    });
    registered.chain(defaults).find(|path| {
        path.is_absolute()
            && path
                .parent()
                .is_some_and(|dir| !dir.join("config.json").exists())
            && compatible(path)
    })
}

fn managed(home: &Path) -> Option<PathBuf> {
    let state = load_object(&home.join("native.json")).ok()?;
    let exe = home
        .join("releases")
        .join(release_id(&state)?)
        .join("aegisub/aegisub.exe");
    exe.is_file().then_some(exe)
}

pub fn resolve(mode: &str, profile: &Path, home: &Path) -> Result<bool> {
    match mode {
        "auto" if standard_profile(profile) => Ok(managed(home).is_some() || existing(profile).is_none()),
        "existing" | "auto" => {
            existing(profile).ok_or("Select a compatible Aegisub profile with a 64-bit executable, LuaJIT and video frame access.")?;
            Ok(false)
        }
        "managed" if standard_profile(profile) => Ok(true),
        "managed" => Err("The included Aegisub build uses the default Aegisub profile. Select that profile or use your portable copy.".into()),
        _ => Err("Choose auto, existing or managed for --host.".into()),
    }
}

pub fn detect(home: &Path, profile: &Path) -> Result<PathBuf> {
    let local = standard_profile(profile).then(|| managed(home)).flatten();
    local
        .filter(|p| compatible(p))
        .or_else(|| existing(profile))
        .ok_or_else(|| "Could not locate a compatible Aegisub executable for this profile.".into())
}

pub fn launch(home: &Path, profile: &Path) -> Result<()> {
    let path = detect(home, profile)?.canonicalize()?;
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    if wide.len() < 190 {
        Command::new(path).spawn()?;
        return Ok(());
    }
    let mut short = vec![0u16; wide.len()];
    let len = unsafe { GetShortPathNameW(wide.as_ptr(), short.as_mut_ptr(), short.len() as u32) }
        as usize;
    let launch_path = if len > 0 && len < short.len() {
        PathBuf::from(OsString::from_wide(&short[..len]))
    } else {
        path
    };
    let mut child = Command::new(&launch_path).spawn().map_err(|error| {
        format!("Aegisub could not start ({error}). Try a shorter installation folder.")
    })?;
    if launch_path.as_os_str().encode_wide().count() >= 190 {
        unsafe { WaitForSingleObject(child.as_raw_handle(), 5000) };
        if let Some(status) = child.try_wait()?
            && !status.success()
        {
            return Err(format!(
                "Aegisub exited during startup ({status}). Try a shorter installation folder."
            )
            .into());
        }
    }
    Ok(())
}
