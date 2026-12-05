use super::{execute, lock_input, media_command, session, string_path};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{BufWriter, Read, Write},
    path::{Path, PathBuf},
};

pub struct FileToAttach {
    pub path: PathBuf,
    pub name: String,
    pub mime: Option<String>,
    pub description: Option<String>,
}

impl FileToAttach {
    pub fn local(path: PathBuf) -> Result<Self, String> {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("Invalid attachment name")?
            .to_owned();
        Ok(Self {
            path,
            name,
            mime: None,
            description: None,
        })
    }
}

pub fn read_ass(
    source: &Path,
    folder: &Path,
    font_dirs: &mut Vec<PathBuf>,
    files: &mut Vec<FileToAttach>,
) -> Result<(), String> {
    let text = super::read_ass_text(source)?;
    let mut lines = text.trim_start_matches('\u{feff}').lines().peekable();
    let mut section = false;
    while let Some(line) = lines.next() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            section =
                line.eq_ignore_ascii_case("[Fonts]") || line.eq_ignore_ascii_case("[Graphics]");
            continue;
        }
        if !section || line.is_empty() || line.starts_with(';') {
            continue;
        }
        let name = line
            .strip_prefix("fontname:")
            .or_else(|| line.strip_prefix("filename:"))
            .map(str::trim)
            .ok_or("Invalid ASS attachment header")?;
        if name.is_empty() || name.contains(['/', '\\', ':']) || name.chars().any(char::is_control)
        {
            return Err(format!("Invalid ASS attachment name: {name}"));
        }
        let dir = folder.join(format!("ass-{}", files.len()));
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut path = dir.join(format!("embedded-{}", files.len()));
        if let Some(ext) = Path::new(name)
            .extension()
            .and_then(|ext| ext.to_str())
            .filter(|ext| ext.len() <= 12 && ext.bytes().all(|ch| ch.is_ascii_alphanumeric()))
        {
            path.set_extension(ext);
        }
        let file = File::create(&path).map_err(|e| e.to_string())?;
        let mut output = BufWriter::new(file);
        let mut wrote = false;
        while let Some(line) = lines.next_if(|line| {
            !line.is_empty()
                && line.bytes().all(|b| (33..=96).contains(&b))
                && !(line.starts_with('[')
                    && [
                        "[Events]",
                        "[Fonts]",
                        "[Graphics]",
                        "[Script Info]",
                        "[V4 Styles]",
                        "[V4+ Styles]",
                        "[Aegisub Project Garbage]",
                        "[Aegisub Extradata]",
                    ]
                    .iter()
                    .any(|section| line.eq_ignore_ascii_case(section)))
        }) {
            session::check_cancel()?;
            if line.len() > 80 || line.len() % 4 == 1 {
                return Err(format!("Invalid ASS attachment data: {name}"));
            }
            for group in line.as_bytes().chunks(4) {
                let mut n = [0u8; 4];
                for (dst, byte) in n.iter_mut().zip(group) {
                    *dst = byte - 33;
                }
                let decoded = [
                    n[0] << 2 | n[1] >> 4,
                    n[1] << 4 | n[2] >> 2,
                    n[2] << 6 | n[3],
                ];
                output
                    .write_all(&decoded[..group.len() - 1])
                    .map_err(|e| e.to_string())?;
            }
            wrote = true;
            if line.len() < 80 {
                break;
            }
        }
        if !wrote {
            return Err(format!("Empty ASS attachment: {name}"));
        }
        output.flush().map_err(|e| e.to_string())?;
        if super::fonts::font_extension(&path) {
            font_dirs.push(dir);
        }
        files.push(FileToAttach {
            path,
            name: name.to_owned(),
            mime: None,
            description: None,
        });
    }
    Ok(())
}

struct Expected {
    name: String,
    digest: [u8; 32],
    size: u64,
    mime: Option<String>,
    description: Option<String>,
}

pub struct Inventory(BTreeMap<String, Expected>);

fn digest(mut file: File) -> Result<[u8; 32], String> {
    let mut hash = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        session::check_cancel()?;
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(hash.finalize().into());
        }
        hash.update(&buf[..n]);
    }
}

impl Inventory {
    pub fn append(
        files: Vec<FileToAttach>,
        args: &mut Vec<String>,
        leases: &mut Vec<File>,
    ) -> Result<Self, String> {
        let mut names: BTreeMap<String, Expected> = BTreeMap::new();
        let mut contents = BTreeSet::new();
        for file in files {
            let key = file.name.to_lowercase();
            leases.push(lock_input(&file.path)?);
            let source = leases.last().unwrap();
            let size = source.metadata().map_err(|e| e.to_string())?.len();
            let digest = digest(source.try_clone().map_err(|e| e.to_string())?)?;
            if let Some(previous) = names.get(&key) {
                if previous.digest != digest {
                    return Err(format!("Conflicting attachment name: {}", file.name));
                }
                continue;
            }
            if !contents.insert(digest) {
                continue;
            }
            args.extend(["--attachment-name".into(), file.name.clone()]);
            if let Some(mime) = &file.mime {
                args.extend(["--attachment-mime-type".into(), mime.clone()]);
            }
            if let Some(description) = &file.description {
                args.extend(["--attachment-description".into(), description.clone()]);
            }
            args.extend(["--attach-file".into(), string_path(&file.path)?]);
            names.insert(
                key,
                Expected {
                    name: file.name,
                    digest,
                    size,
                    mime: file.mime,
                    description: file.description,
                },
            );
        }
        Ok(Self(names))
    }

    pub fn verify(&self, output: &Path, info: &Value, stage: &Path) -> Result<(), String> {
        let items = info["attachments"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        if items.len() != self.0.len() {
            return Err("Muxed attachment inventory differs from the request".into());
        }
        if items.is_empty() {
            return Ok(());
        }
        let mut extract = media_command("mkvextract")?;
        extract.arg(output).arg("attachments");
        let mut checked = BTreeSet::new();
        let mut files = Vec::new();
        for item in items {
            let name = item["file_name"]
                .as_str()
                .ok_or("Missing attachment name")?;
            let expected = self
                .0
                .get(&name.to_lowercase())
                .ok_or_else(|| format!("Unexpected attachment: {name}"))?;
            if !checked.insert(name.to_lowercase())
                || name != expected.name
                || item["size"].as_u64() != Some(expected.size)
                || expected
                    .mime
                    .as_ref()
                    .is_some_and(|s| item["content_type"].as_str() != Some(s))
                || expected
                    .description
                    .as_ref()
                    .is_some_and(|s| item["description"].as_str().unwrap_or("") != s)
            {
                return Err(format!("Unexpected attachment metadata: {name}"));
            }
            let id = item["id"].as_u64().ok_or("Missing attachment ID")?;
            let temp = stage.join(format!("verify-attachment-{id}"));
            extract.arg(format!("{id}:{}", temp.display()));
            files.push((temp, expected));
        }
        execute(&mut extract)?;
        for (temp, expected) in files {
            if digest(File::open(temp).map_err(|e| e.to_string())?)? != expected.digest {
                return Err(format!("Attachment content differs: {}", expected.name));
            }
        }
        Ok(())
    }
}
