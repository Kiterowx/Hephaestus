use crate::Result;
use ring::digest::{Context, SHA256};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs::{self, File, Metadata},
    io::{self, ErrorKind, Read},
    path::{Component, Path},
};

const RELEASE: &str = "2ca387ad804e36461570539c8491f536fd1f5a08e459ee5ccdf3abf8fd23ae6e";
const FFMPEG_ARCHIVE: &str = "db580001caa24ac104c8cb856cd113a87b0a443f7bdf47d8c12b1d740584a2ec";
const PYTHON_ARCHIVE: &str = "e74272a824e23702dfb5f3e11c3660ceabac7487e3366d4551391db5cd762853";
const SCXVID: &str = "cc3490bce2933b95cdac0f8b5310d73d4d74b479fe6c68d1ded121dab19c8267";
const RELEASE_FILES: &str = include_str!("python-release-files.sha256");

pub(super) fn published_script(path: &str, bytes: &[u8]) -> bool {
    let Some(name) = path.strip_prefix("automation/") else { return false };
    if !name.starts_with("include/kite/") && name != "autoload/kite.Hephaestus.lua" {
        return false;
    }
    let hash = hex::encode(ring::digest::digest(&SHA256, bytes));
    if matches!(
        (name, hash.as_str()),
        (
            "include/kite/MotionEngine.lua",
            "25cbd86e54706e1a5e666a7b8b77f0cea6359d7af7fd43487f443e8d6ef1d3a9"
        ) | (
            "autoload/kite.Hephaestus.lua",
            "4fbfd43074c6047e1708fee0b18464b3f9357b864d97abee43a6094379a64ba3"
        ) | (
            "include/kite/Automatons.lua",
            "742a9ae450f9c9eff443b83f7e00550b4419799b98c3efc8bcc8e5d799be7e0f"
        )
    ) {
        return true;
    }
    let key = format!("integrations/aegisub/{name}");
    [(key.as_str(), RELEASE_FILES), (name, include_str!("kite-scripts.sha256"))]
        .into_iter()
        .any(|(path, list)| list.lines().filter_map(|line| line.split_once('\t')).any(|(file, hashes)| {
            file == path && hashes.split_ascii_whitespace().any(|value| value == hash)
        }))
}

fn metadata(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn redirected(m: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        m.is_symlink()
    }
}

pub(super) fn ordinary(home: &Path, path: &Path) -> Result<bool> {
    let Ok(relative) = path.strip_prefix(home) else {
        return Ok(false);
    };
    let mut cursor = home.to_path_buf();
    let mut components = relative.components();
    loop {
        let Some(m) = metadata(&cursor)? else {
            return Ok(false);
        };
        if redirected(&m) || (m.is_dir() && metadata(&cursor.join(".git"))?.is_some()) {
            return Ok(false);
        }
        match components.next() {
            Some(Component::Normal(part)) if m.is_dir() => cursor.push(part),
            Some(_) => return Ok(false),
            None => return Ok(true),
        }
    }
}

fn matches_file(home: &Path, path: &Path, hashes: &str) -> Result<bool> {
    if !ordinary(home, path)? || !fs::metadata(path)?.is_file() {
        return Ok(false);
    }
    let mut file = File::open(path)?;
    let mut digest = Context::new(&SHA256);
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    let actual = hex::encode(digest.finish().as_ref());
    Ok(hashes.split_ascii_whitespace().any(|hash| hash == actual))
}

fn remove_known(home: &Path, path: &Path, hashes: &str) -> Result<bool> {
    if matches_file(home, path, hashes)? {
        fs::remove_file(path)?;
        return Ok(true);
    }
    Ok(false)
}

fn prune(home: &Path, dir: &Path) -> Result<()> {
    if ordinary(home, dir)? && fs::metadata(dir)?.is_dir() {
        match fs::remove_dir(dir) {
            Ok(()) => {}
            Err(e) if matches!(e.kind(), ErrorKind::DirectoryNotEmpty | ErrorKind::NotFound) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn clean_source(home: &Path, root: &Path) -> Result<bool> {
    if !ordinary(home, root)? || !fs::metadata(root)?.is_dir() {
        return Ok(false);
    }
    let mut dirs = BTreeSet::new();
    let mut removed = false;
    let mut clean = |relative: &Path, hashes: &str| -> Result<()> {
        let path = root.join(relative);
        if !remove_known(home, &path, hashes)? {
            return Ok(());
        }
        removed = true;
        for parent in relative
            .ancestors()
            .skip(1)
            .filter(|p| !p.as_os_str().is_empty())
        {
            dirs.insert(root.join(parent));
        }
        Ok(())
    };
    for line in RELEASE_FILES.lines() {
        let (name, hashes) = line.split_once('\t').unwrap();
        let relative = Path::new(name);
        clean(relative, hashes)?;
        if let Some(module) = name.strip_prefix("src/").filter(|n| n.ends_with(".py")) {
            clean(&Path::new("build/lib").join(module), hashes)?;
        }
    }
    clean(Path::new("assets/ffmpeg-8.1.2.zip"), FFMPEG_ARCHIVE)?;
    if metadata(&home.join("python-3.13.7"))?.is_none() {
        clean(Path::new("assets/python-3.13.7.zip"), PYTHON_ARCHIVE)?;
    }
    clean(Path::new("assets/scxvid.exe"), SCXVID)?;
    for dir in dirs.iter().rev() {
        prune(home, dir)?;
    }
    Ok(removed)
}

fn same_location(stored: &str, candidate: &Path) -> bool {
    let normal = |s: &str| {
        let path = s.replace('/', "\\");
        path.strip_prefix(r"\\?\")
            .unwrap_or(&path)
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    normal(stored) == normal(&candidate.to_string_lossy())
}

pub(super) fn clean_mask_models(home: &Path, active: &Path) -> Result<()> {
    if std::env::var_os("KITE_AUTOMASK_MODEL_DIR").is_some() {
        return Ok(());
    }
    let models = home.join("models");
    for (name, digest) in [
        (
            "image_segmentation_efficientsam_ti_2025april_int8.onnx",
            "5ecc8d59a2802c32246e68553e1cf8ce74cf74ba707b84f206eb9181ff774b4e",
        ),
        (
            "inpainting_lama_2025jan.onnx",
            "7df918ac3921d3daf0aae1d219776cf0dc4e4935f035af81841b40adcf74fdf2",
        ),
    ] {
        let old = models.join(name);
        let new = active.join("models").join(name);
        if !matches_file(home, &old, digest)? || !matches_file(home, &new, digest)? {
            continue;
        }
        let marker = models.join(format!("{name}.verified"));
        if ordinary(home, &marker)?
            && fs::metadata(&marker)?.len() < 1024
            && let Ok(v) = crate::load_object(&marker)
            && v.as_object().is_some_and(|o| o.len() == 2)
            && v["version"] == 1
            && v["stamp"].as_object().is_some_and(|s| s.len() == 4)
            && v["stamp"]["sha256"] == digest
            && v["stamp"]["size"] == fs::metadata(&old)?.len()
            && v["stamp"]["mtime_ns"].is_number()
            && v["stamp"]["ctime_ns"].is_number()
        {
            fs::remove_file(marker)?;
        }
        fs::remove_file(old)?;
    }
    prune(home, &models)
}

pub(super) fn clean(home: &Path, old: &Value) -> Result<()> {
    if !ordinary(home, home)? {
        return Ok(());
    }
    let direct = home.join("release");
    if matches!(
        old.get("release").and_then(Value::as_str),
        Some("1.2.0" | "1.2.1")
    ) && old
        .get("source")
        .and_then(Value::as_str)
        .is_some_and(|s| same_location(s, &direct))
        && clean_source(home, &direct)?
    {
        prune(home, &direct)?;
    }
    let release = home.join("releases/v1.2.1-2ca387ad804e");
    let marker = release.join("release.sha256");
    if ordinary(home, &marker)?
        && fs::metadata(&marker)?.is_file()
        && fs::metadata(&marker)?.len() <= 100
        && fs::read(&marker)?.trim_ascii() == RELEASE.as_bytes()
    {
        clean_source(home, &release)?;
        fs::remove_file(marker)?;
        prune(home, &release)?;
    }
    let cache = home.join("downloads");
    let source_archive = remove_known(
        home,
        &cache.join("2ca387ad804e-Fansub-Automatons-1.2.1.zip"),
        RELEASE,
    )?;
    let media_archive = remove_known(
        home,
        &cache.join("db580001caa2-ffmpeg-8.1.2.zip"),
        FFMPEG_ARCHIVE,
    )?;
    if source_archive || media_archive {
        prune(home, &cache)?;
    }
    let tools = home.join("tools/db580001caa2-cc3490bce293");
    let mut removed = false;
    for (name, hash) in [
        (
            "ffmpeg.exe",
            "1326dde4c84ff1f96fe6b8916c5bed29e163e9b5dccf995f6f3db069d143ec5e",
        ),
        (
            "ffprobe.exe",
            "b49ccc7c6547b141ad5a2f6ec69cc04323d7133d7704d70b331b904c63eecb07",
        ),
        (
            "LICENSE",
            "8ceb4b9ee5adedde47b31e975c1d90c73ad27b6b165a1dcd80c7c545eb65b903",
        ),
        ("scxvid.exe", SCXVID),
    ] {
        removed |= remove_known(home, &tools.join(name), hash)?;
    }
    if removed {
        prune(home, &tools)?;
    }
    Ok(())
}
