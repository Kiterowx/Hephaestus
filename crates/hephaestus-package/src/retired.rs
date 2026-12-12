use crate::{Archive, Asset, MODULES, Result, ordinary, release_id, variant_id};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Seek,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};
use windows_sys::Win32::Foundation::GENERIC_READ;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FileDispositionInfo, SetFileInformationByHandle,
};

fn hash(file: &mut File) -> Result<String> {
    file.rewind()?;
    Ok(blake3::Hasher::new()
        .update_reader(file)?
        .finalize()
        .to_hex()
        .to_string())
}

fn hex_id(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn pending(releases: &Path, active: &str, previous: &Value) -> Vec<Value> {
    std::iter::once(previous)
        .chain(previous["retired"].as_array().into_iter().flatten())
        .filter_map(|state| {
            let id = release_id(state)?;
            let selection = state["selection"].as_str().unwrap_or(id);
            if id.eq_ignore_ascii_case(active) || !hex_id(id) || !hex_id(selection)
                || !releases.join(id).is_dir() {
                return None;
            }
            Some(serde_json::json!({"release":id, "selection":selection, "modules":state["modules"],
                "vocal_profiles":state["vocal_profiles"], "managed_host":state["managed_host"], "cuda":state["cuda"]}))
        }).collect()
}

fn selected(id: &str, stamp: &str, previous: &Value) -> Option<BTreeSet<String>> {
    for state in
        std::iter::once(previous).chain(previous["retired"].as_array().into_iter().flatten())
    {
        if release_id(state) != Some(id) {
            continue;
        }
        let Ok(modules) = serde_json::from_value::<BTreeSet<String>>(state["modules"].clone())
        else {
            continue;
        };
        if !modules.is_empty()
            && modules.iter().all(|m| MODULES.contains(&m.as_str()))
            && state["selection"].as_str().or(Some(id))
                == Some(
                    variant_id(
                        stamp,
                        &crate::recorded_selection(state, &modules),
                        state["managed_host"].as_bool().unwrap_or(false),
                        state["cuda"].as_bool().unwrap_or(false),
                    )
                    .ok()?
                    .as_str(),
                )
        {
            return Some(modules);
        }
    }
    (1..1usize << MODULES.len()).find_map(|mask| {
        let modules: BTreeSet<String> = MODULES
            .iter()
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) != 0)
            .map(|(_, m)| (*m).to_owned())
            .collect();
        let voices = if modules.contains("timing") { 4 } else { 1 };
        (0..voices)
            .any(|bits| {
                let mut keys = modules.clone();
                for (i, profile) in crate::VOCAL_PROFILES.iter().enumerate() {
                    if bits & (1 << i) != 0 {
                        keys.insert(format!("+vocals-{profile}"));
                    }
                }
                [false, true].into_iter().any(|host| {
                    [false, true]
                        .into_iter()
                        .any(|gpu| variant_id(stamp, &keys, host, gpu).is_ok_and(|v| v == id))
                })
            })
            .then_some(modules)
    })
}

fn tree(
    dir: &Path,
    owned: &BTreeSet<&Path>,
    files: &mut Vec<PathBuf>,
    dirs: &mut Vec<PathBuf>,
) -> Result<bool> {
    if !owned.contains(dir) {
        return Ok(false);
    }
    dirs.push(dir.to_path_buf());
    for item in fs::read_dir(dir)? {
        let path = item?.path();
        let m = path.symlink_metadata()?;
        if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Ok(false);
        }
        if m.is_dir() {
            if !tree(&path, owned, files, dirs)? {
                return Ok(false);
            }
        } else if m.is_file() {
            files.push(path);
        } else {
            return Ok(false);
        }
    }
    Ok(true)
}

fn claim(path: &Path, size: u64, digest: &str, exclusive: bool) -> Option<File> {
    let share = FILE_SHARE_DELETE | if exclusive { 0 } else { FILE_SHARE_READ };
    let mut f = File::options()
        .access_mode(GENERIC_READ | DELETE)
        .share_mode(share)
        .open(path)
        .ok()?;
    (f.metadata().ok()?.len() == size && hash(&mut f).ok()? == digest).then_some(f)
}

fn disposition(f: &File, remove: bool) -> bool {
    let info = FILE_DISPOSITION_INFO { DeleteFile: remove };
    unsafe {
        SetFileInformationByHandle(
            f.as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        ) != 0
    }
}

fn unlink(file: File) -> bool {
    disposition(&file, true)
}

fn remove_version(
    home: &Path,
    dir: &Path,
    mut package: Archive,
    modules: &BTreeSet<String>,
    retired_files: &mut BTreeMap<String, u64>,
) -> Result<bool> {
    let program = dir.join("bin/hephaestus.exe");
    let exe_size = package.file.metadata()?.len();
    let exe_hash = hash(&mut package.file)?;
    drop(package.file);
    let cached = home.join("resources").join(format!("{exe_hash}.exe"));
    if cached
        .symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        && ordinary(home, &home.join("resources"))?
    {
        let mut tmp = tempfile::NamedTempFile::new_in(home.join("resources"))?;
        std::io::copy(&mut File::open(&program)?, &mut tmp)?;
        tmp.persist_noclobber(&cached)?;
    }
    if !ordinary(home, &cached)? || !cached.is_file() || hash(&mut File::open(cached)?)? != exe_hash
    {
        return Ok(false);
    }
    let assets: BTreeMap<_, &Asset> = package
        .manifest
        .files
        .iter()
        .filter(|a| {
            a.modules.is_empty()
                || a.modules.iter().any(|m| modules.contains(m))
                || (a.path.starts_with("providers/cuda/") && modules.contains("timing"))
        })
        .map(|a| (dir.join(&a.path), a))
        .collect();
    let owned_dirs: BTreeSet<_> = assets
        .keys()
        .chain([&program])
        .flat_map(|p| p.ancestors().skip(1).take_while(|p| p.starts_with(dir)))
        .collect();
    let (mut files, mut dirs) = (Vec::new(), Vec::new());
    if !tree(dir, &owned_dirs, &mut files, &mut dirs)? {
        return Ok(false);
    }
    for path in &files {
        let code = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("dll"));
        let access = DELETE
            | if code {
                windows_sys::Win32::Storage::FileSystem::FILE_APPEND_DATA
            } else {
                GENERIC_READ
            };
        if File::options()
            .access_mode(access)
            .share_mode(0)
            .open(path)
            .is_err()
        {
            return Ok(false);
        }
    }
    let Some(exe) = claim(&program, exe_size, &exe_hash, true) else {
        return Ok(false);
    };
    let mut claims = Vec::new();
    let mut resources = Vec::new();
    for path in files {
        if path == program {
            continue;
        }
        let Some(asset) = assets.get(&path) else {
            return Ok(false);
        };
        let Some(f) = claim(&path, asset.size, &asset.hash, false) else {
            return Ok(false);
        };
        resources.push((asset.hash.clone(), asset.size));
        claims.push(f);
    }
    if !std::iter::once(&exe)
        .chain(&claims)
        .all(|f| disposition(f, true) && disposition(f, false))
    {
        return Ok(false);
    }
    let bin = dir.join("bin");
    let directory = |p: &Path| {
        File::options()
            .access_mode(DELETE)
            .share_mode(FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(p)
            .ok()
    };
    let (Some(root_handle), Some(bin_handle)) = (directory(dir), directory(&bin)) else {
        return Ok(false);
    };
    let Some(children) = dirs
        .iter()
        .rev()
        .filter(|p| p.as_path() != dir && **p != bin)
        .map(|p| directory(p))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(false);
    };
    if !claims.into_iter().all(unlink) || !children.into_iter().all(unlink) {
        return Ok(false);
    }
    if !unlink(exe) || !unlink(bin_handle) || !unlink(root_handle) {
        return Ok(false);
    }
    retired_files.extend(resources);
    Ok(true)
}

fn empty_version(home: &Path, dir: &Path) -> bool {
    let bin = dir.join("bin");
    if bin.symlink_metadata().is_ok()
        && (!ordinary(home, &bin).unwrap_or(false) || fs::remove_dir(bin).is_err())
    {
        return false;
    }
    fs::remove_dir(dir).is_ok()
}

pub(super) fn collect(home: &Path, active: &Path, previous: &Value, installed: &[&Asset]) -> Result<()> {
    let releases = home.join("releases");
    let cache = home.join("resources");
    if !active
        .file_name()
        .and_then(|p| p.to_str())
        .is_some_and(hex_id)
        || active.parent() != Some(&releases)
        || !ordinary(home, &releases)?
        || !ordinary(home, &active.join("bin/hephaestus.exe"))?
    {
        return Ok(());
    }

    let mut retained = BTreeSet::new();
    let mut needed: BTreeSet<_> = installed.iter().map(|f| f.hash.clone()).collect();
    let mut retired_files = BTreeMap::new();
    let mut missing = Vec::new();
    let mut opaque = false;
    for entry in fs::read_dir(&releases)? {
        let path = entry?.path();
        if path
            .file_name()
            .and_then(|p| p.to_str())
            .is_some_and(|id| !hex_id(id) && hex_id(&id.to_ascii_lowercase()))
        {
            opaque = true;
            continue;
        }
        let Some(id) = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|id| hex_id(id))
        else {
            continue;
        };
        let program = path.join("bin/hephaestus.exe");
        let Some(package) = ordinary(home, &program)?
            .then(|| Archive::open(&program).ok())
            .flatten()
        else {
            if ordinary(home, &path)?
                && program
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                missing.push((path.clone(), id.to_owned()));
            } else {
                opaque = true;
            }
            continue;
        };
        let stamp = package.stamp.clone();
        if path == active {
            retained.insert(stamp);
            continue;
        }
        let resources: Vec<_> = package
            .manifest
            .files
            .iter()
            .map(|a| a.hash.clone())
            .collect();
        if let Some(modules) = selected(id, &stamp, previous)
            && remove_version(home, &path, package, &modules, &mut retired_files).unwrap_or(false)
        {
            continue;
        }
        retained.insert(stamp);
        needed.extend(resources);
    }
    if opaque || retained.is_empty() || !ordinary(home, &cache)? {
        return Ok(());
    }

    let mut stale = Vec::new();
    for entry in fs::read_dir(&cache)? {
        let path = entry?.path();
        let Some(digest) = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_suffix(".exe"))
            .filter(|s| hex_id(s))
        else {
            continue;
        };
        if !ordinary(home, &path)? {
            return Ok(());
        }
        let Ok(mut package) = Archive::open(&path) else {
            return Ok(());
        };
        if retained.contains(&package.stamp) && missing.is_empty() {
            continue;
        }
        let size = package.file.metadata()?.len();
        if hash(&mut package.file)? != digest {
            return Ok(());
        }
        missing.retain(|(path, id)| {
            selected(id, &package.stamp, previous).is_none() || !empty_version(home, path)
        });
        if retained.contains(&package.stamp) {
            continue;
        }
        stale.push((
            path.clone(),
            size,
            digest.to_owned(),
            package.manifest.files,
        ));
    }
    if !missing.is_empty() {
        return Ok(());
    }
    for (digest, size) in retired_files {
        if needed.contains(&digest) {
            continue;
        }
        let path = cache.join(&digest);
        if ordinary(home, &path)? && let Some(file) = claim(&path, size, &digest, false) {
            unlink(file);
        }
    }
    for (program, size, digest, files) in stale {
        let mut finished = true;
        for file in files {
            if needed.contains(&file.hash) {
                continue;
            }
            let path = cache.join(&file.hash);
            if !path.exists() {
                continue;
            }
            if !ordinary(home, &path)? {
                continue;
            }
            if let Some(f) = claim(&path, file.size, &file.hash, false) {
                finished &= unlink(f);
            } else {
                finished = false;
            }
        }
        if finished && let Some(f) = claim(&program, size, &digest, true) {
            unlink(f);
        }
    }
    Ok(())
}
