pub mod geometry;
#[cfg(feature = "gpui")]
mod image;
#[cfg(feature = "gpui")]
pub mod number;
#[cfg(feature = "gpui")]
pub use image::image_from_bgra;

use serde::Deserialize;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

pub struct Output {
    file: Option<File>,
    path: PathBuf,
}

impl Output {
    pub fn reserve(path: &Path) -> Result<Self, String> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
        let file = options
            .open(path)
            .map_err(|e| format!("Cannot create {}: {e}", path.display()))?;
        Ok(Self {
            file: Some(file),
            path: path.to_owned(),
        })
    }

    pub fn write(self, bytes: &[u8]) -> Result<(), String> {
        self.write_with(|out| out.write_all(bytes).map_err(|e| e.to_string()))
    }

    pub fn write_with(
        mut self,
        write: impl FnOnce(&mut BufWriter<&mut File>) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut out = BufWriter::new(self.file.as_mut().unwrap());
        write(&mut out)?;
        out.flush().map_err(|e| e.to_string())?;
        drop(out);
        self.file.take();
        Ok(())
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            drop(file);
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[derive(Deserialize)]
pub struct SharedFrame {
    mapping: String,
    pub width: u32,
    pub height: u32,
    pub pitch: usize,
    pub flipped: bool,
}

#[cfg(windows)]
impl SharedFrame {
    pub fn with_bytes<T>(&self, read: impl FnOnce(&[u8]) -> T) -> Result<T, String> {
        use windows_sys::Win32::{
            Foundation::CloseHandle,
            System::Memory::{
                FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW,
                UnmapViewOfFile,
            },
        };
        let token = self
            .mapping
            .strip_prefix("Local\\hephaestus-frame-")
            .unwrap_or("");
        let row = self.width as usize * 4;
        let length = self.pitch.checked_mul(self.height as usize).unwrap_or(0);
        if token.len() != 32
            || !token.bytes().all(|b| b.is_ascii_hexdigit())
            || row == 0
            || self.pitch < row
            || length == 0
            || length > 512 * 1024 * 1024
        {
            return Err("Invalid shared BGRA frame.".into());
        }
        let name: Vec<_> = self.mapping.encode_utf16().chain([0]).collect();
        let handle = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let mapping = unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, length) };
        let error = std::io::Error::last_os_error();
        unsafe {
            CloseHandle(handle);
        }
        if mapping.Value.is_null() {
            return Err(error.to_string());
        }
        struct MappedView(MEMORY_MAPPED_VIEW_ADDRESS);
        impl Drop for MappedView {
            fn drop(&mut self) {
                unsafe {
                    UnmapViewOfFile(self.0);
                }
            }
        }
        let view = MappedView(mapping);
        let pixels = unsafe { std::slice::from_raw_parts(view.0.Value.cast::<u8>(), length) };
        Ok(read(pixels))
    }
}

#[cfg(not(windows))]
impl SharedFrame {
    pub fn with_bytes<T>(&self, _read: impl FnOnce(&[u8]) -> T) -> Result<T, String> {
        Err("Shared video frames require Windows.".into())
    }
}
