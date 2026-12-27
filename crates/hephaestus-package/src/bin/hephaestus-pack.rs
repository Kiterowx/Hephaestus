mod offline;
use flate2::{Compression, write::DeflateEncoder};
use hephaestus_package::{Asset, MAGIC, Manifest, Result};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recipe {
    version: String,
    #[serde(default)]
    base_url: String,
    files: Vec<Input>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    source: PathBuf,
    #[serde(default)]
    sha256: Option<String>,
    path: String,
    #[serde(default, rename = "pack")]
    _legacy_group: Option<String>,
    #[serde(default)]
    modules: Vec<String>,
}

fn compress(source: &mut File, target: &mut File) -> Result<(String, u64)> {
    let mut encoder = DeflateEncoder::new(target, Compression::fast());
    let mut hash = blake3::Hasher::new();
    let mut buffer = vec![0; 128 * 1024];
    let mut bytes = 0;
    loop {
        let n = source.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        encoder.write_all(&buffer[..n])?;
        bytes += n as u64;
    }
    encoder.finish()?;
    Ok((hash.finalize().to_hex().to_string(), bytes))
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1).collect::<Vec<_>>();
    use offline::USAGE;
    match args.as_slice() {
        [k] if k == "--help" || k == "-h" => {
            println!("{USAGE}");
            return Ok(());
        }
        [k, path] if k == "--keygen" => return offline::keygen(Path::new(path)),
        [k, program, key, rest @ ..]
            if (k == "--verify" && rest.is_empty()) || (k == "--extract" && rest.len() == 1) =>
        {
            let (count, size) = hephaestus_package::inspect_offline(
                Path::new(program),
                key.to_str().ok_or(USAGE)?,
                rest.first().map(Path::new),
            )?;
            println!("Verified {count} offline assets, {size} bytes.");
            return Ok(());
        }
        _ => {}
    }
    let portable = args.first().is_some_and(|a| a == "--portable");
    let bundle = portable || args.first().is_some_and(|a| a == "--bundle");
    let quality = bundle && args.last().is_some_and(|a| a == "--quality");
    if quality {
        args.pop();
    }
    if bundle || args.first().is_some_and(|a| a == "--offline") {
        args.remove(0);
    }
    let [stub, spec, key_path, dir] = args.as_slice() else {
        return Err(USAGE.into());
    };
    let stub = Path::new(stub);
    let spec = std::path::absolute(spec)?;
    let dir = std::path::absolute(dir)?;
    let staging = if portable {
        if dir.try_exists()? {
            return Err("Choose a new portable directory.".into());
        }
        let parent = dir.parent().ok_or(USAGE)?;
        fs::create_dir_all(parent)?;
        Some(tempfile::tempdir_in(parent)?)
    } else {
        None
    };
    let release = staging
        .as_ref()
        .map(|t| t.path().join("Hephaestus/releases/portable"));
    let bin = release
        .as_ref()
        .map_or_else(|| dir.clone(), |p| p.join("bin"));
    fs::create_dir_all(&bin)?;
    let key = Ed25519KeyPair::from_pkcs8_maybe_unchecked(&fs::read(key_path)?)
        .map_err(|_| "Invalid Ed25519 PKCS#8 signing key.")?;
    let mut recipe: Recipe = if bundle {
        if option_env!("HEPHAESTUS_RELEASE_PUBLIC_KEY")
            != Some(hex::encode(key.public_key().as_ref()).as_str())
        {
            return Err("Signing key mismatch. Rebuild the packer and program with HEPHAESTUS_RELEASE_PUBLIC_KEY.".into());
        }
        offline::recipe(stub, &spec, quality)?
    } else {
        serde_json::from_reader(File::open(&spec)?)?
    };
    if !recipe.base_url.is_empty() {
        return Err("Release recipes must contain only local files.".into());
    }
    recipe.files.sort_by(|a, b| a.path.cmp(&b.path));
    let mut source = File::open(stub)?;
    let size = source.metadata()?.len();
    let executable = hephaestus_package::executable_hash(&mut source, size)?;
    source.rewind()?;
    let mut out = NamedTempFile::new_in(&bin)?;
    let mut magic = [0; 4];
    source.read_exact(&mut magic)?;
    source.rewind()?;
    let detached = portable || hephaestus_package::mach_o(magic);
    let base = if detached {
        0
    } else {
        io::copy(&mut source, &mut out)?
    };
    let mut files = Vec::with_capacity(recipe.files.len());
    let mut offset = 0;
    for input in recipe.files {
        let source = spec.parent().unwrap().join(input.source);
        let mut src = File::open(&source)?;
        if let Some(hash) = input.sha256.as_ref() {
            if !hephaestus_package::source_matches(&mut src, hash)? {
                return Err(format!("SHA-256 mismatch for {}", input.path).into());
            }
        }
        let size = src.metadata()?.len();
        let (hash, start, packed) = if let Some(root) = &release {
            if !hephaestus_package::valid_target(&input.path) {
                return Err(format!("Invalid portable file: {}", input.path).into());
            }
            let dest = root.join(&input.path);
            fs::create_dir_all(dest.parent().unwrap())?;
            let mut writer = File::create_new(&dest)?;
            let mut hash = blake3::Hasher::new();
            let mut buffer = vec![0; 256 * 1024];
            loop {
                let n = src.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                hash.update(&buffer[..n]);
                writer.write_all(&buffer[..n])?;
            }
            writer.sync_all()?;
            if writer.metadata()?.len() != size {
                return Err("File changed during packaging.".into());
            }
            if input.path.starts_with("tools/bin/") {
                hephaestus_package::executable(&dest)?;
            }
            (hash.finalize().to_hex().to_string(), 0, 0)
        } else {
            let start = offset;
            let (hash, _) = compress(&mut src, out.as_file_mut())?;
            offset = out.as_file_mut().stream_position()? - base;
            (hash, start, offset - start)
        };
        files.push(Asset {
            path: input.path,
            modules: input.modules,
            hash,
            size,
            offset: start,
            packed,
            pack: None,
            url: None,
            unsupported: BTreeMap::new(),
        });
    }
    let manifest = Manifest {
        version: recipe.version,
        executable,
        files,
        packs: BTreeMap::new(),
    };
    hephaestus_package::validate(&manifest, offset)?;
    let json = serde_json::to_vec(&manifest)?;
    out.write_all(&json)?;
    out.write_all(key.sign(&json).as_ref())?;
    for n in [base, offset, json.len() as u64] {
        out.write_all(&n.to_le_bytes())?;
    }
    out.write_all(MAGIC)?;
    out.as_file().sync_all()?;
    let program = bin.join(if &magic[..2] == b"MZ" {
        "hephaestus.exe"
    } else {
        "hephaestus"
    });
    if program.exists() && program.canonicalize()? == stub.canonicalize()? {
        return Err("Output cannot overwrite the original program.".into());
    }
    if detached {
        out.persist(bin.join("hephaestus.resources"))?;
        let mut original = NamedTempFile::new_in(&bin)?;
        io::copy(&mut File::open(stub)?, &mut original)?;
        original.as_file().sync_all()?;
        original.persist(&program)?;
    } else {
        out.persist(&program)?;
    }
    hephaestus_package::executable(&program)?;
    if let Some(staging) = staging {
        let root = staging.path();
        hephaestus_package::initialize_portable(root, &manifest)?;
        if dir.try_exists()? {
            return Err("Portable destination already exists.".into());
        }
        fs::rename(root, &dir)?;
    }
    println!(
        "{} offline assets, {} bytes.",
        manifest.files.len(),
        manifest.files.iter().map(|f| f.size).sum::<u64>()
    );
    Ok(())
}
