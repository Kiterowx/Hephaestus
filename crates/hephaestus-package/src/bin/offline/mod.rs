use super::{Input, Recipe};
use hephaestus_package::Result;
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub const USAGE: &str = "hephaestus-pack --keygen SIGNING_KEY.pk8
hephaestus-pack --portable STUB RESOURCES SIGNING_KEY.pk8 NEW_DIRECTORY [--quality]
hephaestus-pack --bundle STUB RESOURCES SIGNING_KEY.pk8 OUTPUT_DIRECTORY [--quality]
hephaestus-pack --verify PROGRAM PUBLIC_KEY_HEX
hephaestus-pack --extract PROGRAM PUBLIC_KEY_HEX NEW_DIRECTORY
hephaestus-pack [--offline] STUB RECIPE.json SIGNING_KEY.pk8 OUTPUT_DIRECTORY";

pub fn keygen(path: &Path) -> Result<()> {
    let bytes =
        Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| "Cannot generate key.")?;
    let key = Ed25519KeyPair::from_pkcs8(bytes.as_ref()).map_err(|_| "Invalid generated key.")?;
    let mut options = File::options();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes.as_ref())?;
    file.sync_all()?;
    println!("{}", hex::encode(key.public_key().as_ref()));
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Group {
    modules: Vec<String>,
    sha256: BTreeMap<String, String>,
}

fn target(stub: &Path) -> Result<&'static str> {
    let mut header = [0; 64];
    File::open(stub)?.read_exact(&mut header)?;
    if &header[..2] == b"MZ" {
        Ok("windows-x64")
    } else if &header[..6] == b"\x7fELF\x02\x01" && header[18..20] == [62, 0] {
        Ok("linux-x64")
    } else if header[..8] == [0xcf, 0xfa, 0xed, 0xfe, 12, 0, 0, 1] {
        Ok("macos-arm64")
    } else {
        Err("Expected Windows x64, Linux x64 or macOS arm64.".into())
    }
}

fn bounded(root: &Path, name: &str) -> Result<PathBuf> {
    if name.contains(['\\', ':']) || name.split('/').any(|p| matches!(p, "" | "." | "..")) {
        return Err(format!("Invalid resource name {name}.").into());
    }
    let file = root
        .join(name)
        .canonicalize()
        .map_err(|e| format!("{name}: {e}"))?;
    if !file.starts_with(root) || !file.is_file() {
        return Err(format!("Resource outside the staging area: {name}.").into());
    }
    Ok(file)
}

pub fn recipe(stub: &Path, resources: &Path, quality: bool) -> Result<Recipe> {
    let target = target(stub)?;
    let root = Path::new(".").canonicalize()?;
    let resources = resources.canonicalize()?;
    let lock = root.join("assets/offline").join(format!("{target}.json"));
    let groups: Vec<Group> = serde_json::from_reader(File::open(&lock).map_err(|e| {
        format!(
            "Run --bundle from the Hephaestus repository. {}: {e}",
            lock.display()
        )
    })?)?;
    let mut files = Vec::new();
    let mut add = |source: PathBuf, path: &str, modules: Vec<String>, sha256: Option<String>| {
        files.push(Input {
            source,
            path: path.into(),
            modules,
            sha256,
            _legacy_group: None,
        });
    };
    for group in groups {
        for (path, hash) in group.sha256 {
            add(
                bounded(&resources, &path)?,
                &path,
                group.modules.clone(),
                Some(hash),
            );
        }
    }
    if quality {
        let path = hephaestus_package::QUALITY_MODEL;
        add(
            bounded(&resources, path)?,
            path,
            vec!["timing".into()],
            Some(hephaestus_package::QUALITY_SHA256.into()),
        );
    }
    for path in [
        "autoload/kite.Hephaestus.lua",
        "include/kite/AssContext.lua",
        "include/kite/Automatons.lua",
        "include/kite/Core.lua",
        "include/kite/Hephaestus.lua",
        "include/kite/LocalModules.lua",
        "include/kite/MotionEngine.lua",
        "include/kite/PyBridge.lua",
        "include/kite/ShapeOptimizer.lua",
        "include/kite/Timing.lua",
        "include/kite/UI.lua",
    ] {
        add(
            bounded(&root, &format!("integrations/aegisub/{path}"))?,
            &format!("automation/{path}"),
            vec![],
            None,
        );
    }
    let bin = stub
        .canonicalize()?
        .parent()
        .ok_or("Invalid program folder.")?
        .to_path_buf();
    let launcher = match target {
        "windows-x64" => "hephaestus-launch.exe",
        _ => "hephaestus-launch",
    };
    let desktop = match target {
        "windows-x64" => "Hephaestus.exe",
        "macos-arm64" => "Hephaestus.app/Contents/MacOS/hephaestus",
        _ => "Hephaestus",
    };
    let executable = bounded(&bin, launcher)?;
    if self::target(&executable)? != target {
        return Err("The launcher and program are for different platforms.".into());
    }
    add(
        executable,
        &format!("tools/desktop/{desktop}"),
        vec![],
        None,
    );
    if target == "macos-arm64" {
        for file in ["Info.plist", "Resources/Hephaestus.icns"] {
            let name = format!("Hephaestus.app/Contents/{file}");
            add(
                bounded(&bin, &name)?,
                &format!("tools/desktop/{name}"),
                vec![],
                None,
            );
        }
    }
    if target != "windows-x64" {
        let file = if target == "linux-x64" {
            "libhephaestus_bridge.so"
        } else {
            "libhephaestus_bridge.dylib"
        };
        add(bounded(&bin, file)?, &format!("libs/{file}"), vec![], None);
    }
    add(
        bounded(&root, "LICENSE")?,
        "licenses/Hephaestus.txt",
        vec![],
        None,
    );
    for file in [
        "image-libraries.txt",
        "libjpeg-turbo.txt",
        "samplerate.txt",
        "vocal-models.txt",
        "offline-sources.txt",
    ] {
        add(
            bounded(&root, &format!("assets/{file}"))?,
            &format!("licenses/{file}"),
            vec![],
            None,
        );
    }
    Ok(Recipe {
        base_url: String::new(),
        version: env!("CARGO_PKG_VERSION").into(),
        files,
    })
}
