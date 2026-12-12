mod retired;
mod download;
pub mod host;
use flate2::read::DeflateDecoder;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    os::windows::process::CommandExt,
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

pub use download::{pack_name, valid_url};

pub fn installed_modules(home: &Path) -> BTreeSet<String> {
    let state = load_object(&home.join("native.json")).unwrap_or_default();
    serde_json::from_value(state["modules"].clone()).unwrap_or_default()
}

fn ordinary(home: &Path, path: &Path) -> Result<bool> {
    use std::os::windows::fs::MetadataExt;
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
        if metadata.file_attributes() & 0x400 != 0 || (metadata.is_dir() && cursor.join(".git").try_exists()?) {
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

fn valid_target(path: &str) -> bool {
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
    if manifest
        .packs
        .iter()
        .any(|(key, url)| !download::pack_name(key) || !download::valid_url(url))
    {
        return Err("Invalid release download.".into());
    }
    let mut paths = BTreeSet::new();
    let mut ends = BTreeMap::new();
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
            || file.packed == 0
            || file.url.as_ref().is_some_and(|url| {
                !download::valid_url(url)
                    || file.pack.is_some()
                    || file.offset != 0
                    || file.packed != file.size
            })
        {
            return Err(format!("Invalid resource entry: {}", file.path).into());
        }
        let end = match &file.pack {
            Some(pack) if manifest.packs.contains_key(pack) => ends.entry(pack).or_insert(0),
            Some(_) => return Err("Unknown release archive.".into()),
            None if file.url.is_none() => &mut embedded_end,
            None => continue,
        };
        if file.offset != *end {
            return Err("Invalid release archive index.".into());
        }
        *end = file.offset.checked_add(file.packed).ok_or("Invalid release archive index.")?;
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
    let pe = u32::from_le_bytes(at(file, 60)?) as u64;
    if at::<4>(file, pe)? != *b"PE\0\0"
        || at::<2>(file, pe + 24)? != [11, 2]
        || pe + 24 + 152 > size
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

struct Archive {
    file: File,
    data: u64,
    stamp: String,
    manifest: Manifest,
}

impl Archive {
    fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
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
        let key = hex::decode(option_env!("HEPHAESTUS_RELEASE_PUBLIC_KEY").ok_or(
            "The release verification key was not configured when building this executable.",
        )?)?;
        UnparsedPublicKey::new(&ED25519, key)
            .verify(&bytes, &sig)
            .map_err(|_| "Invalid resource manifest signature.")?;
        let manifest: Manifest = serde_json::from_slice(&bytes)?;
        layout(&manifest, packed)?;
        if executable_hash(&mut file, data)? != manifest.executable {
            return Err("The executable does not match the signed manifest.".into());
        }
        Ok(Self {
            file,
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
    if !file.is_file() || file.metadata()?.len() != asset.size {
        return Ok(false);
    }
    Ok(blake3::Hasher::new()
        .update_reader(progress.reader(File::open(file)?))?
        .finalize()
        .to_hex()
        .as_str()
        == asset.hash)
}

fn copy_limited(mut input: impl Read, target: &mut File, limit: u64) -> Result<()> {
    if io::copy(&mut input.by_ref().take(limit + 1), target)? != limit {
        return Err("Unexpected resource length.".into());
    }
    Ok(())
}

fn unpack(
    source: &mut File,
    data: u64,
    asset: &Asset,
    cache: &Path,
    work: &Path,
    progress: &InstallProgress,
) -> Result<PathBuf> {
    let cached = cache.join(&asset.hash);
    if verify_with(&cached, asset, progress)? {
        return Ok(cached);
    }
    let mut file = NamedTempFile::new_in(work)?;
    source.seek(SeekFrom::Start(data + asset.offset))?;
    copy_limited(
        progress.reader(DeflateDecoder::new(source.take(asset.packed))),
        file.as_file_mut(),
        asset.size,
    )?;
    if !verify_with(file.path(), asset, progress)? {
        return Err(format!("BLAKE3 mismatch: {}", asset.path).into());
    }
    file.as_file().sync_all()?;
    file.persist(&cached)?;
    Ok(cached)
}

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

pub fn cleanup_pending(home: &Path) -> bool {
    load_object(&home.join("native.json"))
        .is_ok_and(|state| state["retired"].as_array().is_some_and(|a| !a.is_empty()))
}

pub fn installed_program(home: &Path) -> Result<PathBuf> {
    let state = load_object(&home.join("native.json"))?;
    let id = release_id(&state).ok_or("Install Hephaestus before running Check.")?;
    let path = home.join("releases").join(id).join("bin/hephaestus.exe");
    if !ordinary(home, &path)? {
        return Err("Invalid installed program location.".into());
    }
    let archive = Archive::open(&path)?;
    if !matches_selection(&state, &archive) {
        return Err("The installation record does not match this release.".into());
    }
    Ok(path)
}

pub fn check_profile(home: &Path, profile: &Path) -> Result<usize> {
    let config = load_object(&profile.join("config/kite.Automatons.json"))?;
    let configured = Path::new(config["home"].as_str().ok_or("Missing Aegisub installation settings.")?);
    if configured.canonicalize()? != home.canonicalize()? {
        return Err(format!("This profile uses {}.", configured.display()).into());
    }
    let state = load_object(&home.join("native.json"))?;
    let files = previous_scripts(home, &state).ok_or("The installed file list could not be verified.")?;
    for (name, hash) in &files {
        let path = profile.join(name);
        if !path.is_file() {
            return Err(format!("Missing {}", path.display()).into());
        }
        if owned_script(name) {
            if path.with_extension("moon").is_file() {
                return Err(format!("Conflicting script: {}", path.with_extension("moon").display()).into());
            }
            if blake3::hash(&fs::read(&path)?).to_hex().as_str() != hash {
                return Err(format!("Different from the installed version: {}", path.display()).into());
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
}

fn target(home: &Path, profile: &Path, name: &str) -> Result<PathBuf> {
    if name == "native.json" {
        return Ok(home.join(name));
    }
    if name == "config/kite.Automatons.json" || name.starts_with("automation/") && valid_target(name)
    {
        let dest = profile.join(name);
        for part in dest.ancestors().take_while(|p| p.starts_with(profile)) {
            use std::os::windows::fs::MetadataExt;
            match fs::symlink_metadata(part) {
                Ok(m) if m.file_attributes() & 0x400 != 0 => return Err(format!("Redirected profile path: {}", part.display()).into()),
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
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
            atomic(&dest, &fs::read(pending.join(index.to_string()))?)?;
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

fn release_id(state: &serde_json::Value) -> Option<&str> {
    state["release"]
        .as_str()
        .filter(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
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

fn cuda_available() -> bool {
    use libloading::os::windows::Library;
    unsafe {
        let Ok(lib) = Library::load_with_flags("nvcuda.dll", 0x800) else {
            return false;
        };
        let Ok(init) = lib.get::<unsafe extern "system" fn(u32) -> i32>(b"cuInit\0") else {
            return false;
        };
        let Ok(count) =
            lib.get::<unsafe extern "system" fn(*mut i32) -> i32>(b"cuDeviceGetCount\0")
        else {
            return false;
        };
        let Ok(version) =
            lib.get::<unsafe extern "system" fn(*mut i32) -> i32>(b"cuDriverGetVersion\0")
        else {
            return false;
        };
        let (mut devices, mut driver) = (0, 0);
        init(0) == 0
            && count(&mut devices) == 0
            && devices > 0
            && version(&mut driver) == 0
            && driver >= 12000
    }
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
    } else if a.path.starts_with("providers/separator/")
        || a.pack
            .as_deref()
            .is_some_and(|p| p.starts_with("speech-runtime"))
    {
        selected.contains("+vocals-quality")
    } else {
        true
    };
    voice
        && (host || !a.path.starts_with("aegisub/"))
        && (gpu
            || !(a.path.starts_with("providers/cuda/")
                || a.path.starts_with("providers/separator/accelerator/")
                || a.pack
                    .as_deref()
                    .is_some_and(|p| p.starts_with("mask-cuda") || p.starts_with("speech-cuda"))))
        && (a.modules.is_empty() || a.modules.iter().any(|m| selected.contains(m))
            || (a.path.starts_with("providers/cuda/") && selected.contains("+vocals-fast")))
}

pub struct InstallSize {
    pub download: u64,
    pub required: u64,
    pub available: u64,
}

pub fn install_size(
    home: &Path,
    profile: &Path,
    modules: &BTreeSet<String>,
    vocals: &BTreeSet<String>,
    managed: bool,
    device: &str,
) -> Result<InstallSize> {
    use std::{os::windows::ffi::OsStrExt, ptr::null_mut};
    use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};
    use windows_sys::Win32::System::SystemServices::FILE_SUPPORTS_HARD_LINKS;
    let exe = std::env::current_exe()?;
    let ar = Archive::open(&exe)?;
    supported(&ar.manifest)?;
    let gpu = device == "cuda" || device == "auto" && cuda_available();
    let state = load_object(&home.join("native.json"))?;
    let mut selected = with_vocals(modules, vocals);
    selected.extend(installed_modules(home));
    let existing = download::Existing::new(home, profile, &state);
    let cache = home.join("resources");
    let folder = home
        .ancestors()
        .find(|p| p.is_dir())
        .ok_or("Installation drive is unavailable.")?;
    let wide: Vec<_> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut volume = [0; 32768];
    let mut flags = 0;
    let links = unsafe {
        GetVolumePathNameW(wide.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) != 0
            && GetVolumeInformationW(
                volume.as_ptr(),
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                &mut flags,
                null_mut(),
                0,
            ) != 0
            && flags & FILE_SUPPORTS_HARD_LINKS != 0
    };
    let mut missing = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut costs = Vec::new();
    let files: Vec<_> = ar
        .manifest
        .files
        .iter()
        .filter(|a| included(a, &selected, managed, gpu))
        .collect();
    for a in &files {
        let matches = |p: &Path| p.metadata().is_ok_and(|s| s.is_file() && s.len() == a.size);
        let known = !seen.insert(&a.hash) || matches(&cache.join(&a.hash));
        if !known && !existing.candidates(a).iter().any(|p| matches(p)) {
            missing.insert(a.hash.clone());
        }
        costs.push((a.size, known));
    }
    let cached = cache.is_dir() && {
        let hash = blake3::Hasher::new()
            .update_reader(File::open(&exe)?)?
            .finalize();
        cache.join(format!("{}.exe", hash.to_hex())).is_file()
    };
    let required = required_bytes(exe.metadata()?.len(), cached, links, costs.into_iter())?;
    let mut lock_key = [0u8; 16];
    let previous_key = File::open(home.join("native.lock"))
        .and_then(|mut f| f.read_exact(&mut lock_key))
        .is_ok();
    let key = if previous_key {
        hex::encode(lock_key)
    } else {
        String::new()
    };
    let partials = download::Partials::new(&cache, &key, &ar.stamp);
    let (download, scratch, saved) = download::costs(&ar.manifest, &files, &missing, &partials);
    Ok(InstallSize {
        download,
        required: required.saturating_sub(saved) + scratch,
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
        && selection.is_ok_and(|id| state["selection"].as_str().or_else(|| release_id(state)) == Some(id.as_str()))
}

fn previous_scripts(home: &Path, state: &serde_json::Value) -> Option<BTreeMap<String, String>> {
    let release = home.join("releases").join(release_id(state)?);
    let archive = Archive::open(&release.join("bin/hephaestus.exe")).ok()?;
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
                f.path.starts_with("automation/")
                    && (f.modules.is_empty() || f.modules.iter().any(|m| modules.contains(m)))
            })
            .map(|f| (f.path, f.hash))
            .collect(),
    )
}

fn owned_script(name: &str) -> bool {
    name == "automation/autoload/kite.Hephaestus.lua" || name.starts_with("automation/include/kite/")
}

fn replaceable_script(baseline: &BTreeMap<String, String>, name: &str, bytes: &[u8]) -> Result<bool> {
    if baseline.get(name).is_some_and(|hash| blake3::hash(bytes).to_hex().as_str() == hash) {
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

fn check_scripts(home: &Path, profile: &Path, previous: &serde_json::Value, files: &[&Asset]) -> Result<BTreeMap<String, String>> {
    let config = load_object(&target(home, profile, "config/kite.Automatons.json")?)?;
    let baseline = config["home"].as_str().map(Path::new)
        .filter(|other| other.is_absolute() && *other != home)
        .and_then(|other| previous_scripts(other, &load_object(&other.join("native.json")).ok()?))
        .or_else(|| previous_scripts(home, previous))
        .unwrap_or_default();
    for asset in files.iter().filter(|f| owned_script(&f.path)) {
        let path = target(home, profile, &asset.path)?;
        if path.with_extension("moon").is_file() {
            return Err(format!("Conflicting script: {}", path.with_extension("moon").display()).into());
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
    for asset in files.iter().filter(|f| f.path.starts_with("automation/")) {
        let dest = profile.join(&asset.path);
        if !verify(&dest, asset)? {
            actions.push((asset.path.clone(), fs::read(version.join(&asset.path))?));
        }
    }
    let name = "config/kite.Automatons.json";
    let path = profile.join(name);
    let mut config = load_object(&path)?;
    config["version"] = 1.into();
    config["home"] = serde_json::to_value(home)?;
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
            if name.starts_with("automation/") && !replaceable_script(baseline, &name, original)? {
                continue;
            }
            let mut backup = File::create(stage.path().join(entries.len().to_string()))?;
            backup.write_all(original)?;
            backup.sync_all()?;
        }
        entries.push(Backup {
            path: name,
            existed: old.is_some(),
        });
        changed.push((dest, bytes));
    }
    if changed.is_empty() {
        return Ok(());
    }
    atomic(
        &stage.path().join("restore.json"),
        &serde_json::to_vec(&Journal {
            profile: profile.into(),
            files: entries,
        })?,
    )?;
    fs::rename(stage.path(), home.join("native.pending"))?;
    for (dest, bytes) in changed {
        if let Err(write_error) = atomic(&dest, &bytes) {
            if let Err(rollback_error) = recover(home, profile) {
                return Err(format!(
                    "Could not write {}: {write_error}. Rollback failed: {rollback_error}",
                    dest.display()
                ).into());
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
    match Archive::open(&path.join("bin/hephaestus.exe")) {
        Ok(archive) if archive.stamp == stamp => {}
        Err(error) if error.downcast_ref::<io::Error>().is_some_and(|err| {
            !matches!(err.kind(), io::ErrorKind::NotFound | io::ErrorKind::UnexpectedEof)
        }) => return Err(error),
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
        if !verify_with(&path.join(&asset.path), asset, progress)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn verify_startup(version: &Path) -> Result<()> {
    let program = version.join("bin/hephaestus.exe").canonicalize()?;
    let check = Command::new(program)
        .arg("--help")
        .creation_flags(0x08000000)
        .output()
        .map_err(|error| format!("Windows could not start the installed executable: {error}"))?;
    if !check.status.success() {
        return Err(format!("The installed executable failed its startup check ({}).", check.status).into());
    }
    Ok(())
}

fn can_link(cache: &Path, stage: &Path) -> Result<bool> {
    let probe = NamedTempFile::new_in(cache)?;
    let link = stage.join(".hardlink");
    match fs::hard_link(probe.path(), &link) {
        Ok(()) => {
            fs::remove_file(link)?;
            Ok(true)
        }
        Err(_) => Ok(false),
    }
}

fn materialize(src: &Path, dest: &Path, links: bool) -> Result<()> {
    if !links || fs::hard_link(src, dest).is_err() {
        if free_space(dest.parent().ok_or("Invalid resource path.")?)? < src.metadata()?.len() {
            return Err("Insufficient space for a resource copy.".into());
        }
        fs::copy(src, dest)?;
    }
    Ok(())
}

fn required_bytes(
    program: u64,
    cached: bool,
    links: bool,
    entries: impl Iterator<Item = (u64, bool)>,
) -> Result<u64> {
    let mut total = if cached { 0 } else { program };
    if !links {
        total = total.checked_add(program).ok_or("Package size overflow.")?;
    }
    for (bytes, on_disk) in entries {
        if !on_disk {
            total = total.checked_add(bytes).ok_or("Package size overflow.")?;
        }
        if !links {
            total = total.checked_add(bytes).ok_or("Package size overflow.")?;
        }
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
        let owner = tempfile::Builder::new().prefix(&format!(".install-{key}"))
            .rand_bytes(0).tempdir_in(parent)?;
        File::create_new(owner.path().join(format!("owner-{key}")))?;
        let files = tempfile::Builder::new().prefix("files").rand_bytes(0).tempdir_in(owner.path())?;
        Ok(Self { files, _owner: owner })
    }
}

fn work_key(lock: &mut File) -> Result<String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut key = [0; 16];
    if lock.metadata()?.len() >= key.len() as u64 {
        lock.read_exact(&mut key)?;
    } else {
        SystemRandom::new().fill(&mut key).map_err(|_| "Cannot identify the installation work directory.")?;
        lock.write_all(&key)?;
        lock.sync_all()?;
    }
    Ok(hex::encode(key))
}

fn install(args: &[OsString], progress: &InstallProgress) -> Result<()> {
    const USAGE: &str = "hephaestus install [--progress-window] [--home DIRECTORY] [--aegisub DIRECTORY] [--modules all|drawing,warp,...] [--vocals none|fast|quality|fast,quality] [--host auto|existing|managed] [--device auto|cpu|cuda|installed]";
    if matches!(args,[a] if a=="--help" || a=="-h") {
        println!("{USAGE}");
        return Ok(());
    }
    let (mut home, mut profile, mut modules) = (None, None, None);
    let mut vocals = None;
    let (mut host_mode, mut device) = ("auto", None);
    let mut it = args.iter();
    while let Some(flag) = it.next() {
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
    let profile = profile
        .or_else(|| std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("Aegisub")))
        .ok_or(USAGE)?;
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
    fs::create_dir_all(&home)?;
    let mut lock = File::options()
        .create(true)
        .read(true)
        .write(true)
        .open(home.join("native.lock"))?;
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
    let mut profiles = installed_vocal_profiles(&home);
    let modules = modules.as_deref().unwrap_or("all");
    match (vocals, modules) {
        (None, "all") => profiles.extend(VOCAL_PROFILES.map(str::to_owned)),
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
    let device = device.unwrap_or(if old["cuda"].is_boolean() { "installed" } else { "auto" });
    let gpu = match device {
        "cpu" => false,
        "installed" => old["cuda"]
            .as_bool()
            .ok_or("No installed compute device was found.")?,
        "auto" => cuda_available(),
        "cuda" => true,
        _ => return Err(USAGE.into()),
    };
    let choices = with_vocals(&selected, &profiles);
    let files = ar
        .manifest
        .files
        .iter()
        .filter(|f| included(f, &choices, managed, gpu))
        .collect::<Vec<_>>();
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
    let partials = download::Partials::new(&cache, &key, &ar.stamp);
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
        let program_hash = blake3::Hasher::new()
            .update_reader(File::open(&exe)?)?
            .finalize();
        let cached_program = cache.join(format!("{}.exe", program_hash.to_hex()));
        let already_cached = cached_program.is_file()
            && blake3::Hasher::new()
                .update_reader(File::open(&cached_program)?)?
                .finalize()
                == program_hash;
        let release_work = InstallWork::new(&releases, &key)?;
        let cache_work = InstallWork::new(&cache, &key)?;
        let stage = &release_work.files;
        let work = cache_work.files.path();
        let links = can_link(work, stage.path())?;
        let mut costs = Vec::with_capacity(files.len());
        let existing = download::Existing::new(&home, &profile, &old);
        let mut missing = BTreeSet::new();
        let mut seen = BTreeSet::new();
        for (index, f) in files.iter().enumerate() {
            progress.check()?;
            if index % 16 == 0 {
                progress.report(
                    "Checking cached resources".into(),
                    index as u64,
                    files.len() as u64,
                );
            }
            let known =
                !seen.insert(f.hash.clone()) || existing.restore(&cache, work, f, progress)?;
            if !known {
                missing.insert(f.hash.clone());
            }
            costs.push((f.size, known));
        }
        let needed = required_bytes(
            exe.metadata()?.len(),
            already_cached,
            links,
            costs.into_iter(),
        )?;
        partials.prepare(&ar.manifest, &files, &missing)?;
        let (_, scratch, saved) = download::costs(&ar.manifest, &files, &missing, &partials);
        let needed = needed.saturating_sub(saved) + scratch;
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
        if !already_cached {
            let mut temp = NamedTempFile::new_in(work)?;
            io::copy(&mut File::open(&exe)?, temp.as_file_mut())?;
            temp.as_file().sync_all()?;
            temp.persist(&cached_program)?;
        }
        let binary = stage.path().join("bin/hephaestus.exe");
        materialize(&cached_program, &binary, links)?;
        download::receive(
            &ar.manifest.packs,
            &ar.manifest.files,
            &files,
            &mut missing,
            &cache,
            work,
            progress,
            &partials,
        )?;
        for (index, f) in files.iter().enumerate() {
            progress.check()?;
            if index % 16 == 0 {
                progress.report("Installing files".into(), index as u64, files.len() as u64);
            }
            let blob = if missing.remove(&f.hash) {
                if f.pack.is_some() || f.url.is_some() {
                    return Err("Missing release resource.".into());
                }
                unpack(&mut ar.file, ar.data, f, &cache, work, progress)?
            } else {
                cache.join(&f.hash)
            };
            let dest = stage.path().join(&f.path);
            fs::create_dir_all(dest.parent().unwrap())?;
            materialize(&blob, &dest, links)?;
        }
        progress.commit()?;
        progress.report("Activating installation".into(), 0, 0);
        fs::rename(stage.path(), &version)?;
        if let Err(error) = verify_startup(&version) {
            if let Err(cleanup) = fs::rename(&version, stage.path()) {
                return Err(format!(
                    "{error}\nCould not move {} back to staging: {cleanup}",
                    version.display()
                ).into());
            }
            return Err(error);
        }
    } else if old["release"].as_str() != Some(release.as_str()) {
        verify_startup(&version)?;
    }
    partials.prepare(&ar.manifest, &[], &BTreeSet::new())?;
    partials.finish();
    progress.commit()?;
    progress.report("Activating installation".into(), 0, 0);
    let mut active = serde_json::json!({"release":release,"selection":selection,"version":ar.manifest.version,"modules":selected,"vocal_profiles":profiles,"managed_host":managed,"cuda":gpu});
    let pending = retired::pending(&releases, &release, &old);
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
    progress.report("Removing verified files from previous installations".into(), 0, 0);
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
        atomic(&home.join("native.json"), &serde_json::to_vec_pretty(&active)?)?;
    }
    println!("{}", serde_json::to_string(&active)?);
    Ok(())
}

pub fn default_home(profile: &Path) -> Result<PathBuf> {
    if let Ok(config) = load_object(&profile.join("config/kite.Automatons.json"))
        && let Some(home) = config["home"].as_str().map(PathBuf::from)
        && home.is_absolute() && home.parent().is_some()
        && let Ok(state) = load_object(&home.join("native.json"))
        && let Some(id) = release_id(&state)
        && home.join("releases").join(id).join("bin/hephaestus.exe").is_file()
    {
        return Ok(home);
    }
    Ok(PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("Local application data is unavailable.")?)
        .join("Kiterow").join("Hephaestus"))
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
