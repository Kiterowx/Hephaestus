use super::{Chapters, Request, Track, has_chapters, identify, mux, tagged};
use serde::Deserialize;
use serde_json::Value;
use std::{
    ffi::OsStr,
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

static CANCELLED: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
static ACTIVE_PIPE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[derive(Clone)]
pub struct Row {
    pub source: PathBuf,
    pub source_label: String,
    pub id: u64,
    pub kind: String,
    pub codec: String,
    pub name: String,
    pub language: String,
    pub default: bool,
    pub forced: bool,
    pub hearing_impaired: bool,
    pub selected: bool,
}

#[derive(Clone)]
pub struct Composer {
    pub rows: Vec<Row>,
    pub output: PathBuf,
    pub chapters: Option<Chapters>,
    pub chapter_sources: Vec<PathBuf>,
    pub font_dirs: Vec<PathBuf>,
    pub attachments: Vec<PathBuf>,
    pub tagged: bool,
    pub group: String,
    pub series: String,
    pub episode: String,
    pub credit: String,
    pub bd: bool,
    pub release_dir: PathBuf,
    snapshot: PathBuf,
    script: Option<PathBuf>,
    leases: Vec<std::sync::Arc<File>>,
}

impl Composer {
    pub fn add_source(&mut self, source: &Path) -> Result<(), String> {
        let path = source
            .canonicalize()
            .map_err(|e| format!("{}: {e}", source.display()))?;
        if self.rows.iter().any(|r| r.source == path) {
            return Ok(());
        }
        let lease = super::lock_input(&path)?;
        let info = identify(&path)?;
        self.leases.push(std::sync::Arc::new(lease));
        let label = path.file_name().unwrap_or_default().to_string_lossy();
        for t in info["tracks"].as_array().unwrap() {
            let kind = t["type"].as_str().unwrap_or("");
            if !matches!(kind, "video" | "audio" | "subtitles") {
                continue;
            }
            let p = &t["properties"];
            self.rows.push(Row {
                source: path.clone(),
                source_label: label.to_string(),
                id: t["id"].as_u64().ok_or("Missing track ID")?,
                kind: kind.into(),
                codec: t["codec"].as_str().unwrap_or("").into(),
                name: p["track_name"].as_str().unwrap_or("").into(),
                language: p["language_ietf"]
                    .as_str()
                    .or_else(|| p["language"].as_str())
                    .unwrap_or("und")
                    .into(),
                selected: true,
                default: p["default_track"].as_bool().unwrap_or(true),
                forced: p["forced_track"].as_bool().unwrap_or(false),
                hearing_impaired: p["flag_hearing_impaired"].as_bool().unwrap_or(false),
            });
        }
        if has_chapters(&info) {
            self.chapter_sources.push(path);
        }
        Ok(())
    }

    pub fn reset_cancel(&self) {
        CANCELLED.store(false, Ordering::SeqCst);
    }

    pub fn submit(&self) -> Result<Value, String> {
        check_cancel()?;
        let tracks = self
            .rows
            .iter()
            .filter(|r| r.selected)
            .map(|r| Track {
                source: r.source.clone(),
                id: r.id,
                language: (!r.language.trim().is_empty()).then(|| r.language.trim().to_owned()),
                name: Some(r.name.clone()),
                default: Some(r.default),
                forced: Some(r.forced),
                hearing_impaired: Some(r.hearing_impaired),
            })
            .collect();
        mux(
            Request {
                tracks,
                chapters: self.chapters.clone(),
                fonts: Vec::new(),
                attachments: self.attachments.clone(),
                font_dirs: self.font_dirs.clone(),
                system_fonts: Some(true),
                tagged: self.tagged.then(|| tagged::Tagged {
                    group: self.group.clone(),
                    series: self.series.clone(),
                    episode: self.episode.clone(),
                    credit: self.credit.clone(),
                    bd: self.bd,
                }),
            },
            Path::new("."),
            if self.tagged {
                &self.release_dir
            } else {
                &self.output
            },
            self.script
                .as_deref()
                .map(|script| (self.snapshot.as_path(), script)),
        )
    }

    pub fn cancel(&self) {
        CANCELLED.store(true, Ordering::SeqCst);
    }
}

#[derive(Deserialize)]
struct Input {
    video: PathBuf,
    audio: PathBuf,
    snapshot: PathBuf,
    script_name: String,
    script_path: Option<PathBuf>,
    #[serde(default)]
    tagged: bool,
    #[serde(default)]
    last_group: String,
    #[serde(default)]
    credit: String,
    #[serde(default)]
    sub_lang: String,
}

fn optional(path: &Path) -> Result<Option<PathBuf>, String> {
    if path.as_os_str().is_empty() {
        return Ok(None);
    }
    path.canonicalize()
        .map(Some)
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn compose(
    input: Input,
    edit: impl FnOnce(Composer) -> Result<Option<Value>, String>,
) -> Result<Value, String> {
    let video = optional(&input.video)?;
    let audio = optional(&input.audio)?;
    let snapshot = input.snapshot.canonicalize().map_err(|e| e.to_string())?;
    let script = input.script_path.filter(|path| super::is_ass(path));
    let script_file = script.as_deref().and_then(|p| p.canonicalize().ok());
    let script_dir = script_file
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_owned);
    let anchor = if video.is_some() {
        input.video
    } else if audio.is_some() {
        input.audio
    } else {
        script.clone().unwrap_or_default()
    };
    let mut project = Composer {
        rows: Vec::new(),
        output: PathBuf::new(),
        chapters: None,
        chapter_sources: Vec::new(),
        font_dirs: Vec::new(),
        attachments: Vec::new(),
        tagged: input.tagged,
        group: String::new(),
        series: String::new(),
        episode: String::new(),
        credit: input.credit,
        bd: false,
        release_dir: PathBuf::new(),
        snapshot: snapshot.clone(),
        script,
        leases: Vec::new(),
    };
    for source in [&video, &audio].into_iter().flatten().chain([&snapshot]) {
        project.add_source(source)?;
    }
    let sub_lang = tagged::language(&input.sub_lang);
    for row in &mut project.rows {
        row.selected = (video.as_ref() == Some(&row.source) && row.kind == "video")
            || (audio.as_ref() == Some(&row.source) && row.kind == "audio")
            || row.source == snapshot;
        if row.source == snapshot {
            row.source_label = if input.script_name.is_empty() {
                "Current ASS".into()
            } else {
                format!("Current ASS · {}", input.script_name)
            };
            row.language = sub_lang.clone();
        }
    }
    if input.tagged {
        for kind in ["video", "audio"] {
            let mut first = true;
            for row in project
                .rows
                .iter_mut()
                .filter(|r| r.selected && r.kind == kind)
            {
                row.selected = first;
                first = false;
            }
        }
    }
    if let Some(stem) = anchor.file_stem() {
        project.output = anchor.with_file_name(format!("{} - mux.mkv", stem.to_string_lossy()));
        project.release_dir = anchor.with_file_name("releases");
    }
    let chapter = tagged::infer(
        &mut project,
        &anchor,
        &input.script_name,
        &input.last_group,
        script_dir.as_deref(),
    );
    project.chapters = match (input.tagged, chapter, &video) {
        (true, Some(file), _) => Some(Chapters::File(file)),
        (_, _, Some(video)) if project.chapter_sources.contains(video) => {
            Some(Chapters::Source(video.clone()))
        }
        _ => None,
    };
    Ok(edit(project)?.unwrap_or(Value::Null))
}

pub(super) fn check_cancel() -> Result<(), String> {
    if CANCELLED.load(Ordering::SeqCst) {
        return Err("Muxing cancelled.".into());
    }
    #[cfg(windows)]
    {
        use std::ptr::null_mut;
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        let handle = ACTIVE_PIPE.load(Ordering::SeqCst);
        if handle != 0
            && unsafe {
                PeekNamedPipe(
                    handle as _,
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            } == 0
        {
            return Err("Muxing cancelled.".into());
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn child_job(
    child: &std::process::Child,
) -> Result<std::os::windows::io::OwnedHandle, String> {
    use std::{
        mem::size_of,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        ptr::null,
    };
    use windows_sys::Win32::System::JobObjects::*;
    let job = unsafe { CreateJobObjectW(null(), null()) };
    if job.is_null() {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(job) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    } == 0
        || unsafe { AssignProcessToJobObject(job, child.as_raw_handle()) } == 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(handle)
}

pub fn session(
    path: &OsStr,
    edit: impl FnOnce(Composer) -> Result<Option<Value>, String>,
) -> Result<(), String> {
    if !path
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\.\pipe\hephaestus-"))
        .is_some_and(|token| token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err("Invalid muxing session name.".into());
    }
    let mut stream = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        ACTIVE_PIPE.store(stream.as_raw_handle() as usize, Ordering::SeqCst);
    }
    let response = read_input(&stream).and_then(|input| compose(input, edit));
    CANCELLED.store(true, Ordering::SeqCst);
    #[cfg(windows)]
    ACTIVE_PIPE.store(0, Ordering::SeqCst);
    match response {
        Ok(value) => stream
            .write_all(value.to_string().as_bytes())
            .map_err(|e| e.to_string()),
        Err(message) => {
            let _ = stream.write_all(message.as_bytes());
            Err(message)
        }
    }
}

fn read_input(stream: &File) -> Result<Input, String> {
    let mut data = Vec::new();
    BufReader::new(stream)
        .take(1024 * 1024)
        .read_until(b'\n', &mut data)
        .map_err(|e| e.to_string())?;
    if !data.ends_with(b"\n") {
        return Err("Incomplete mux request".into());
    }
    serde_json::from_slice(&data).map_err(|e| e.to_string())
}
