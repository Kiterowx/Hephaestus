use super::{
    PROGRAM, QUALITY_MODEL, QUALITY_SHA256, Result, SETTINGS, TOOL_SETTINGS, check_path,
    legacy_version, load_object, ordinary, release_id, source_matches, target,
};
use serde_json::Value;
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

pub(super) fn home(profile: &Path) -> Option<PathBuf> {
    let config = load_object(&profile.join(SETTINGS)).ok()?;
    let home = PathBuf::from(config["home"].as_str()?);
    if !home.is_absolute() || home.parent().is_none() {
        return None;
    }
    let state = load_object(&home.join("native.json")).ok()?;
    let exe = home.join("releases").join(release_id(&state)?).join(PROGRAM);
    (legacy_version(&state) && ordinary(&home, &exe).ok()? && exe.is_file()).then_some(home)
}

pub(super) fn settings(
    home: &Path,
    profile: &Path,
    config: &mut Value,
    actions: &mut Vec<(String, Vec<u8>)>,
) -> Result<()> {
    if !target(home, profile, SETTINGS)?.try_exists()? {
        let previous = load_object(&profile.join(SETTINGS))?;
        if previous["separator_models"].is_string() {
            config["separator_models"] = previous["separator_models"].clone();
        }
    }
    if !target(home, profile, TOOL_SETTINGS)?.try_exists()? {
        let mut tools = load_object(&profile.join(TOOL_SETTINGS))?;
        let entries = tools.as_object_mut().unwrap();
        entries.retain(|key, _| {
            matches!(
                key.as_str(),
                "kite.AutoBlur" | "kite.AutoDrawing" | "kite.AutoMask" | "kite.AutoMotion"
                    | "kite.AutoMuxing" | "kite.AutoTiming"
            )
        });
        if !entries.is_empty() {
            actions.push((TOOL_SETTINGS.into(), serde_json::to_vec_pretty(&tools)?));
        }
    }
    Ok(())
}

pub(super) fn quality(home: &Path, state: &Value) -> Result<bool> {
    let dest = home.join(QUALITY_MODEL);
    check_path(home, &dest)?;
    if dest.try_exists()? {
        if !source_matches(&mut File::open(&dest)?, QUALITY_SHA256)? {
            return Err("The existing Quality file is invalid. Move it to a backup folder and retry.".into());
        }
        return Ok(true);
    }
    let id = release_id(state).ok_or("Invalid 2.2 installation record.")?;
    let source = home.join("releases").join(id).join(QUALITY_MODEL);
    if !ordinary(home, &source)? || !source.is_file() {
        return Ok(false);
    }
    let mut input = File::open(&source)?;
    if !source_matches(&mut input, QUALITY_SHA256)? {
        return Ok(false);
    }
    let dir = dest.parent().unwrap();
    fs::create_dir_all(dir)?;
    if fs::hard_link(&source, &dest).is_err() {
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        io::copy(&mut input, &mut tmp)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(dest)?;
    }
    Ok(true)
}
