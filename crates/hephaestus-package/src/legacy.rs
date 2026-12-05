use crate::{Result, atomic, legacy_assets, providers};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::Write,
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const MODULES: [(&str, &str); 5] = [
    ("autoblur", "blur"),
    ("png2ass", "drawing"),
    ("automask", "mask"),
    ("automotion", "motion"),
    ("chrono_audio", "timing"),
];

pub(super) struct Previous {
    manifest: Value,
    digest: String,
    locks: Vec<File>,
}

fn generation(name: &str) -> bool {
    name.rsplit_once('-').is_some_and(|(version, suffix)| {
        matches!(version, "v1.2.0" | "v1.2.1")
            && suffix.len() == 8
            && suffix.bytes().all(|c| c.is_ascii_hexdigit())
    })
}

fn recognized(v: &Value) -> bool {
    if v["version"] != 1 || !v["source"].is_string() {
        return false;
    }
    let Some(modules) = v["modules"].as_array() else {
        return false;
    };
    if !modules
        .iter()
        .all(|m| MODULES.iter().any(|(old, _)| m == *old))
    {
        return false;
    }
    if v["healthy"] == false && modules.is_empty() {
        return v["tools"]["scxvid"].is_string() && v["tools"]["ffmpeg"].is_string();
    }
    matches!(v["release"].as_str(), Some("1.2.0" | "1.2.1"))
        && v["healthy"] == true
        && v["source_digest"]
            .as_str()
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
}

pub(crate) fn configured_home(profile: &Path) -> Option<PathBuf> {
    ["config/kite.Automatons.json", "config/kite.Olympus.json"]
        .iter()
        .find_map(|name| registered_home(&profile.join(name)))
}

pub fn installed_modules(home: &Path) -> BTreeSet<String> {
    let state = crate::load_object(&home.join("native.json")).unwrap_or_default();
    let mut selected = BTreeSet::new();
    if let Some(modules) = state["modules"].as_array() {
        selected.extend(modules.iter().filter_map(|v| v.as_str()).map(str::to_owned));
    }
    let previous = home.join("olympus.json");
    if legacy_assets::ordinary(home, &previous).unwrap_or(false)
        && let Ok(old) = crate::load_object(&previous)
        && recognized(&old)
    {
        previous_modules(&old, &mut selected);
    }
    selected
}

fn previous_modules(manifest: &Value, selected: &mut BTreeSet<String>) {
    for (old, new) in MODULES {
        if manifest["modules"]
            .as_array()
            .is_some_and(|a| a.iter().any(|m| m == old))
        {
            selected.insert(new.to_owned());
        }
    }
}

fn registered_home(config: &Path) -> Option<PathBuf> {
    let config = crate::load_object(config).ok()?;
    let home = PathBuf::from(config["home"].as_str()?);
    if !home.is_absolute() || home.parent().is_none() {
        return None;
    }
    installed(&home).then_some(home)
}

pub(crate) fn installed(home: &Path) -> bool {
    let state = crate::load_object(&home.join("native.json")).unwrap_or_default();
    let active = crate::release_id(&state).is_some_and(|id| {
        home.join("releases")
            .join(id)
            .join("bin/hephaestus.exe")
            .is_file()
    });
    active
        || crate::load_object(&home.join("olympus.json"))
            .ok()
            .is_some_and(|v| recognized(&v))
}

impl Previous {
    pub(super) fn open(home: &Path) -> Result<Option<Self>> {
        let path = home.join("olympus.json");
        if !legacy_assets::ordinary(home, &path)? {
            return Ok(None);
        }
        let Ok(old) = crate::load_object(&path) else {
            return Ok(None);
        };
        if !recognized(&old) {
            return Ok(None);
        }
        let mut locks = Vec::new();
        for name in ["install.lock", "release.lock"] {
            let p = home.join(name);
            if fs::symlink_metadata(&p).is_ok() && !legacy_assets::ordinary(home, &p)? {
                return Err("The previous installation has a redirected lock file.".into());
            }
            locks.push(
                File::options()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .share_mode(0)
                    .open(p)
                    .map_err(|e| format!("Close the previous installer and retry. {e}"))?,
            );
        }
        let bytes = fs::read(path)?;
        let old: Value =
            serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))?;
        if !recognized(&old) {
            return Ok(None);
        }
        Ok(Some(Self {
            manifest: old,
            digest: blake3::hash(&bytes).to_hex().to_string(),
            locks,
        }))
    }

    pub(super) fn modules(&self, selection: &mut BTreeSet<String>) {
        previous_modules(&self.manifest, selection);
    }

    pub(super) fn retire(
        self,
        home: &Path,
        version: &Path,
        profile: &Path,
        selected: &BTreeSet<String>,
    ) -> Result<()> {
        for module in selected {
            let check = Command::new(version.join("bin/hephaestus.exe"))
                .args(["doctor", "--home"])
                .arg(home)
                .args(["--module", module, "--device", "cpu"])
                .creation_flags(0x08000000)
                .output()?;
            if !check.status.success() {
                return Err(
                    format!("The installed {module} engine failed its runtime check.").into(),
                );
            }
        }
        let mut names = Vec::new();
        let roots = home.join("runtimes");
        if legacy_assets::ordinary(home, &roots)? {
            for item in fs::read_dir(roots)? {
                let name = item?.file_name();
                if name.to_str().is_some_and(generation) {
                    names.push(Path::new("runtimes").join(name));
                }
            }
        }
        if self.manifest["python"]
            .as_str()
            .is_some_and(|p| Path::new(p) == home.join("runtime/Scripts/python.exe"))
        {
            names.push(PathBuf::from("runtime"));
        }
        let journal = home.join("native-retirement.json");
        if fs::symlink_metadata(&journal).is_ok() && !legacy_assets::ordinary(home, &journal)? {
            return Err("The migration record is redirected.".into());
        }
        let record = crate::load_object(&journal)?;
        let mut prepared: BTreeSet<PathBuf> = if record["source"] == self.digest {
            serde_json::from_value(record["runtimes"].clone())?
        } else {
            BTreeSet::new()
        };
        let config_path = profile.join("config/kite.Automatons.json");
        let mut settings = crate::load_object(&config_path)?;
        let before = settings.clone();
        let mut managed = Vec::new();
        names.sort_by_key(|name| {
            Some(home.join(name).join("Scripts/python.exe")).as_deref()
                != self.manifest["python"].as_str().map(Path::new)
        });
        for name in names {
            let dir = home.join(&name);
            if !legacy_assets::ordinary(home, &dir)? {
                continue;
            }
            if !prepared.contains(&name) {
                let python = dir.join("Scripts/python.exe");
                let site = dir.join("Lib/site-packages");
                if !legacy_assets::ordinary(home, &python)?
                    || !legacy_assets::ordinary(home, &site)?
                    || !legacy_assets::ordinary(home, &dir.join("pyvenv.cfg"))?
                {
                    continue;
                }
                let mut product = false;
                for item in fs::read_dir(site)? {
                    let item = item?;
                    let file = item.file_name();
                    let n = file.to_string_lossy();
                    if n.starts_with("fansub_automatons-") && n.ends_with(".dist-info") {
                        let metadata = item.path().join("METADATA");
                        product = legacy_assets::ordinary(home, &metadata)?
                            && fs::read_to_string(metadata)?
                                .lines()
                                .any(|l| l.eq_ignore_ascii_case("Name: fansub-automatons"));
                        if product {
                            break;
                        }
                    }
                }
                if !product {
                    continue;
                }
                providers::preserve(home, &self.manifest, &python)?;
                prepared.insert(name.clone());
                atomic(
                    &journal,
                    &serde_json::to_vec(
                        &serde_json::json!({"source": self.digest, "runtimes": prepared}),
                    )?,
                )?;
            }
            for (key, replacement) in [
                ("separator", "providers/separator"),
                ("separator_models", "providers/separator/models"),
            ] {
                if settings[key]
                    .as_str()
                    .is_some_and(|p| Path::new(p).starts_with(&dir))
                {
                    let replacement = home.join(replacement);
                    if !replacement.is_dir() {
                        return Err(format!(
                            "The selected {key} is still in use by the previous runtime."
                        )
                        .into());
                    }
                    settings[key] = serde_json::to_value(replacement)?;
                }
            }
            managed.push(name);
        }
        if settings != before {
            atomic(&config_path, &serde_json::to_vec_pretty(&settings)?)?;
        }
        let powershell = PathBuf::from(
            std::env::var_os("SystemRoot").ok_or("Windows system folder unavailable.")?,
        )
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let mut child = Command::new(powershell)
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "& ([scriptblock]::Create([Console]::In.ReadToEnd()))",
            ])
            .env("HEPHAESTUS_MIGRATION_HOME", home)
            .env(
                "HEPHAESTUS_MIGRATION_RUNTIMES",
                serde_json::to_string(&managed)?,
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(0x08000000)
            .spawn()?;
        child
            .stdin
            .take()
            .ok_or("Missing migration input.")?
            .write_all(include_bytes!("retire-python.ps1"))?;
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
        }
        legacy_assets::clean(home, &self.manifest)?;
        if selected.contains("mask") {
            legacy_assets::clean_mask_models(home, version)?;
        }
        if journal.is_file() {
            fs::remove_file(&journal)?;
        }
        fs::remove_file(home.join("olympus.json"))?;
        drop(self.locks);
        for name in ["install.lock", "release.lock"] {
            let p = home.join(name);
            if matches!(fs::read(&p).as_deref(), Ok(b"") | Ok(b"0")) {
                let _ = fs::remove_file(p);
            }
        }
        Ok(())
    }
}
