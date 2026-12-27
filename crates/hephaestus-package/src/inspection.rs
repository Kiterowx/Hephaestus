use crate::{Archive, Asset, InstallProgress, Result, executable, ordinary};
use flate2::read::DeflateDecoder;
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};

struct CheckedWriter {
    hash: blake3::Hasher,
    file: Option<File>,
}

impl Write for CheckedWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if let Some(out) = &mut self.file {
            out.write_all(bytes)?;
        }
        self.hash.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        if let Some(out) = &mut self.file {
            out.flush()?;
        }
        Ok(())
    }
}

pub(super) fn write_asset(
    package: &mut File,
    data: u64,
    source: Option<&Path>,
    asset: &Asset,
    file: Option<File>,
    progress: &InstallProgress,
) -> Result<()> {
    let mut writer = CheckedWriter {
        hash: blake3::Hasher::new(),
        file,
    };
    let copied = if let Some(root) = source {
        let path = root.join(&asset.path);
        if !ordinary(root, &path)? || !path.is_file() || path.metadata()?.len() != asset.size {
            return Err(format!("Missing or invalid portable file: {}", asset.path).into());
        }
        let mut input = progress.reader(File::open(&path)?).take(asset.size + 1);
        io::copy(&mut input, &mut writer)?
    } else {
        package.seek(SeekFrom::Start(data + asset.offset))?;
        let mut input = DeflateDecoder::new(package.take(asset.packed));
        let bytes = io::copy(
            &mut progress.reader(&mut input).take(asset.size + 1),
            &mut writer,
        )?;
        if input.total_in() != asset.packed {
            return Err(format!("Invalid compressed size: {}", asset.path).into());
        }
        bytes
    };
    if copied != asset.size || writer.hash.finalize().to_hex().as_str() != asset.hash {
        return Err(format!("Invalid data for {}", asset.path).into());
    }
    if let Some(output) = writer.file {
        output.sync_all()?;
    }
    Ok(())
}

pub fn inspect_offline(program: &Path, key: &str, extract: Option<&Path>) -> Result<(usize, u64)> {
    let mut archive = Archive::open_with_key(program, key)?;
    let files = &archive.manifest.files;
    let progress = InstallProgress::default();
    let work = if let Some(path) = extract {
        if path.try_exists()? {
            return Err("Choose a new extraction directory.".into());
        }
        let dir = std::path::absolute(path)?;
        let parent = dir.parent().ok_or("Invalid extraction path.")?;
        fs::create_dir_all(parent)?;
        Some(tempfile::tempdir_in(parent)?)
    } else {
        None
    };
    let mut total = 0;
    for asset in files {
        let path = work.as_ref().map(|t| t.path().join(&asset.path));
        let file = if let Some(path) = &path {
            fs::create_dir_all(path.parent().unwrap())?;
            Some(File::create_new(path)?)
        } else {
            None
        };
        write_asset(
            &mut archive.file,
            archive.data,
            archive.source.as_deref(),
            asset,
            file,
            &progress,
        )?;
        if let Some(path) = path
            && asset.path.starts_with("tools/bin/")
        {
            executable(&path)?;
        }
        total += asset.size;
    }
    if let (Some(work), Some(dest)) = (work, extract) {
        if dest.try_exists()? {
            return Err("Extraction path already exists.".into());
        }
        fs::rename(work.path(), dest)?;
    }
    Ok((files.len(), total))
}
