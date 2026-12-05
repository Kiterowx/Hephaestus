use crate::{
    Asset, InstallProgress, Manifest, Result, copy_limited, load_object, release_id, verify_with,
};
use flate2::read::DeflateDecoder;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, BufReader, Read, Seek, SeekFrom},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::NamedTempFile;

pub fn pack_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() < 96
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn valid_url(url: &str) -> bool {
    if url.bytes().any(|b| b <= 32 || b >= 127) || url.contains(['\\', '#', '@']) {
        return false;
    }
    if let Some(tail) = url.strip_prefix("https://") {
        return tail
            .split_once('/')
            .is_some_and(|(server, path)| !server.is_empty() && !path.is_empty());
    }
    url.strip_prefix("http://127.0.0.1:")
        .and_then(|tail| tail.split_once('/'))
        .is_some_and(|(port, path)| port.parse::<u16>().is_ok() && !path.is_empty())
}

pub(super) struct Partials {
    dir: PathBuf,
    stamp: String,
}

impl Partials {
    pub fn new(cache: &Path, key: &str, stamp: &str) -> Self {
        Self {
            dir: cache.join(format!(".downloads-{key}")),
            stamp: stamp.into(),
        }
    }

    fn file(&self, url: &str, digest: &str) -> PathBuf {
        let mut hash = blake3::Hasher::new();
        hash.update(url.as_bytes())
            .update(&[0])
            .update(digest.as_bytes());
        self.dir.join(format!("{}.part", hash.finalize().to_hex()))
    }

    fn available(&self, url: &str, digest: &str, size: u64) -> u64 {
        self.file(url, digest)
            .symlink_metadata()
            .ok()
            .filter(|m| m.is_file() && m.len() <= size)
            .map_or(0, |m| m.len())
    }

    pub fn prepare(
        &self,
        manifest: &Manifest,
        selected: &[&Asset],
        missing: &BTreeSet<String>,
    ) -> Result<()> {
        let mut keep = BTreeSet::new();
        for a in selected.iter().filter(|a| missing.contains(&a.hash)) {
            if let Some(group) = &a.pack {
                keep.insert(self.file(&manifest.packs[group], &self.stamp));
            } else if let Some(url) = &a.url {
                keep.insert(self.file(url, &a.hash));
            }
        }
        if keep.is_empty() && !self.dir.exists() {
            return Ok(());
        }
        fs::create_dir_all(&self.dir)?;
        if !crate::legacy_assets::ordinary(self.dir.parent().unwrap(), &self.dir)? {
            return Err("Invalid partial download directory.".into());
        }
        for entry in fs::read_dir(&self.dir)? {
            let path = entry?.path();
            let owned = path.extension().is_some_and(|s| s == "part")
                && path.file_stem().and_then(|s| s.to_str()).is_some_and(|s| {
                    s.len() == 64
                        && s.bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                });
            if owned && !keep.contains(&path) && path.symlink_metadata()?.is_file() {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }

    pub fn finish(&self) {
        let _ = fs::remove_dir(&self.dir);
    }
}

pub(super) fn costs(
    manifest: &Manifest,
    selected: &[&Asset],
    missing: &BTreeSet<String>,
    partials: &Partials,
) -> (u64, u64, u64) {
    let groups: BTreeSet<_> = selected
        .iter()
        .filter(|a| missing.contains(&a.hash))
        .filter_map(|a| a.pack.as_ref())
        .collect();
    let mut sizes = BTreeMap::new();
    for a in &manifest.files {
        if let Some(group) = &a.pack
            && groups.contains(group)
        {
            let (size, assets) = sizes.entry(group).or_insert_with(|| (0u64, Vec::new()));
            *size += a.packed;
            if missing.contains(&a.hash) {
                assets.push(&a.hash);
            }
        }
    }
    let mut left = missing.clone();
    let (mut transfer, mut scratch, mut saved) = (0, 0, 0);
    for (group, (size, assets)) in sizes {
        let mut needed = false;
        for hash in assets {
            needed |= left.remove(hash);
        }
        if !needed {
            continue;
        }
        let remaining = size - partials.available(&manifest.packs[group], &partials.stamp, size);
        transfer += remaining;
        scratch = scratch.max(remaining);
    }
    for a in selected {
        if let Some(url) = &a.url
            && left.remove(&a.hash)
        {
            let available = partials.available(url, &a.hash, a.size);
            transfer += a.size - available;
            saved += available;
        }
    }
    (transfer, scratch, saved)
}

fn fetch(
    url: &str,
    label: &str,
    name: PathBuf,
    work: &Path,
    size: u64,
    progress: &InstallProgress,
) -> Result<(PathBuf, File)> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, GetFileInformationByHandle,
    };
    let mut part = File::options()
        .read(true)
        .write(true)
        .create(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&name)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(part.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    if info.nNumberOfLinks != 1
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || !part.metadata()?.is_file()
    {
        return Err("Invalid partial download file.".into());
    }
    if part.metadata()?.len() > size {
        part.set_len(0)?;
    }
    let mut path = [0u16; 32768];
    let n = unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(
            path.as_mut_ptr(),
            path.len() as u32,
        )
    } as usize;
    if n == 0 || n >= path.len() {
        return Err("Windows system directory is unavailable.".into());
    }
    let curl = PathBuf::from(String::from_utf16(&path[..n])?).join("curl.exe");
    loop {
        progress.check()?;
        let start = part.seek(SeekFrom::End(0))?;
        if start == size {
            part.rewind()?;
            return Ok((name, part));
        }
        let headers = NamedTempFile::new_in(work)?;
        let mut command = Command::new(&curl);
        command
            .arg("--disable")
            .arg("--dump-header")
            .arg(headers.path());
        command.creation_flags(0x08000000).args([
            "--globoff",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            if url.starts_with("https:") {
                "=https"
            } else {
                "=http"
            },
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "25",
            "--speed-limit",
            "1",
            "--speed-time",
            "90",
            "--max-filesize",
            &size.to_string(),
        ]);
        if start != 0 {
            command.args(["--continue-at", &start.to_string()]);
        }
        let mut child = command
            .args(["--", url])
            .stdin(Stdio::null())
            .stdout(Stdio::from(part.try_clone()?))
            .spawn()?;
        let status = loop {
            if let Err(error) = progress.check() {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            let received = part.metadata()?.len();
            if received > size {
                let _ = child.kill();
                let _ = child.wait();
                part.set_len(0)?;
                return Err("Download exceeds its declared size.".into());
            }
            progress.report(
                format!(
                    "Downloading {label} · {:.1} / {:.1} MB",
                    received as f64 / 1e6,
                    size as f64 / 1e6
                ),
                received,
                size,
            );
            if let Some(status) = child.try_wait()? {
                break status;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        let mut response = Vec::new();
        File::open(headers.path())?
            .take(256 * 1024)
            .read_to_end(&mut response)?;
        let response = String::from_utf8_lossy(&response);
        let head = response
            .rsplit("\r\n\r\n")
            .find(|head| head.starts_with("HTTP/"))
            .unwrap_or("");
        let http = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or("");
        let range = head.lines().find_map(|line| {
            let (field, value) = line.split_once(':')?;
            field
                .eq_ignore_ascii_case("content-range")
                .then(|| value.trim())
        });
        let expected = format!("bytes {start}-{}/{}", size - 1, size);
        if start != 0
            && (status.code() == Some(33)
                || matches!(http, "200" | "416")
                || http == "206" && range != Some(expected.as_str()))
        {
            part.set_len(0)?;
            continue;
        }
        if !status.success() {
            return Err(format!("Download failed ({status}).").into());
        }
        if http != "200" && !(http == "206" && range == Some(expected.as_str())) {
            part.set_len(0)?;
            return Err("Unexpected HTTP response for release download.".into());
        }
        if part.metadata()?.len() != size {
            return Err("Incomplete release download.".into());
        }
    }
}

fn save(
    cache: &Path,
    work: &Path,
    a: &Asset,
    progress: &InstallProgress,
    write: impl FnOnce(&mut File) -> Result<()>,
) -> Result<()> {
    let mut temp = NamedTempFile::new_in(work)?;
    write(temp.as_file_mut())?;
    if !verify_with(temp.path(), a, progress)? {
        return Err(format!("Checksum mismatch: {}", a.path).into());
    }
    temp.as_file().sync_all()?;
    temp.persist(cache.join(&a.hash))?;
    Ok(())
}

pub(super) struct Existing {
    home: PathBuf,
    release: Option<PathBuf>,
    models: Vec<PathBuf>,
}

impl Existing {
    pub fn new(home: &Path, profile: &Path, previous: &serde_json::Value) -> Self {
        let mut models = vec![home.join("models/audio")];
        for name in ["config/kite.Automatons.json", "config/kite.Olympus.json"] {
            if let Ok(v) = load_object(&profile.join(name)) {
                if let Some(p) = v["separator_models"].as_str() {
                    models.push(p.into());
                }
                if let Some(p) = v["separator"].as_str() {
                    models.push(Path::new(p).join("models"));
                }
            }
        }
        if let Ok(v) = load_object(&home.join("olympus.json"))
            && let Some(paths) = v["audio_models"].as_object()
        {
            models.extend(paths.values().filter_map(|v| v.as_str()).map(PathBuf::from));
        }
        Self {
            home: home.into(),
            release: release_id(previous).map(|id| home.join("releases").join(id)),
            models,
        }
    }

    pub fn candidates(&self, a: &Asset) -> Vec<PathBuf> {
        let mut paths = vec![self.home.join(&a.path)];
        if let Some(release) = &self.release {
            paths.push(release.join(&a.path));
        }
        if let Some(name) = a.path.strip_prefix("models/")
            && let Some(dir) = std::env::var_os("KITE_AUTOMASK_MODEL_DIR")
        {
            paths.push(PathBuf::from(dir).join(name));
        }
        if let Some(tail) = a.path.strip_prefix("providers/separator/models/") {
            let old = match tail {
                "fast/mdx-net.onnx" => "fast/UVR-MDX-NET-Inst_HQ_5.onnx",
                "quality/bs-roformer.ckpt" => "quality/model_bs_roformer_ep_317_sdr_12.9755.ckpt",
                "quality/bs-roformer.yaml" => "quality/model_bs_roformer_ep_317_sdr_12.9755.yaml",
                _ => tail,
            };
            let managed = self.home.join("providers/separator/models");
            for root in self.models.iter().chain([&managed]) {
                for relative in [tail, old] {
                    paths.push(root.join(relative));
                    if let Some(name) = Path::new(relative).file_name() {
                        paths.push(root.join(name));
                    }
                }
            }
            if let Some(release) = &self.release {
                paths.push(release.join("providers/separator/models").join(old));
            }
        }
        paths
    }

    pub fn restore(
        &self,
        cache: &Path,
        work: &Path,
        a: &Asset,
        progress: &InstallProgress,
    ) -> Result<bool> {
        if verify_with(&cache.join(&a.hash), a, progress)? {
            return Ok(true);
        }
        for p in self.candidates(a) {
            if verify_with(&p, a, progress)? {
                if a.path.starts_with("providers/separator/models/")
                    && crate::legacy_assets::ordinary(&self.home, &p)?
                    && std::fs::hard_link(&p, cache.join(&a.hash)).is_ok()
                {
                    let linked = cache.join(&a.hash);
                    if verify_with(&linked, a, progress)? {
                        return Ok(true);
                    }
                    std::fs::remove_file(linked)?;
                    continue;
                }
                save(cache, work, a, progress, |f| {
                    copy_limited(progress.reader(File::open(&p)?), f, a.size)
                })?;
                return Ok(true);
            }
        }
        Ok(false)
    }
}

pub(super) fn receive(
    packs: &BTreeMap<String, String>,
    all: &[Asset],
    selected: &[&Asset],
    missing: &mut BTreeSet<String>,
    cache: &Path,
    work: &Path,
    progress: &InstallProgress,
    partials: &Partials,
) -> Result<()> {
    let groups: BTreeSet<_> = selected
        .iter()
        .filter(|f| missing.contains(&f.hash))
        .filter_map(|a| a.pack.as_deref())
        .collect();
    for group in groups {
        let entries: Vec<_> = all
            .iter()
            .filter(|f| f.pack.as_deref() == Some(group))
            .collect();
        if !entries.iter().any(|a| missing.contains(&a.hash)) {
            continue;
        }
        let total = entries.iter().map(|a| a.packed).sum();
        let (path, file) = fetch(
            &packs[group],
            group,
            partials.file(&packs[group], &partials.stamp),
            work,
            total,
            progress,
        )?;
        let mut stream = BufReader::with_capacity(128 * 1024, file);
        let result = (|| -> Result<()> {
            for (index, a) in entries.iter().enumerate() {
                progress.check()?;
                if index % 16 == 0 {
                    progress.report(
                        format!("Unpacking {group}"),
                        index as u64,
                        entries.len() as u64,
                    );
                }
                if missing.contains(&a.hash) {
                    stream.seek(SeekFrom::Start(a.offset))?;
                    save(cache, work, a, progress, |file| {
                        copy_limited(
                            progress.reader(DeflateDecoder::new(stream.by_ref().take(a.packed))),
                            file,
                            a.size,
                        )
                    })?;
                    missing.remove(&a.hash);
                }
            }
            Ok(())
        })();
        drop(stream);
        progress.check()?;
        if result
            .as_ref()
            .err()
            .and_then(|e| e.downcast_ref::<io::Error>())
            .is_none_or(|err| {
                matches!(
                    err.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                )
            })
        {
            fs::remove_file(path)?;
        }
        result.map_err(|e| format!("Could not install {group}: {e}"))?;
    }
    for a in selected {
        if let Some(url) = &a.url
            && missing.contains(&a.hash)
        {
            let label = a.path.rsplit('/').next().unwrap_or(&a.path);
            let (path, mut part) = fetch(
                url,
                label,
                partials.file(url, &a.hash),
                work,
                a.size,
                progress,
            )?;
            progress.report(format!("Verifying {label}"), 0, 0);
            let digest = blake3::Hasher::new()
                .update_reader(progress.reader(&mut part))?
                .finalize();
            part.sync_all()?;
            drop(part);
            if digest.to_hex().as_str() != a.hash {
                fs::remove_file(path)?;
                return Err(format!("Checksum mismatch: {}", a.path).into());
            }
            fs::rename(path, cache.join(&a.hash))?;
            missing.remove(&a.hash);
        }
    }
    Ok(())
}
