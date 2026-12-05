use std::{
    borrow::Cow,
    path::{Path, PathBuf},
};

pub mod install;
pub mod mask;
pub mod muxing;
pub mod track_history;

use gpui::{div, prelude::*, px, rgb};

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Device {
    #[default]
    Auto,
    Cpu,
    Cuda,
    DirectMl,
}

impl Device {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cpu => "cpu",
            Self::Cuda => "cuda",
            Self::DirectMl => "directml",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        [Self::Auto, Self::Cpu, Self::Cuda, Self::DirectMl]
            .into_iter()
            .find(|d| d.as_str() == name)
    }
}

#[derive(Clone, Default)]
pub struct Settings {
    pub home: PathBuf,
    pub separator: Option<PathBuf>,
    pub separator_models: Option<PathBuf>,
    pub device: Device,
    pub available: Vec<Device>,
    pub adapter: Option<String>,
}

pub struct Finding {
    pub name: String,
    pub ready: bool,
    pub required: bool,
    pub detail: String,
}

pub struct Report {
    pub version: String,
    pub ready: bool,
    pub findings: Vec<Finding>,
}

pub struct Services {
    pub load_settings: fn(&Path, &Path) -> Settings,
    pub doctor: fn(&Path, &Path, &str, Device) -> Result<Report, String>,
    pub devices: fn(&Path) -> (Vec<Device>, Option<String>),
    pub save: fn(&Path, &Settings) -> Result<(), String>,
}

const WORDMARK: &str = "hephaestus.svg";

struct Artwork;

impl gpui::AssetSource for Artwork {
    fn load(&self, name: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let bytes = include_bytes!("../../../assets/hephaestus.svg");
        Ok((name == WORDMARK).then(|| Cow::Borrowed(bytes.as_slice())))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<gpui::SharedString>> {
        if path.is_empty() {
            Ok(vec![WORDMARK.into()])
        } else {
            Ok(vec![])
        }
    }
}

fn heading(label: &'static str) -> gpui::Div {
    let logo = gpui::ImageSource::Resource(gpui::Resource::Embedded(WORDMARK.into()));
    div()
        .flex()
        .items_center()
        .justify_between()
        .child(gpui::img(logo).w(px(224.)).h(px(56.)))
        .child(div().text_xl().child(label))
}

fn button(label: &'static str, selected: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(label)
        .cursor_pointer()
        .rounded_md()
        .px_3()
        .py_1()
        .bg(rgb(if selected { 0x6a4727 } else { 0x33373e }))
        .hover(|el| el.bg(rgb(if selected { 0x795332 } else { 0x424750 })))
        .child(label)
}
