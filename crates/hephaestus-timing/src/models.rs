use super::{fast, quality};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const MODEL_ROOT: &str = "providers/separator/models";

pub fn local_profile(home: &Path, profile: &str) -> bool {
    let names = match profile {
        "quality" => quality::NAMES,
        "fast" => fast::NAMES,
        _ => return false,
    };
    let root = home.join(MODEL_ROOT).join(profile);
    names.iter().any(|name| root.join(name).is_file())
}

fn model_directory(home: &Path, profile: &str) -> io::Result<PathBuf> {
    let mut dir = home.to_owned();
    for part in ["providers", "separator", "models", profile] {
        dir.push(part);
        match fs::create_dir(&dir) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        let m = dir.symlink_metadata()?;
        #[cfg(windows)]
        let redirected = std::os::windows::fs::MetadataExt::file_attributes(&m) & 0x400 != 0;
        #[cfg(unix)]
        let redirected = m.is_symlink();
        if redirected || !m.is_dir() {
            return Err(io::Error::other(format!(
                "Invalid model directory: {}",
                dir.display()
            )));
        }
    }
    Ok(dir)
}

fn validate_existing(dest: &Path, size: u64, expected: &str) -> io::Result<()> {
    let mut hash = Sha256::new();
    let metadata = dest.symlink_metadata()?;
    if !metadata.is_file()
        || metadata.len() != size
        || io::copy(&mut File::open(dest)?.take(size + 1), &mut hash)? != size
        || format!("{:x}", hash.finalize()) != expected
    {
        return Err(io::Error::other(format!(
            "Different file at {}. Back it up before importing.",
            dest.display()
        )));
    }
    Ok(())
}

fn import(home: &Path, src: &Path) -> io::Result<PathBuf> {
    let mut input = File::open(src)?;
    let metadata = input.metadata()?;
    let size = metadata.len();
    let (profile, name, expected) = match size {
        quality::SIZE if metadata.is_file() => ("quality", quality::NAMES[0], quality::CHECKSUM),
        fast::SIZE if metadata.is_file() => ("fast", fast::NAMES[0], fast::CHECKSUM),
        _ => {
            return Err(io::Error::other(
                "Expected the original BS-RoFormer 317 or MDX-Net Inst HQ 5 weights.",
            ));
        }
    };
    let dest = model_directory(home, profile)?.join(name);
    let mut temp = if dest.try_exists()? {
        None
    } else {
        Some(NamedTempFile::new_in(home)?)
    };
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1024 * 1024];
    let mut total = 0u64;
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > size {
            return Err(io::Error::other("Model changed during import."));
        }
        hash.update(&buffer[..n]);
        if let Some(file) = &mut temp {
            file.write_all(&buffer[..n])?;
        }
    }
    if total != size || format!("{:x}", hash.finalize()) != expected {
        return Err(io::Error::other(
            "Unknown model checksum. Use the original BS-RoFormer 317 or MDX-Net Inst HQ 5 file.",
        ));
    }
    if let Some(file) = temp {
        file.as_file().sync_all()?;
        match file.persist_noclobber(&dest) {
            Ok(_) => return Ok(dest),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.error),
        }
    }
    validate_existing(&dest, size, expected)?;
    Ok(dest)
}

pub fn import_model(home: &Path, src: &Path) -> Result<PathBuf, String> {
    import(home, src).map_err(|e| e.to_string())
}
