use crate::{Result, check_path, redirected};
use hephaestus_platform::cuda::{digest, files};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

fn import(home: &Path, source: &Path, files: &BTreeMap<String, String>) -> Result<PathBuf> {
    let providers = home.join("providers");
    let dest = providers.join("cuda");
    check_path(home, &dest)?;
    if dest.try_exists()? {
        for (name, expected) in files {
            if digest(&dest.join(name)).as_ref().ok() != Some(expected) {
                return Err(format!(
                    "An existing provider differs in {}. Back it up before importing.",
                    dest.display()
                )
                .into());
            }
        }
        return Ok(dest);
    }
    fs::create_dir_all(&providers)?;
    let temp = tempfile::Builder::new()
        .prefix(".cuda-")
        .tempdir_in(&providers)?;
    for (name, expected) in files {
        let src = source.join(name);
        let meta = src
            .symlink_metadata()
            .map_err(|e| format!("{}: {e}", src.display()))?;
        if !meta.is_file() || redirected(&meta) || meta.len() > 512 << 20 {
            return Err(format!("Invalid provider file: {}", src.display()).into());
        }
        let dst = temp.path().join(name);
        fs::copy(src, &dst)?;
        if digest(&dst)? != *expected {
            return Err(format!("Invalid CUDA provider checksum for {name}.").into());
        }
    }
    if dest.try_exists()? {
        return Err("The CUDA provider changed during installation.".into());
    }
    fs::rename(temp.path(), &dest)?;
    Ok(dest)
}

pub fn import_cuda(home: &Path, source: &Path) -> Result<PathBuf> {
    let checksums = files()?;
    crate::installed_program(home)?;
    let nested = source.join("Hephaestus/providers/cuda");
    let providers = source.join("providers/cuda");
    let cuda = source.join("cuda");
    let source = [
        nested.as_path(),
        providers.as_path(),
        cuda.as_path(),
        source,
    ]
    .into_iter()
    .find(|dir| checksums.keys().all(|name| dir.join(name).is_file()))
    .ok_or("Choose the extracted CUDA add-on folder for this operating system.")?;
    import(home, source, &checksums)
}
