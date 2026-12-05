use flate2::{Compression, write::DeflateEncoder};
use hephaestus_package::{Asset, MAGIC, Manifest, Result};
use ring::signature::Ed25519KeyPair;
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
    base_url: String,
    files: Vec<Input>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    source: PathBuf,
    path: String,
    #[serde(default)]
    modules: Vec<String>,
    #[serde(default)]
    pack: Option<String>,
    #[serde(default)]
    url: Option<String>,
}

struct Volume {
    name: String,
    file: NamedTempFile,
    size: u64,
    number: usize,
}

impl Volume {
    fn new(dir: &Path, group: &str, number: usize) -> Result<Self> {
        let name = if number == 1 {
            group.to_owned()
        } else {
            format!("{group}-{number}")
        };
        Ok(Self {
            name,
            file: NamedTempFile::new_in(dir)?,
            size: 0,
            number,
        })
    }

    fn finish(self, dir: &Path, base: &str, packs: &mut BTreeMap<String, String>) -> Result<()> {
        let name = format!("{}.pack", self.name);
        if packs.insert(self.name, format!("{base}/{name}")).is_some() {
            return Err("Duplicate release archive name.".into());
        }
        self.file.as_file().sync_all()?;
        self.file.persist(dir.join(name))?;
        Ok(())
    }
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
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let [stub, spec, key_path, dir] = args.as_slice() else {
        return Err("hephaestus-pack STUB.exe RECIPE.json SIGNING_KEY.pk8 OUTPUT_DIRECTORY".into());
    };
    let stub = Path::new(stub);
    let spec = std::path::absolute(spec)?;
    let dir = std::path::absolute(dir)?;
    fs::create_dir_all(&dir)?;
    let key = Ed25519KeyPair::from_pkcs8_maybe_unchecked(&fs::read(key_path)?)
        .map_err(|_| "Invalid Ed25519 PKCS#8 signing key.")?;
    let mut recipe: Recipe = serde_json::from_reader(File::open(&spec)?)?;
    let remote = recipe.base_url.trim_end_matches('/');
    if !hephaestus_package::valid_url(&format!("{remote}/asset")) {
        return Err("Invalid release URL.".into());
    }
    recipe.files.sort_by(|a, b| a.path.cmp(&b.path));
    let mut source = File::open(stub)?;
    let size = source.metadata()?.len();
    let executable = hephaestus_package::executable_hash(&mut source, size)?;
    source.rewind()?;
    let mut out = NamedTempFile::new_in(&dir)?;
    let base = io::copy(&mut source, &mut out)?;
    let mut files = Vec::with_capacity(recipe.files.len());
    let mut offset = 0;
    let mut volumes = BTreeMap::<String, Volume>::new();
    let mut packs = BTreeMap::new();
    for input in recipe.files {
        let source = spec.parent().unwrap().join(input.source);
        let mut src = File::open(&source)?;
        let size = src.metadata()?.len();
        let mut url = input.url;
        if let Some(group) = &input.pack
            && (!hephaestus_package::pack_name(group) || url.is_some())
        {
            return Err("Invalid archive group.".into());
        }
        let mut pack = None;
        let raw = input.pack.as_deref().is_some_and(|g| g.contains("cuda")) && size >= 32 << 20;
        let (hash, start, packed) = if raw || url.is_some() {
            let hash = blake3::Hasher::new()
                .update_reader(&mut src)?
                .finalize()
                .to_hex()
                .to_string();
            if raw {
                if size >= 2u64 << 30 {
                    return Err("The resource exceeds the GitHub Release asset limit.".into());
                }
                let name = format!("library-{hash}.bin");
                let destination = dir.join(&name);
                if destination.exists() {
                    if blake3::Hasher::new()
                        .update_reader(File::open(&destination)?)?
                        .finalize()
                        .to_hex()
                        .as_str()
                        != hash
                    {
                        return Err("Conflicting release library.".into());
                    }
                } else if fs::hard_link(&source, &destination).is_err() {
                    let mut temp = NamedTempFile::new_in(&dir)?;
                    src.rewind()?;
                    let copied = io::copy(&mut src, &mut temp)?;
                    if copied != size {
                        return Err("The release library changed while packaging.".into());
                    }
                    temp.as_file().sync_all()?;
                    temp.persist(&destination)?;
                }
                url = Some(format!("{remote}/{name}"));
            }
            (hash, 0, size)
        } else if let Some(group) = input.pack {
            if size > 1900 << 20 {
                return Err("Split the resource before packaging.".into());
            }
            if volumes
                .get(&group)
                .is_some_and(|v| v.size + size + (size >> 8) + 256 >= 2000 << 20)
            {
                let old = volumes.remove(&group).unwrap();
                let next = old.number + 1;
                old.finish(&dir, remote, &mut packs)?;
                volumes.insert(group.clone(), Volume::new(&dir, &group, next)?);
            }
            if !volumes.contains_key(&group) {
                volumes.insert(group.clone(), Volume::new(&dir, &group, 1)?);
            }
            let volume = volumes.get_mut(&group).unwrap();
            let start = volume.size;
            let (hash, _) = compress(&mut src, volume.file.as_file_mut())?;
            volume.size = volume.file.as_file_mut().stream_position()?;
            pack = Some(volume.name.clone());
            (hash, start, volume.size - start)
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
            pack,
            url,
            unsupported: BTreeMap::new(),
        });
    }
    for (_, volume) in volumes {
        volume.finish(&dir, remote, &mut packs)?;
    }
    let manifest = Manifest {
        version: recipe.version,
        executable,
        files,
        packs,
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
    out.persist(dir.join("hephaestus.exe"))?;
    println!(
        "{} assets, {} compressed bytes",
        manifest.files.len(),
        offset
    );
    Ok(())
}
