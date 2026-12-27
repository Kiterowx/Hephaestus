pub mod cuda;

use std::{
    env,
    ffi::OsStr,
    fs::File,
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(windows)]
pub const PROGRAM: &str = "bin/hephaestus.exe";
#[cfg(unix)]
pub const PROGRAM: &str = "bin/hephaestus";

fn absolute_var(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

#[cfg(target_os = "linux")]
fn linux_profile(home: &Path, xdg: Option<PathBuf>) -> PathBuf {
    let legacy = home.join(".aegisub");
    let config = xdg.unwrap_or_else(|| home.join(".config"));
    [
        legacy.clone(),
        config.join("aegisub"),
        config.join("Aegisub"),
    ]
    .into_iter()
    .find(|p| p.join("config.json").is_file())
    .unwrap_or(legacy)
}

fn editor_profile() -> Option<PathBuf> {
    #[cfg(windows)]
    return Some(absolute_var("APPDATA")?.join("Aegisub"));
    #[cfg(target_os = "macos")]
    return Some(absolute_var("HOME")?.join("Library/Application Support/Aegisub"));
    #[cfg(target_os = "linux")]
    return Some(linux_profile(
        &absolute_var("HOME")?,
        absolute_var("XDG_CONFIG_HOME"),
    ));
}

pub fn profile() -> Option<PathBuf> {
    if let Some(dir) = absolute_var("HEPHAESTUS_PROFILE") {
        return Some(dir);
    }
    let profile = editor_profile();
    if let Some(home) = local_home() {
        if let Some(dir) = &profile
            && !dir.join("Hephaestus/native.json").exists()
            && std::fs::read_to_string(dir.join("Hephaestus/location.txt"))
                .is_ok_and(|path| Path::new(&path) == home)
        {
            return profile;
        }
        if home.file_name() == Some(OsStr::new("Hephaestus")) {
            return home.parent().map(Path::to_owned);
        }
    }
    #[cfg(windows)]
    if !profile.as_ref().is_some_and(|dir| dir.join("config.json").is_file()) {
        return env::current_exe().ok()?.parent().map(Path::to_owned);
    }
    profile
}

pub fn local_home() -> Option<PathBuf> {
    let dir = root()?;
    let releases = dir.parent()?;
    let home = releases.parent()?;
    (releases.file_name()? == "releases" && home.join("native.json").is_file())
        .then(|| home.to_owned())
}

pub fn cache_dir() -> Option<PathBuf> {
    Some(local_home()?.join("cache"))
}

pub fn root() -> Option<PathBuf> {
    Some(env::current_exe().ok()?.parent()?.parent()?.to_owned())
}

pub fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(windows)]
    path.is_file()
}

#[cfg(windows)]
pub fn short_path(path: PathBuf) -> PathBuf {
    use std::{
        ffi::OsString,
        os::windows::ffi::{OsStrExt, OsStringExt},
    };
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut short = vec![0u16; 32768];
    let len = unsafe { GetShortPathNameW(wide.as_ptr(), short.as_mut_ptr(), short.len() as u32) }
        as usize;
    if len > 0 && len < short.len() {
        PathBuf::from(OsString::from_wide(&short[..len]))
    } else {
        path
    }
}

#[cfg(windows)]
pub fn dll_search_path(path: &Path) -> Result<PathBuf, String> {
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    if !path.as_os_str().as_encoded_bytes().contains(&b';') {
        return Ok(path);
    }
    let alias = short_path(path);
    if alias.as_os_str().as_encoded_bytes().contains(&b';') {
        return Err(
            "Windows could not resolve the library path. Use a folder without semicolons.".into(),
        );
    }
    Ok(alias)
}

pub fn find_tool(root: &Path, name: &str) -> Option<PathBuf> {
    if !name.starts_with(|c: char| c.is_ascii_alphanumeric())
        || name.contains("..")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return None;
    }
    let filename = format!("{name}{}", env::consts::EXE_SUFFIX);
    let bundled = root.join("tools/bin").join(&filename);
    if executable(&bundled) {
        return Some(bundled);
    }
    #[cfg(unix)]
    {
        let path = env::var_os("PATH").unwrap_or_default();
        env::split_paths(&path)
            .filter(|p| p.is_absolute())
            .chain(
                [
                    "/opt/homebrew/bin",
                    "/usr/local/bin",
                    "/usr/bin",
                    "/opt/local/bin",
                    "/Applications/MKVToolNix.app/Contents/MacOS",
                ]
                .into_iter()
                .map(PathBuf::from),
            )
            .map(|p| p.join(&filename))
            .find(|p| executable(p))
    }
    #[cfg(windows)]
    None
}

pub fn tool(name: &str) -> PathBuf {
    root()
        .and_then(|r| find_tool(&r, name))
        .unwrap_or_else(|| PathBuf::from(name))
}

pub trait CommandWindow {
    fn hidden(&mut self) -> &mut Self;
}

impl CommandWindow for Command {
    fn hidden(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            self.creation_flags(0x08000000);
            let exe = Path::new(self.get_program());
            if exe.is_absolute()
                && let Some(dir) = exe.parent()
                && dir.as_os_str().as_encoded_bytes().contains(&b';')
            {
                let short = short_path(dir.to_owned());
                if !short.as_os_str().as_encoded_bytes().contains(&b';') {
                    let mut search = short.into_os_string();
                    if let Some(path) = env::var_os("PATH").filter(|p| !p.is_empty()) {
                        search.push(";");
                        search.push(path);
                    }
                    self.env("PATH", search);
                } else if dir.ends_with("tools/bin") {
                    self.current_dir(dir.to_owned());
                }
            }
        }
        self
    }
}

#[cfg(windows)]
pub fn session(path: &OsStr) -> Result<File, String> {
    let token = path
        .to_str()
        .and_then(|p| p.strip_prefix(r"\\.\pipe\hephaestus-"));
    if !token.is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Err("Invalid session pipe.".into());
    }
    File::options()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| e.to_string())
}

#[cfg(unix)]
pub fn session(path: &OsStr) -> Result<File, String> {
    use std::os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    };
    if path != "inherited" {
        return Err("Expected an inherited Automation socket.".into());
    }
    let fd = std::io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map_err(|e| e.to_string())?;
    let socket = UnixStream::from(fd);
    if !socket.peer_addr().is_ok_and(|a| a.is_unnamed())
        || !socket.local_addr().is_ok_and(|a| a.is_unnamed())
    {
        return Err("Automation requires a private socket pair.".into());
    }
    Ok(File::from(OwnedFd::from(socket)))
}

pub fn background_session(name: &OsStr, stream: &File) -> Result<File, String> {
    #[cfg(unix)]
    {
        let _ = name;
        stream.try_clone().map_err(|e| e.to_string())
    }
    #[cfg(windows)]
    {
        let _ = stream;
        let mut path = name.to_owned();
        path.push("-background");
        File::options()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| e.to_string())
    }
}

#[cfg(unix)]
pub mod pixels;
