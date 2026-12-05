#[cfg(feature = "gpui")]
mod image;
#[cfg(feature = "gpui")]
pub mod number;
#[cfg(feature = "gpui")]
pub use image::image_from_bgra;

use serde::Deserialize;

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
