use std::path::{Path, PathBuf};

pub fn resource(path: &str) -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.parent()?.join(path))
}

pub struct Runtime {
    pub has_cuda_provider: bool,
    #[cfg(windows)]
    directory: usize,
}

impl Runtime {
    pub fn load(home: &Path, gpu: bool) -> Result<Self, String> {
        let cuda = [
            resource("providers/cuda/onnxruntime.dll"),
            Some(home.join("providers/cuda/onnxruntime.dll")),
        ]
        .into_iter()
        .flatten()
        .find(|p| p.is_file() && p.with_file_name("onnxruntime_providers_cuda.dll").is_file());
        let base = [
            resource("libs/onnxruntime.dll"),
            Some(home.join("libs/onnxruntime.dll")),
        ]
        .into_iter()
        .flatten()
        .find(|p| p.is_file());
        let dll = (if gpu { cuda.or(base) } else { base.or(cuda) })
            .ok_or("ONNX Runtime is missing from the configured installation.")?;
        #[cfg(windows)]
        let directory = {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::System::LibraryLoader::AddDllDirectory;
            let path: Vec<u16> = dll
                .parent()
                .unwrap()
                .canonicalize()
                .map_err(|e| e.to_string())?
                .as_os_str()
                .encode_wide()
                .chain([0])
                .collect();
            let cookie = unsafe { AddDllDirectory(path.as_ptr()) };
            if cookie.is_null() {
                return Err(std::io::Error::last_os_error().to_string());
            }
            cookie as usize
        };
        let runtime = Self {
            has_cuda_provider: dll
                .with_file_name("onnxruntime_providers_cuda.dll")
                .is_file(),
            #[cfg(windows)]
            directory,
        };
        ort::init_from(dll.canonicalize().map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?
            .commit();
        Ok(runtime)
    }
}

#[cfg(windows)]
impl Drop for Runtime {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::System::LibraryLoader::RemoveDllDirectory(self.directory as _);
        }
    }
}
