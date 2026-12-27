use crate::Result;
use memchr::memmem::find;
use std::{
    env,
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
    path::{Path, PathBuf},
    process::Command,
};
use windows_sys::Win32::System::Threading::WaitForSingleObject;

fn compatible(exe: &Path) -> bool {
    let Ok(mut file) = File::open(exe) else {
        return false;
    };
    let mut header = [0; 64];
    if file.read_exact(&mut header).is_err() || !header.starts_with(b"MZ") {
        return false;
    }
    let offset = u32::from_le_bytes(header[60..].try_into().unwrap());
    if file.seek(SeekFrom::Start(offset.into())).is_err()
        || file.read_exact(&mut header).is_err()
        || !header.starts_with(b"PE\0\0\x64\x86")
    {
        return false;
    }
    let mut buffer = vec![0; 256 * 1024];
    let mut left = 0;
    while let Ok(n) = file.read(&mut buffer[left..]) {
        if n == 0 {
            break;
        }
        let end = n + left;
        if find(&buffer[..end], b"LuaJIT").is_some() {
            return true;
        }
        left = end.min(5);
        buffer.copy_within(end - left..end, 0);
    }
    false
}

fn existing(profile: &Path) -> Option<PathBuf> {
    let local = profile.join("aegisub.exe");
    if local.exists() {
        return compatible(&local).then_some(local);
    }
    if let Some(explicit) = env::var_os("HEPHAESTUS_AEGISUB").map(PathBuf::from) {
        return (explicit.is_absolute() && compatible(&explicit)).then_some(explicit);
    }
    if !profile.join("automation").is_dir() && !profile.join("config.json").is_file() {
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
    let defaults = [("ProgramFiles", "Aegisub"), ("LOCALAPPDATA", "Programs/Aegisub")]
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

pub fn resolve(mode: &str, profile: &Path, home: &Path) -> Result<bool> {
    match mode {
        "auto" | "existing" => detect(home, profile).map(|_| false),
        _ => Err("Select an existing Aegisub folder. The editor is available separately.".into()),
    }
}

pub fn detect(_home: &Path, profile: &Path) -> Result<PathBuf> {
    existing(profile).ok_or_else(|| "Choose a folder with 64-bit Aegisub and LuaJIT.".into())
}

pub fn launch(home: &Path, profile: &Path) -> Result<()> {
    let path = detect(home, profile)?.canonicalize()?;
    if path.as_os_str().encode_wide().count() < 189
        && !path.as_os_str().as_encoded_bytes().contains(&b';')
    {
        Command::new(path).spawn()?;
        return Ok(());
    }
    let launch_path = hephaestus_platform::short_path(path);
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
