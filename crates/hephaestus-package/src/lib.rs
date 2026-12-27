mod inspection;
#[cfg(windows)]
mod legacy;
mod provider;
mod retired;
pub use inspection::inspect_offline;
pub use provider::import_cuda;
#[cfg(windows)]
pub mod host;
#[cfg(unix)]
#[path = "host_unix.rs"]
pub mod host;
use hephaestus_platform::{CommandWindow, PROGRAM};
use ring::digest::{Context, SHA256};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::NamedTempFile;

pub const MAGIC: &[u8; 8] = b"HEPHRES1";
pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    pub executable: String,
    pub files: Vec<Asset>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub packs: BTreeMap<String, String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Asset {
    pub path: String,
    pub modules: Vec<String>,
    pub hash: String,
    pub size: u64,
    pub offset: u64,
    pub packed: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(flatten)]
    pub unsupported: BTreeMap<String, serde_json::Value>,
}

pub const QUALITY_MODEL: &str = "providers/separator/models/quality/bs-roformer.ckpt";
pub const QUALITY_SHA256: &str =
    "5b84f37e8d444c8cb30c79d77f613a41c05868ff9c9ac6c7049c00aefae115aa";

pub fn source_matches(src: &mut File, expected: &str) -> Result<bool> {
    let mut hash = Context::new(&SHA256);
    let mut buffer = vec![0; 256 * 1024];
    loop {
        let n = src.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    src.rewind()?;
    Ok(hex::encode(hash.finish().as_ref()) == expected)
}

const LAUNCHER: &str = "automation/autoload/kite.Hephaestus.lua";
fn desktop_file(path: &str) -> Option<&str> {
    path.strip_prefix("tools/desktop/").filter(|name| {
        matches!(
            *name,
            "Hephaestus"
                | "Hephaestus.exe"
                | "Hephaestus.app/Contents/MacOS/hephaestus"
                | "Hephaestus.app/Contents/Info.plist"
                | "Hephaestus.app/Contents/Resources/Hephaestus.icns"
        )
    })
}

fn desktop_executable(name: &str) -> bool {
    desktop_file(name).is_some_and(|file| file == "Hephaestus" || file.ends_with("/MacOS/hephaestus"))
}

fn write_target(name: &str, path: &Path, bytes: &[u8]) -> Result<()> {
    atomic(path, bytes)?;
    if desktop_executable(name) {
        executable(path)?;
    }
    Ok(())
}

const LOCATION: &str = "Hephaestus/location.txt";
const SETTINGS: &str = "config/kite.Automatons.json";
const TOOL_SETTINGS: &str = "config/kite.settings.json";

fn legacy_version(state: &serde_json::Value) -> bool {
    cfg!(windows) && matches!(state["version"].as_str(), Some("2.2.0" | "2.2.1"))
}

pub fn legacy_install(home: &Path) -> bool {
    load_object(&home.join("native.json")).is_ok_and(|state| legacy_version(&state))
}

pub fn installed_modules(home: &Path) -> BTreeSet<String> {
    let state = load_object(&home.join("native.json")).unwrap_or_default();
    serde_json::from_value(state["modules"].clone()).unwrap_or_default()
}

fn redirected(m: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & 0x400 != 0
    }
    #[cfg(unix)]
    m.is_symlink()
}

fn ordinary(home: &Path, path: &Path) -> Result<bool> {
    let Ok(relative) = path.strip_prefix(home) else {
        return Ok(false);
    };
    let mut cursor = home.to_path_buf();
    let mut components = relative.components();
    loop {
        let metadata = match fs::symlink_metadata(&cursor) {
            Ok(metadata) => metadata,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        if redirected(&metadata) || (metadata.is_dir() && cursor.join(".git").try_exists()?) {
            return Ok(false);
        }
        match components.next() {
            Some(std::path::Component::Normal(part)) if metadata.is_dir() => cursor.push(part),
            Some(_) => return Ok(false),
            None => return Ok(true),
        }
    }
}

pub const MODULES: [&str; 7] = [
    "blur", "drawing", "mask", "motion", "muxing", "timing", "warp",
];

pub fn valid_target(path: &str) -> bool {
    path.is_ascii()
        && path.len() < 256
        && path.split('/').all(|part| {
            let name = part.split('.').next().unwrap_or("").to_ascii_uppercase();
            !part.is_empty()
                && !part.ends_with(['.', ' '])
                && (!part.starts_with('.') || (part == ".libs" && path.contains("/site-packages/")))
                && !part.contains([':', '\\', '<', '>', '"', '|', '?', '*'])
                && !part.bytes().any(|b| b < 32)
                && !["CON", "PRN", "AUX", "NUL"].contains(&name.as_str())
                && !(name.len() == 4
                    && (name.starts_with("COM") || name.starts_with("LPT"))
                    && name.as_bytes()[3].is_ascii_digit())
        })
        && [
            "libs/",
            "models/",
            "providers/cuda/",
            "providers/separator/",
            "providers/muxing/",
            "aegisub/",
            "tools/",
            "licenses/",
            "automation/include/",
            "automation/autoload/",
        ]
        .iter()
        .any(|p| path.starts_with(p))
}

fn supported(manifest: &Manifest) -> Result<()> {
    match manifest.files.iter().find(|f| !f.unsupported.is_empty()) {
        Some(file) => Err(format!("Unsupported resource entry: {}", file.path).into()),
        None => Ok(()),
    }
}

pub fn validate(manifest: &Manifest, embedded_size: u64) -> Result<()> {
    supported(manifest)?;
    layout(manifest, embedded_size)
}

fn layout(manifest: &Manifest, embedded_size: u64) -> Result<()> {
    if manifest.version.is_empty() || manifest.files.is_empty() || manifest.files.len() > 65_536 {
        return Err("Invalid resource manifest.".into());
    }
    if !manifest.packs.is_empty() {
        return Err("Only local resources are supported.".into());
    }
    let mut paths = BTreeSet::new();
    let mut embedded_end = 0;
    for file in &manifest.files {
        if !valid_target(&file.path)
            || !paths.insert(file.path.to_ascii_lowercase())
            || file.hash.len() != 64
            || !file
                .hash
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || file.modules.iter().any(|m| !MODULES.contains(&m.as_str()))
            || file.size > 8u64 << 30
            || (file.packed == 0) != (embedded_size == 0)
            || file.url.is_some()
            || file.pack.is_some()
        {
            return Err(format!("Invalid resource entry: {}", file.path).into());
        }
        let end = &mut embedded_end;
        if file.offset != *end {
            return Err("Invalid release archive index.".into());
        }
        *end = file
            .offset
            .checked_add(file.packed)
            .ok_or("Invalid release archive index.")?;
    }
    if embedded_end != embedded_size {
        return Err("Invalid embedded resource size.".into());
    }
    Ok(())
}

fn at<const N: usize>(file: &mut File, at: u64) -> io::Result<[u8; N]> {
    file.seek(SeekFrom::Start(at))?;
    let mut bytes = [0; N];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub fn executable_hash(file: &mut File, size: u64) -> Result<String> {
    let magic = at::<4>(file, 0)?;
    if &magic == b"\x7fELF" || mach_o(magic) {
        if size < 64 || size > file.metadata()?.len() {
            return Err("Invalid executable length.".into());
        }
        file.rewind()?;
        return Ok(blake3::Hasher::new()
            .update_reader(file.take(size))?
            .finalize()
            .to_hex()
            .to_string());
    }
    let pe = u32::from_le_bytes(at(file, 60)?) as u64;
    if !magic.starts_with(b"MZ")
        || at::<6>(file, pe)? != *b"PE\0\0\x64\x86"
        || at::<2>(file, pe + 24)? != [11, 2]
        || pe + 24 + 152 > size
        || size > file.metadata()?.len()
    {
        return Err("Expected a Windows x64 PE executable.".into());
    }
    let mut hash = blake3::Hasher::new();
    let mut pos = 0;
    for (start, length) in [(pe + 24 + 64, 4), (pe + 24 + 112 + 32, 8), (size, 0)] {
        file.seek(SeekFrom::Start(pos))?;
        hash.update_reader(file.take(start - pos))?;
        pos = start + length;
    }
    Ok(hash.finalize().to_hex().to_string())
}

pub fn mach_o(magic: [u8; 4]) -> bool {
    matches!(
        u32::from_be_bytes(magic),
        0xcffaedfe | 0xcafebabe | 0xcafebabf
    )
}

#[cfg(windows)]
const PROGRAM_SUFFIX: &str = ".exe";
#[cfg(unix)]
const PROGRAM_SUFFIX: &str = ".bin";

const SIDECAR: &str = "hephaestus.resources";

struct Archive {
    file: File,
    source: Option<PathBuf>,
    data: u64,
    stamp: String,
    manifest: Manifest,
}

impl Archive {
    fn open(path: &Path) -> Result<Self> {
        Self::open_with_key(
            path,
            option_env!("HEPHAESTUS_RELEASE_PUBLIC_KEY").ok_or(
                "The release verification key was not configured when building this executable.",
            )?,
        )
    }

    fn open_with_key(path: &Path, public_key: &str) -> Result<Self> {
        let mut file = File::open(path)?;
        let resources = path.with_file_name(SIDECAR);
        let detached = mach_o(at(&mut file, 0)?) || resources.try_exists()?;
        if detached {
            let meta = resources.symlink_metadata()?;
            if !meta.is_file() || redirected(&meta) {
                return Err("Invalid resource package.".into());
            }
            file = File::open(resources)?;
        }
        let end = file.metadata()?.len();
        let mut ends = vec![end];
        if at::<2>(&mut file, 0)? == *b"MZ" {
            let pe = u32::from_le_bytes(at(&mut file, 60)?) as u64;
            if at::<4>(&mut file, pe)? == *b"PE\0\0" && at::<2>(&mut file, pe + 24)? == [11, 2] {
                let cert = u32::from_le_bytes(at(&mut file, pe + 24 + 112 + 32)?) as u64;
                if cert > 32 && cert < end {
                    ends.extend((0..8).map(|pad| cert - pad));
                }
            }
        }
        let footer_end = ends
            .into_iter()
            .find(|n| *n >= 96 && at::<8>(&mut file, n - 8).is_ok_and(|m| &m == MAGIC))
            .ok_or("This executable has no signed resource package.")?;
        let data = u64::from_le_bytes(at(&mut file, footer_end - 32)?);
        let packed = u64::from_le_bytes(at(&mut file, footer_end - 24)?);
        let size = u64::from_le_bytes(at(&mut file, footer_end - 16)?);
        let start = data.checked_add(packed).ok_or("Invalid package offset.")?;
        if size > 32 << 20
            || start.checked_add(size).and_then(|n| n.checked_add(96)) != Some(footer_end)
        {
            return Err("Invalid resource package size.".into());
        }
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = vec![0; size as usize];
        file.read_exact(&mut bytes)?;
        let mut sig = [0; 64];
        file.read_exact(&mut sig)?;
        let key = hex::decode(public_key)?;
        UnparsedPublicKey::new(&ED25519, key)
            .verify(&bytes, &sig)
            .map_err(|_| "Invalid resource manifest signature.")?;
        let manifest: Manifest = serde_json::from_slice(&bytes)?;
        validate(&manifest, packed)?;
        if (data == 0) != detached || (packed == 0 && !detached) {
            return Err("Unexpected package layout.".into());
        }
        let hash = if detached {
            let mut exe = File::open(path)?;
            let len = exe.metadata()?.len();
            executable_hash(&mut exe, len)?
        } else {
            executable_hash(&mut file, data)?
        };
        if hash != manifest.executable {
            return Err("The executable does not match the signed manifest.".into());
        }
        let source = if packed == 0 {
            let absolute = std::path::absolute(path)?;
            Some(
                absolute
                    .parent()
                    .and_then(Path::parent)
                    .ok_or("Invalid portable folder.")?
                    .to_path_buf(),
            )
        } else {
            None
        };
        Ok(Self {
            file,
            source,
            data,
            stamp: blake3::hash(&bytes).to_hex().to_string(),
            manifest,
        })
    }
}

fn verify(file: &Path, asset: &Asset) -> Result<bool> {
    verify_with(file, asset, &InstallProgress::default())
}

fn verify_with(file: &Path, asset: &Asset, progress: &InstallProgress) -> Result<bool> {
    if !file.is_file()
        || redirected(&file.symlink_metadata()?)
        || file.metadata()?.len() != asset.size
    {
        return Ok(false);
    }
    Ok(blake3::Hasher::new()
        .update_reader(progress.reader(File::open(file)?))?
        .finalize()
        .to_hex()
        .as_str()
        == asset.hash)
}

#[cfg(unix)]
fn free_space(path: &Path) -> Result<u64> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let name = CString::new(path.as_os_str().as_bytes())?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(name.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let stats = unsafe { stats.assume_init() };
    Ok((stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64))
}

#[cfg(windows)]
fn free_space(path: &Path) -> Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    if unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            name.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(free)
}

#[cfg(unix)]
pub fn active_release_lock() -> Result<Option<File>> {
    let Some(root) = hephaestus_platform::root() else {
        return Ok(None);
    };
    if root.parent().and_then(Path::file_name) != Some(std::ffi::OsStr::new("releases"))
        || !root
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|id| valid_release(id))
    {
        return Ok(None);
    }
    let dir = File::open(root)?;
    dir.try_lock_shared()
        .map_err(|_| "An update is retiring this release. Reopen Hephaestus.")?;
    Ok(Some(dir))
}

pub fn cleanup_pending(home: &Path) -> bool {
    load_object(&home.join("native.json"))
        .is_ok_and(|state| state["retired"].as_array().is_some_and(|a| !a.is_empty()))
}

fn active_archive(home: &Path) -> Result<(PathBuf, serde_json::Value, Archive)> {
    let state = load_object(&home.join("native.json"))?;
    let id = release_id(&state).ok_or("Install Hephaestus before running Check.")?;
    let path = home.join("releases").join(id).join(PROGRAM);
    if !ordinary(home, &path)? {
        return Err("Invalid installed program location.".into());
    }
    let archive = Archive::open(&path)?;
    if !matches_selection(&state, &archive) {
        return Err("The installation record does not match this release.".into());
    }
    Ok((path, state, archive))
}

pub fn installed_program(home: &Path) -> Result<PathBuf> {
    active_archive(home).map(|(path, _, _)| path)
}

pub fn check_resources(home: &Path) -> Result<usize> {
    let (program, state, archive) = active_archive(home)?;
    let root = program
        .parent()
        .and_then(Path::parent)
        .ok_or("Invalid release path.")?;
    let modules = serde_json::from_value(state["modules"].clone())?;
    let selected = recorded_selection(&state, &modules);
    let managed = state["managed_host"].as_bool().unwrap_or(false);
    let gpu = state["cuda"].as_bool().unwrap_or(false);
    let mut count = 0;
    for asset in archive
        .manifest
        .files
        .iter()
        .filter(|f| included(f, &selected, managed, gpu))
    {
        let path = root.join(&asset.path);
        if !ordinary(root, &path)? || !verify(&path, asset)? {
            return Err(format!(
                "Missing or changed file: {}. Repair from the full offline package.",
                asset.path
            )
            .into());
        }
        if asset.path.starts_with("tools/bin/") && !hephaestus_platform::executable(&path) {
            return Err(format!("Missing execute permission: {}", asset.path).into());
        }
        count += 1;
    }
    Ok(count)
}

pub fn check_profile(home: &Path, profile: &Path) -> Result<usize> {
    let configured = default_home(profile)?;
    if configured.canonicalize()? != home.canonicalize()? {
        return Err(format!("This profile uses {}.", configured.display()).into());
    }
    let state = load_object(&home.join("native.json"))?;
    let files =
        previous_scripts(home, &state).ok_or("The installed file list could not be verified.")?;
    for (name, hash) in &files {
        let path = target(home, profile, name)?;
        if !path.is_file() {
            return Err(format!("Missing {}", path.display()).into());
        }
        if desktop_executable(name) && !hephaestus_platform::executable(&path) {
            return Err(format!("Missing execute permission: {}", path.display()).into());
        }
        if owned_script(name) {
            if path.extension().is_some_and(|x| x == "lua") && path.with_extension("moon").is_file()
            {
                return Err(format!(
                    "Conflicting script: {}",
                    path.with_extension("moon").display()
                )
                .into());
            }
            if blake3::hash(&fs::read(&path)?).to_hex().as_str() != hash {
                return Err(
                    format!("Different from the installed version: {}", path.display()).into(),
                );
            }
        }
    }
    Ok(files.len())
}

pub fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or("Invalid installation path.")?;
    fs::create_dir_all(parent)?;
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

fn load_object(path: &Path) -> Result<serde_json::Value> {
    if path.is_file() {
        let bytes = fs::read(path)?;
        let data: serde_json::Value =
            serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))?;
        if !data.is_object() {
            return Err(format!("Invalid configuration: {}", path.display()).into());
        }
        Ok(data)
    } else {
        Ok(serde_json::json!({}))
    }
}

#[derive(Serialize, Deserialize)]
struct Backup {
    path: String,
    existed: bool,
}

#[derive(Serialize, Deserialize)]
struct Journal {
    profile: PathBuf,
    files: Vec<Backup>,
    #[serde(default)]
    version: String,
}

fn check_path(base: &Path, path: &Path) -> Result<()> {
    if !path.starts_with(base) {
        return Err("Path outside the selected directory.".into());
    }
    for part in path.ancestors().take_while(|p| p.starts_with(base)) {
        match fs::symlink_metadata(part) {
            Ok(m) if redirected(&m) => {
                return Err(format!("Redirected installation path: {}", part.display()).into());
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

fn target(home: &Path, profile: &Path, name: &str) -> Result<PathBuf> {
    if matches!(name, "native.json" | SETTINGS | TOOL_SETTINGS) || desktop_file(name).is_some() {
        let dest = home.join(desktop_file(name).unwrap_or(name));
        check_path(home, &dest)?;
        return Ok(dest);
    }
    if name == LOCATION || name == LAUNCHER {
        let dest = profile.join(name);
        check_path(profile, &dest)?;
        return Ok(dest);
    }
    Err("Invalid profile resource path.".into())
}

fn recover(home: &Path, profile: &Path) -> Result<()> {
    let pending = home.join("native.pending");
    if !pending.exists() {
        return Ok(());
    }
    let journal: Journal = serde_json::from_reader(File::open(pending.join("restore.json"))?)?;
    if journal.version.is_empty() && legacy_install(home) {
        return Err("Finish the interrupted installation with the 2.2 installer first.".into());
    }
    if journal.profile != profile {
        return Err(format!(
            "Finish the interrupted activation for {} first.",
            journal.profile.display()
        )
        .into());
    }
    for (index, entry) in journal.files.iter().enumerate().rev() {
        let dest = match entry.path.as_str() {
            "hotkey.json" | "automation.json" => profile.join(&entry.path),
            name => target(home, profile, name)?,
        };
        if entry.existed {
            write_target(
                &entry.path,
                &dest,
                &fs::read(pending.join(index.to_string()))?,
            )?;
        } else if dest.is_file() {
            fs::remove_file(dest)?;
        }
    }
    discard_journal(home)
}

fn discard_journal(home: &Path) -> Result<()> {
    let cleanup = tempfile::Builder::new()
        .prefix(".finished-")
        .tempdir_in(home)?;
    fs::rename(home.join("native.pending"), cleanup.path().join("journal"))?;
    Ok(())
}

fn valid_release(id: &str) -> bool {
    id == "portable" || (id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn release_id(state: &serde_json::Value) -> Option<&str> {
    state["release"].as_str().filter(|id| valid_release(id))
}

pub fn initialize_portable(root: &Path, manifest: &Manifest) -> Result<()> {
    let home = root.join("Hephaestus");
    let release = home.join("releases/portable");
    let modules: BTreeSet<String> = MODULES.map(String::from).into();
    let profiles = bundled_profiles(manifest);
    let stamp = blake3::hash(&serde_json::to_vec(manifest)?)
        .to_hex()
        .to_string();
    let selection = variant_id(&stamp, &with_vocals(&modules, &profiles), false, false)?;
    let state = serde_json::json!({
        "release":"portable", "selection":selection, "version":manifest.version,
        "modules":modules, "vocal_profiles":profiles, "managed_host":false, "cuda":false
    });
    atomic(
        &home.join("native.json"),
        &serde_json::to_vec_pretty(&state)?,
    )?;
    for asset in manifest
        .files
        .iter()
        .filter(|file| owned_script(&file.path))
    {
        let dest = target(&home, root, &asset.path)?;
        write_target(&asset.path, &dest, &fs::read(release.join(&asset.path))?)?;
    }
    Ok(())
}

fn selection_id(stamp: &str, modules: &BTreeSet<String>) -> Result<String> {
    let mut hash = blake3::Hasher::new();
    hash.update(stamp.as_bytes());
    hash.update(&serde_json::to_vec(modules)?);
    Ok(hash.finalize().to_hex().to_string())
}

fn variant_id(stamp: &str, modules: &BTreeSet<String>, managed: bool, gpu: bool) -> Result<String> {
    let mut keys = modules.clone();
    if managed {
        keys.insert("+aegisub".into());
    }
    if gpu {
        keys.insert("+cuda".into());
    }
    selection_id(stamp, &keys)
}

fn cuda_in(manifest: &Manifest, home: &Path) -> bool {
    let folder = "providers/cuda";
    let names = ["onnxruntime", "onnxruntime_providers_cuda"].map(|name| {
        format!(
            "{folder}/{}{name}{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        )
    });
    names
        .iter()
        .all(|name| manifest.files.iter().any(|a| a.path == *name))
        || names.iter().all(|name| home.join(name).is_file())
}

fn bundled_cuda(manifest: &Manifest) -> bool {
    manifest.files.iter().any(|asset| {
        asset.path.starts_with("providers/cuda/")
            || asset.path.starts_with("providers/separator/accelerator/")
    })
}

fn bundled_profiles(manifest: &Manifest) -> BTreeSet<String> {
    VOCAL_PROFILES
        .iter()
        .filter(|id| {
            let prefix = format!("providers/separator/models/{id}/");
            manifest
                .files
                .iter()
                .any(|asset| asset.path.starts_with(&prefix))
        })
        .map(|id| id.to_string())
        .collect()
}

pub fn packaged_profiles() -> BTreeSet<String> {
    static PROFILES: std::sync::OnceLock<BTreeSet<String>> = std::sync::OnceLock::new();
    PROFILES
        .get_or_init(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| Archive::open(&p).ok())
                .map(|a| bundled_profiles(&a.manifest))
                .unwrap_or_default()
        })
        .clone()
}

pub const VOCAL_PROFILES: [&str; 2] = ["fast", "quality"];

fn vocal_profiles(state: &serde_json::Value, modules: &BTreeSet<String>) -> BTreeSet<String> {
    if let Some(profiles) = state["vocal_profiles"].as_array() {
        profiles
            .iter()
            .filter_map(|v| v.as_str())
            .filter(|s| VOCAL_PROFILES.contains(s))
            .map(str::to_owned)
            .collect()
    } else if modules.contains("timing") {
        VOCAL_PROFILES.map(str::to_owned).into()
    } else {
        BTreeSet::new()
    }
}

pub fn installed_vocal_profiles(home: &Path) -> BTreeSet<String> {
    let state = load_object(&home.join("native.json")).unwrap_or_default();
    vocal_profiles(&state, &installed_modules(home))
}

fn with_vocals(modules: &BTreeSet<String>, profiles: &BTreeSet<String>) -> BTreeSet<String> {
    let mut selection = modules.clone();
    selection.extend(profiles.iter().map(|profile| format!("+vocals-{profile}")));
    selection
}

fn recorded_selection(state: &serde_json::Value, modules: &BTreeSet<String>) -> BTreeSet<String> {
    if state["vocal_profiles"].is_array() {
        with_vocals(modules, &vocal_profiles(state, modules))
    } else {
        modules.clone()
    }
}

fn included(a: &Asset, selected: &BTreeSet<String>, host: bool, gpu: bool) -> bool {
    let voice = if a.path.starts_with("providers/separator/models/fast/") {
        selected.contains("+vocals-fast")
    } else if a.path.starts_with("providers/separator/models/quality/") {
        selected.contains("+vocals-quality")
    } else if a.path.starts_with("providers/separator/") {
        selected.contains("+vocals-quality")
    } else {
        true
    };
    voice
        && (host || !a.path.starts_with("aegisub/"))
        && (gpu
            || !(a.path.starts_with("providers/cuda/")
                || a.path.starts_with("providers/separator/accelerator/")))
        && (a.modules.is_empty()
            || a.modules.iter().any(|m| selected.contains(m))
            || (a.path.starts_with("providers/cuda/")
                && (selected.contains("+vocals-fast") || selected.contains("+vocals-quality"))))
}

pub struct InstallSize {
    pub required: u64,
    pub available: u64,
}

pub fn install_size(
    home: &Path,
    _profile: &Path,
    modules: &BTreeSet<String>,
    vocals: &BTreeSet<String>,
    managed: bool,
    device: &str,
) -> Result<InstallSize> {
    let exe = std::env::current_exe()?;
    let ar = Archive::open(&exe)?;
    supported(&ar.manifest)?;
    let gpu = bundled_cuda(&ar.manifest)
        && cuda_in(&ar.manifest, home)
        && (device == "cuda" || device == "auto" && hephaestus_platform::cuda::available());
    let mut selected = with_vocals(modules, vocals);
    selected.extend(installed_modules(home));
    let folder = home
        .ancestors()
        .find(|p| p.is_dir())
        .ok_or("Installation drive is unavailable.")?;
    let assets = ar
        .manifest
        .files
        .iter()
        .filter(|a| included(a, &selected, managed, gpu));
    let required = required_bytes(&exe, &ar, assets)?;
    Ok(InstallSize {
        required,
        available: free_space(folder)?,
    })
}

fn matches_selection(state: &serde_json::Value, archive: &Archive) -> bool {
    let Ok(modules) = serde_json::from_value::<BTreeSet<String>>(state["modules"].clone()) else {
        return false;
    };
    if modules.is_empty() || !modules.iter().all(|m| MODULES.contains(&m.as_str())) {
        return false;
    }
    let selection = variant_id(
        &archive.stamp,
        &recorded_selection(state, &modules),
        state["managed_host"].as_bool().unwrap_or(false),
        state["cuda"].as_bool().unwrap_or(false),
    );
    state["version"].as_str() == Some(archive.manifest.version.as_str())
        && selection.is_ok_and(|id| {
            state["selection"].as_str().or_else(|| release_id(state)) == Some(id.as_str())
        })
}

fn previous_scripts(home: &Path, state: &serde_json::Value) -> Option<BTreeMap<String, String>> {
    let release = home.join("releases").join(release_id(state)?);
    let archive = Archive::open(&release.join(PROGRAM)).ok()?;
    if !matches_selection(state, &archive) {
        return None;
    }
    let modules: BTreeSet<String> = serde_json::from_value(state["modules"].clone()).ok()?;
    Some(
        archive
            .manifest
            .files
            .into_iter()
            .filter(|f| {
                owned_script(&f.path)
                    && (f.modules.is_empty() || f.modules.iter().any(|m| modules.contains(m)))
            })
            .map(|f| (f.path, f.hash))
            .collect(),
    )
}

fn owned_script(name: &str) -> bool {
    name == LAUNCHER || desktop_file(name).is_some()
}

fn replaceable_script(
    baseline: &BTreeMap<String, String>,
    name: &str,
    bytes: &[u8],
) -> Result<bool> {
    if baseline
        .get(name)
        .is_some_and(|hash| blake3::hash(bytes).to_hex().as_str() == hash)
    {
        return Ok(true);
    }
    if !owned_script(name) {
        return Ok(false);
    }
    let digest = hex::encode(ring::digest::digest(&ring::digest::SHA256, bytes));
    if include_str!("kite-scripts.sha256")
        .lines()
        .any(|line| line.split_once('\t') == Some((name, digest.as_str())))
    {
        return Ok(true);
    }
    Err(format!("A different copy of {name} is in the Aegisub profile. Move it to a backup folder and run the installer again.").into())
}

fn check_scripts(
    home: &Path,
    profile: &Path,
    previous: &serde_json::Value,
    files: &[&Asset],
) -> Result<BTreeMap<String, String>> {
    let baseline = previous_scripts(home, previous).unwrap_or_default();
    for asset in files.iter().filter(|f| owned_script(&f.path)) {
        let path = target(home, profile, &asset.path)?;
        if path.extension().is_some_and(|x| x == "lua") && path.with_extension("moon").is_file() {
            return Err(format!(
                "Conflicting script: {}",
                path.with_extension("moon").display()
            )
            .into());
        }
        if path.is_file() && !verify(&path, asset)? {
            replaceable_script(&baseline, &asset.path, &fs::read(&path)?)?;
        }
    }
    Ok(baseline)
}

fn deploy(
    home: &Path,
    profile: &Path,
    version: &Path,
    files: &[&Asset],
    device: &str,
    baseline: &BTreeMap<String, String>,
    state: &[u8],
) -> Result<()> {
    let mut actions = Vec::new();
    for asset in files.iter().filter(|f| owned_script(&f.path)) {
        let dest = target(home, profile, &asset.path)?;
        if !verify(&dest, asset)? {
            actions.push((asset.path.clone(), fs::read(version.join(&asset.path))?));
        } else if desktop_executable(&asset.path) && !hephaestus_platform::executable(&dest) {
            executable(&dest)?;
        }
    }
    let local = profile.join("Hephaestus");
    if local != home && local.canonicalize().ok() != home.canonicalize().ok() {
        if local.join("native.json").try_exists()? {
            return Err("This folder already has a local Hephaestus installation.".into());
        }
        let absolute = home
            .to_str()
            .filter(|s| !s.contains(['\r', '\n']))
            .ok_or("Invalid Hephaestus folder.")?;
        actions.push((LOCATION.into(), absolute.as_bytes().to_vec()));
    }
    let name = SETTINGS;
    let path = target(home, profile, name)?;
    let mut config = load_object(&path)?;
    #[cfg(windows)]
    if legacy_install(home) {
        legacy::settings(home, profile, &mut config, &mut actions)?;
    }
    config["version"] = 1.into();
    config.as_object_mut().unwrap().remove("home");
    if device != "installed" {
        config["device"] = device.into();
    } else if config["device"] == "directml" {
        config["device"] = "cpu".into();
    } else if !matches!(config["device"].as_str(), Some("auto" | "cpu" | "cuda")) {
        config["device"] = "auto".into();
    }
    actions.push((name.into(), serde_json::to_vec_pretty(&config)?));
    actions.push(("native.json".into(), state.to_owned()));
    let stage = tempfile::Builder::new()
        .prefix(".activate-")
        .tempdir_in(home)?;
    let mut changed = Vec::new();
    let mut entries = Vec::new();
    for (name, bytes) in actions {
        let dest = target(home, profile, &name)?;
        let old = match fs::read(&dest) {
            Ok(data) => Some(data),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        if old.as_ref() == Some(&bytes) {
            continue;
        }
        if let Some(original) = &old {
            if owned_script(&name) && !replaceable_script(baseline, &name, original)? {
                continue;
            }
            let mut backup = File::create(stage.path().join(entries.len().to_string()))?;
            backup.write_all(original)?;
            backup.sync_all()?;
        }
        entries.push(Backup {
            path: name.clone(),
            existed: old.is_some(),
        });
        changed.push((name, dest, bytes));
    }
    if changed.is_empty() {
        return Ok(());
    }
    atomic(
        &stage.path().join("restore.json"),
        &serde_json::to_vec(&Journal {
            profile: profile.into(),
            files: entries,
            version: env!("CARGO_PKG_VERSION").into(),
        })?,
    )?;
    fs::rename(stage.path(), home.join("native.pending"))?;
    for (name, dest, bytes) in changed {
        if let Err(write_error) = write_target(&name, &dest, &bytes) {
            if let Err(rollback_error) = recover(home, profile) {
                return Err(format!(
                    "Could not write {}: {write_error}. Rollback failed: {rollback_error}",
                    dest.display()
                )
                .into());
            }
            return Err(write_error);
        }
    }
    discard_journal(home)
}
fn complete(
    path: &Path,
    stamp: &str,
    files: &[&Asset],
    progress: &InstallProgress,
) -> Result<bool> {
    let program = path.join(PROGRAM);
    check_path(path, &program)?;
    if !hephaestus_platform::executable(&program) {
        return Ok(false);
    }
    match Archive::open(&program) {
        Ok(archive) if archive.stamp == stamp => {}
        Err(error)
            if error.downcast_ref::<io::Error>().is_some_and(|err| {
                !matches!(
                    err.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::UnexpectedEof
                )
            }) =>
        {
            return Err(error);
        }
        _ => return Ok(false),
    }
    for (index, asset) in files.iter().enumerate() {
        progress.check()?;
        if index % 16 == 0 {
            progress.report(
                "Checking installed files".into(),
                index as u64,
                files.len() as u64,
            );
        }
        let dest = path.join(&asset.path);
        check_path(path, &dest)?;
        if (asset.path.starts_with("tools/bin/") && !hephaestus_platform::executable(&dest))
            || !verify_with(&dest, asset, progress)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn verify_startup(version: &Path) -> Result<()> {
    let program = version.join(PROGRAM).canonicalize()?;
    let check = Command::new(program)
        .arg("--help")
        .hidden()
        .output()
        .map_err(|error| format!("Could not start the installed executable: {error}"))?;
    if !check.status.success() {
        return Err(format!(
            "The installed executable failed its startup check ({}).",
            check.status
        )
        .into());
    }
    Ok(())
}

pub fn executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(windows)]
    let _ = path;
    Ok(())
}

fn required_bytes<'a>(
    program: &Path,
    archive: &Archive,
    entries: impl Iterator<Item = &'a Asset>,
) -> Result<u64> {
    let extra = if archive.data == 0 {
        archive.file.metadata()?.len()
    } else {
        0
    };
    let mut total = program
        .metadata()?
        .len()
        .checked_add(extra)
        .ok_or("Package size overflow.")?;
    for file in entries {
        total = total
            .checked_add(file.size)
            .ok_or("Package size overflow.")?;
    }
    Ok(total)
}

struct InstallWork {
    files: tempfile::TempDir,
    _owner: tempfile::TempDir,
}

impl InstallWork {
    fn recover(parent: &Path, key: &str) -> Result<()> {
        let dir = parent.join(format!(".install-{key}"));
        match fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
            Ok(_) => {}
        }
        if !ordinary(&dir, &dir)? || !dir.is_dir() {
            return Err("The installation work directory has been replaced.".into());
        }
        let owner = dir.join(format!("owner-{key}"));
        if ordinary(&dir, &owner)? && owner.is_file() && owner.metadata()?.len() == 0 {
            let files = dir.join("files");
            if ordinary(&dir, &files)? {
                fs::remove_dir_all(files)?;
            }
            fs::remove_file(owner)?;
        }
        fs::remove_dir(dir)?;
        Ok(())
    }

    fn new(parent: &Path, key: &str) -> Result<Self> {
        let owner = tempfile::Builder::new()
            .prefix(&format!(".install-{key}"))
            .rand_bytes(0)
            .tempdir_in(parent)?;
        File::create_new(owner.path().join(format!("owner-{key}")))?;
        let files = tempfile::Builder::new()
            .prefix("files")
            .rand_bytes(0)
            .tempdir_in(owner.path())?;
        Ok(Self {
            files,
            _owner: owner,
        })
    }
}

fn work_key(lock: &mut File) -> Result<String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut key = [0; 16];
    if lock.metadata()?.len() >= key.len() as u64 {
        lock.read_exact(&mut key)?;
    } else {
        SystemRandom::new()
            .fill(&mut key)
            .map_err(|_| "Cannot identify the installation work directory.")?;
        lock.write_all(&key)?;
        lock.sync_all()?;
    }
    Ok(hex::encode(key))
}

fn install(args: &[OsString], progress: &InstallProgress) -> Result<()> {
    const USAGE: &str = "hephaestus install [--offline] [--progress-window] [--home DIRECTORY] [--aegisub DIRECTORY] [--modules all|drawing,warp,...] [--vocals none|fast|quality|fast,quality] [--host auto|existing] [--device auto|cpu|cuda|installed]";
    if matches!(args,[a] if a=="--help" || a=="-h") {
        println!("{USAGE}");
        return Ok(());
    }
    let (mut home, mut profile, mut modules) = (None, None, None);
    let mut offline = false;
    let mut vocals = None;
    let (mut host_mode, mut device) = ("auto", None);
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        if flag == "--offline" && !offline {
            offline = true;
            continue;
        }
        let val = it.next().ok_or(USAGE)?;
        match flag.to_str() {
            Some("--vocals") if vocals.is_none() => vocals = Some(val.to_str().ok_or(USAGE)?),
            Some("--host") => host_mode = val.to_str().ok_or(USAGE)?,
            Some("--device") => device = Some(val.to_str().ok_or(USAGE)?),
            Some("--home") if home.is_none() => home = Some(PathBuf::from(val)),
            Some("--aegisub") if profile.is_none() => profile = Some(PathBuf::from(val)),
            Some("--modules") if modules.is_none() => {
                modules = Some(val.to_str().ok_or(USAGE)?.to_owned())
            }
            _ => return Err(USAGE.into()),
        }
    }
    let profile = profile.or_else(hephaestus_platform::profile).ok_or(USAGE)?;
    let home = match home {
        Some(home) => home,
        None => default_home(&profile)?,
    };
    let home = std::path::absolute(home)?;
    let profile = std::path::absolute(profile)?;
    if home.parent().is_none() || profile.parent().is_none() {
        return Err(USAGE.into());
    }
    let managed = host::resolve(host_mode, &profile, &home)?;
    let exe = std::env::current_exe()?;
    let mut ar = Archive::open(&exe)?;
    supported(&ar.manifest)?;
    for path in [
        "native.lock",
        "native.json",
        "native.pending",
        "resources",
        "releases",
    ] {
        check_path(&home, &home.join(path))?;
    }
    target(&home, &profile, SETTINGS)?;
    target(&home, &profile, LOCATION)?;
    if home != profile.join("Hephaestus")
        && profile.join("Hephaestus/native.json").is_file()
        && home.canonicalize().ok() != profile.join("Hephaestus").canonicalize().ok()
    {
        return Err("This folder already has a local Hephaestus installation.".into());
    }
    fs::create_dir_all(&home)?;
    let mut options = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW).mode(0o600);
    }
    let mut lock = options
        .create(true)
        .read(true)
        .write(true)
        .open(home.join("native.lock"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if lock.metadata()?.nlink() != 1 {
            return Err("Invalid installation lock.".into());
        }
    }
    lock.try_lock()
        .map_err(|_| "Another installation is running.")?;
    let key = work_key(&mut lock)?;
    let releases = home.join("releases");
    let cache = home.join("resources");
    InstallWork::recover(&releases, &key)?;
    InstallWork::recover(&cache, &key)?;
    recover(&home, &profile)?;
    let old = load_object(&home.join("native.json"))?;
    let mut selected: BTreeSet<String> = serde_json::from_value(
        old.get("modules")
            .cloned()
            .unwrap_or_else(|| serde_json::json!([])),
    )?;
    let mut profiles = if vocals.is_none() {
        installed_vocal_profiles(&home)
    } else {
        BTreeSet::new()
    };
    let modules = modules.as_deref().unwrap_or("all");
    match (vocals, modules) {
        (None, "all") => profiles.extend(bundled_profiles(&ar.manifest)),
        (None | Some("none"), _) => {}
        (Some(value), _) => {
            for profile in value.split(',') {
                if !VOCAL_PROFILES.contains(&profile) {
                    return Err(USAGE.into());
                }
                profiles.insert(profile.into());
            }
        }
    }
    if modules == "all" {
        selected.extend(MODULES.map(String::from));
    } else {
        selected.extend(modules.split(',').map(String::from));
    }
    if !profiles.is_empty() && !selected.contains("timing") {
        return Err("Vocal separation requires the Timing tool.".into());
    }
    if selected.is_empty() || selected.iter().any(|s| !MODULES.contains(&s.as_str())) {
        return Err(USAGE.into());
    }
    let legacy = legacy_version(&old);
    #[cfg(windows)]
    let reuse_quality = legacy
        && !bundled_profiles(&ar.manifest).contains("quality")
        && vocal_profiles(&old, &selected).contains("quality")
        && profiles.remove("quality");
    let needs_provider = selected.contains("mask") || !profiles.is_empty();
    let can_cuda = cuda_in(&ar.manifest, &home)
        || (!needs_provider && selected.contains("motion") && !cfg!(target_os = "macos"));
    let device = match device {
        None | Some("installed") if legacy => {
            let config = target(&home, &profile, SETTINGS)?;
            let saved = config.try_exists()?;
            let previous = load_object(&if saved { config } else { profile.join(SETTINGS) })?;
            match previous["device"].as_str() {
                Some("cpu" | "directml") => "cpu",
                Some("cuda") if can_cuda && saved => "cuda",
                _ => "auto",
            }
        }
        Some(value) => value,
        None if old["cuda"].is_boolean() => "installed",
        None => "auto",
    };
    let gpu = match device {
        "cpu" => false,
        "installed" => old["cuda"]
            .as_bool()
            .ok_or("No installed compute device was found.")?,
        "auto" => bundled_cuda(&ar.manifest) && can_cuda && hephaestus_platform::cuda::available(),
        "cuda" if can_cuda => true,
        "cuda" => return Err("CUDA is not included in this package. Install the CUDA provider or select auto or cpu.".into()),
        _ => return Err(USAGE.into()),
    };
    if gpu && !can_cuda {
        return Err("The old CUDA provider is not in this package. Choose --device auto to continue on CPU.".into());
    }
    let gpu = gpu && bundled_cuda(&ar.manifest);
    let choices = with_vocals(&selected, &profiles);
    let files = ar
        .manifest
        .files
        .iter()
        .filter(|f| included(f, &choices, managed, gpu))
        .collect::<Vec<_>>();
    if let Some(missing) = profiles.difference(&bundled_profiles(&ar.manifest)).next() {
        return Err(format!("The {missing} vocal profile is not included in this package.").into());
    }
    for asset in &files {
        if owned_script(&asset.path) {
            target(&home, &profile, &asset.path)?;
        }
    }
    let baseline = check_scripts(&home, &profile, &old, &files)?;
    let selection = variant_id(&ar.stamp, &choices, managed, gpu)?;
    let mut release = selection.clone();
    fs::create_dir_all(&releases)?;
    fs::create_dir_all(&cache)?;
    if old["selection"].as_str() == Some(&selection)
        && let Some(active) = release_id(&old)
    {
        release = active.to_owned();
    }
    let mut version = releases.join(&release);
    if !complete(&version, &ar.stamp, &files, progress)? {
        if version.exists() {
            use ring::rand::{SecureRandom, SystemRandom};
            let mut nonce = [0u8; 32];
            SystemRandom::new()
                .fill(&mut nonce)
                .map_err(|_| "Cannot allocate a recovery version.")?;
            release = hex::encode(nonce);
            version = releases.join(&release);
        }
        if let Some(root) = ar.source.as_ref()
            && let Some(missing) = files.iter().find(|f| !root.join(&f.path).is_file())
        {
            return Err(format!(
                "Missing {}. Open the full offline package to add or repair tools.",
                missing.path
            )
            .into());
        }
        let release_work = InstallWork::new(&releases, &key)?;
        let stage = &release_work.files;
        let needed = required_bytes(&exe, &ar, files.iter().copied())?;
        let available = free_space(&home)?;
        if available < needed {
            return Err(format!(
                "Insufficient disk space. Required: {:.1} MB. Available: {:.1} MB.",
                needed as f64 / 1e6,
                available as f64 / 1e6
            )
            .into());
        }
        fs::create_dir(stage.path().join("bin"))?;
        let binary = stage.path().join(PROGRAM);
        fs::copy(&exe, &binary)?;
        executable(&binary)?;
        if ar.data == 0 {
            let resources = binary.with_file_name(SIDECAR);
            ar.file.rewind()?;
            let mut out = File::create_new(&resources)?;
            io::copy(&mut ar.file, &mut out)?;
            out.sync_all()?;
        }
        if Archive::open(&binary)?.stamp != ar.stamp {
            return Err("The copied resource package changed during installation.".into());
        }
        for (index, f) in files.iter().enumerate() {
            progress.check()?;
            if index % 16 == 0 {
                progress.report("Installing files".into(), index as u64, files.len() as u64);
            }
            let dest = stage.path().join(&f.path);
            fs::create_dir_all(dest.parent().unwrap())?;
            inspection::write_asset(
                &mut ar.file,
                ar.data,
                ar.source.as_deref(),
                f,
                Some(File::create_new(&dest)?),
                progress,
            )?;
            if f.path.starts_with("tools/bin/") || f.path.starts_with("providers/separator/bin/") {
                executable(&dest)?;
            }
        }
        progress.commit()?;
        progress.report("Activating installation".into(), 0, 0);
        fs::rename(stage.path(), &version)?;
        if let Err(error) = verify_startup(&version) {
            if let Err(cleanup) = fs::rename(&version, stage.path()) {
                return Err(format!(
                    "{error}\nCould not move {} back to staging: {cleanup}",
                    version.display()
                )
                .into());
            }
            return Err(error);
        }
    } else if old["release"].as_str() != Some(release.as_str()) {
        verify_startup(&version)?;
    }
    progress.commit()?;
    #[cfg(windows)]
    if reuse_quality {
        progress.report("Verifying the installed Quality model".into(), 0, 0);
        if !legacy::quality(&home, &old)? {
            eprintln!("The 2.2 Quality model is missing or damaged. Import a valid model to enable Quality.");
        }
    }
    progress.report("Activating installation".into(), 0, 0);
    let mut active = serde_json::json!({"release":release,"selection":selection,"version":ar.manifest.version,"modules":selected,"vocal_profiles":profiles,"managed_host":managed,"cuda":gpu});
    let pending = if legacy {
        Vec::new()
    } else {
        retired::pending(&releases, &release, &old)
    };
    if !pending.is_empty() {
        active["retired"] = serde_json::Value::Array(pending);
    }
    deploy(
        &home,
        &profile,
        &version,
        &files,
        device,
        &baseline,
        &serde_json::to_vec_pretty(&active)?,
    )?;
    if legacy {
        eprintln!("Hephaestus 2.2 files were preserved. Check the installation and import the matching CUDA provider if required.");
        println!("{}", serde_json::to_string(&active)?);
        return Ok(());
    }
    progress.report(
        "Removing verified files from previous installations".into(),
        0,
        0,
    );
    retired::collect(&home, &version, &old, &files).map_err(|e| {
        format!("The new version is installed. Run the installer again to finish removing the previous release. {e}")
    })?;
    if active.get("retired").is_some() {
        let remaining = retired::pending(&releases, &release, &old);
        if remaining.is_empty() {
            active.as_object_mut().unwrap().remove("retired");
        } else {
            active["retired"] = serde_json::Value::Array(remaining);
        }
        atomic(
            &home.join("native.json"),
            &serde_json::to_vec_pretty(&active)?,
        )?;
    }
    println!("{}", serde_json::to_string(&active)?);
    Ok(())
}

pub fn default_home(profile: &Path) -> Result<PathBuf> {
    let local = profile.join("Hephaestus");
    let link = target(&local, profile, LOCATION)?;
    if !local.join("native.json").try_exists()? && link.try_exists()? {
        if !link.is_file() || link.metadata()?.len() > 32768 {
            return Err("Invalid installation location.".into());
        }
        let path = PathBuf::from(fs::read_to_string(&link)?);
        if !path.is_absolute() || path.parent().is_none() || !path.join("native.json").is_file() {
            return Err("The custom Hephaestus folder is missing. Select it again or remove Hephaestus/location.txt.".into());
        }
        return Ok(path);
    }
    #[cfg(windows)]
    if !local.join("native.json").try_exists()?
        && let Some(home) = legacy::home(profile)
    {
        return Ok(home);
    }
    Ok(local)
}

#[derive(Default)]
pub struct InstallProgress {
    phase: std::sync::atomic::AtomicU8,
    display: std::sync::Mutex<(String, Option<f32>)>,
}

struct InstallReader<'a, R> {
    source: R,
    progress: &'a InstallProgress,
}

impl<R: Read> Read for InstallReader<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.progress.check().map_err(io::Error::other)?;
        self.source.read(buffer)
    }
}

impl InstallProgress {
    fn reader<R: Read>(&self, source: R) -> InstallReader<'_, R> {
        InstallReader {
            source,
            progress: self,
        }
    }

    pub fn cancel(&self) {
        let _ = self.phase.compare_exchange(
            0,
            1,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        );
    }

    pub fn can_cancel(&self) -> bool {
        self.phase.load(std::sync::atomic::Ordering::SeqCst) == 0
    }

    fn check(&self) -> Result<()> {
        if self.phase.load(std::sync::atomic::Ordering::SeqCst) == 1 {
            return Err("Installation cancelled.".into());
        }
        Ok(())
    }

    fn commit(&self) -> Result<()> {
        let _ = self.phase.compare_exchange(
            0,
            2,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        );
        self.check()
    }

    fn report(&self, label: String, done: u64, total: u64) {
        let fraction = (total > 0).then(|| (done.min(total) as f64 / total as f64) as f32);
        *self.display.lock().unwrap() = (label, fraction);
    }

    pub fn snapshot(&self) -> (String, Option<f32>) {
        if self.phase.load(std::sync::atomic::Ordering::SeqCst) == 1 {
            return ("Cancelling installation…".into(), None);
        }
        self.display.lock().unwrap().clone()
    }
}

pub fn run_with_progress(
    args: &[OsString],
    progress: &InstallProgress,
) -> std::result::Result<(), String> {
    install(args, progress).map_err(|e| e.to_string())
}

pub fn run(args: &[OsString]) -> std::result::Result<(), String> {
    run_with_progress(args, &InstallProgress::default())
}
