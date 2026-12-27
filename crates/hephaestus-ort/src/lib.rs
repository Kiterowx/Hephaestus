use std::path::{Path, PathBuf};

pub fn resource(path: &str) -> Option<PathBuf> {
    Some(hephaestus_platform::root()?.join(path))
}

pub struct Runtime {
    pub has_cuda_provider: bool,
    #[cfg(target_os = "linux")]
    _nvidia: hephaestus_platform::cuda::LocalRuntime,
    #[cfg(windows)]
    directories: Vec<usize>,
}

impl Runtime {
    pub fn load(home: &Path, device: &str) -> Result<Self, String> {
        let library = format!(
            "{}onnxruntime{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        );
        let roots = [hephaestus_platform::root(), Some(home.to_owned())];
        let candidates = |subdir: &str| -> Vec<PathBuf> {
            roots
                .iter()
                .flatten()
                .filter(|p| p.is_absolute())
                .map(|p| p.join(subdir).join(&library))
                .collect()
        };
        let cuda = match device {
            "cpu" => None,
            "auto" | "cuda" => candidates("providers/cuda")
                .into_iter()
                .find(|p| p.parent().is_some_and(|dir| dir.is_dir()))
                .filter(|_| device == "cuda" || hephaestus_platform::cuda::available()),
            _ => return Err(format!("Unknown compute device: {device}")),
        };
        if let Some(path) = &cuda {
            let folder = path.parent().ok_or("Missing CUDA folder.")?;
            hephaestus_platform::cuda::verify(folder)?;
        }
        #[cfg(target_os = "linux")]
        let (cuda, nvidia) = if cuda.is_some() {
            match hephaestus_platform::cuda::LocalRuntime::load(home) {
                Ok(libraries) => (cuda, libraries),
                Err(_) if device == "auto" => (None, Default::default()),
                Err(error) => return Err(error),
            }
        } else {
            (None, Default::default())
        };
        let has_cuda_provider = cuda.is_some();
        let dll = if let Some(path) = cuda {
            path
        } else {
            candidates("libs")
                .into_iter()
                .find(|p| p.is_file())
                .ok_or("ONNX Runtime is missing from the configured installation.")?
        };
        #[allow(unused_mut)]
        let mut runtime = Self {
            has_cuda_provider,
            #[cfg(target_os = "linux")]
            _nvidia: nvidia,
            #[cfg(windows)]
            directories: Vec::new(),
        };
        #[cfg(windows)]
        {
            runtime.add_directory(dll.parent().unwrap())?;
            if runtime.has_cuda_provider {
                let local = home.join("providers/nvidia");
                if local.is_dir() {
                    runtime.add_directory(&local)?;
                }
                for key in ["CUDA_PATH", "CUDNN_PATH"] {
                    if let Some(root) = std::env::var_os(key) {
                        let bin = PathBuf::from(root).join("bin");
                        if bin.is_absolute() && bin.is_dir() {
                            runtime.add_directory(&bin)?;
                        }
                    }
                }
                if let Some(list) = std::env::var_os("HEPHAESTUS_CUDA_BIN") {
                    for bin in
                        std::env::split_paths(&list).filter(|p| p.is_absolute() && p.is_dir())
                    {
                        runtime.add_directory(&bin)?;
                    }
                }
                if let Some(dir) = resource("libs").filter(|p| p.is_dir()) {
                    runtime.add_directory(&dir)?;
                }
            }
        }
        #[cfg(windows)]
        let dll = hephaestus_platform::dll_search_path(&dll)?;
        #[cfg(not(windows))]
        let dll = dll.canonicalize().map_err(|e| e.to_string())?;
        ort::init_from(dll).map_err(|e| e.to_string())?.commit();
        Ok(runtime)
    }

    #[cfg(windows)]
    fn add_directory(&mut self, path: &Path) -> Result<(), String> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::System::LibraryLoader::AddDllDirectory;
        let wide: Vec<u16> = hephaestus_platform::dll_search_path(path)?
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        let token = unsafe { AddDllDirectory(wide.as_ptr()) };
        if token.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        self.directories.push(token as usize);
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for Runtime {
    fn drop(&mut self) {
        for token in self.directories.drain(..).rev() {
            unsafe {
                windows_sys::Win32::System::LibraryLoader::RemoveDllDirectory(token as _);
            }
        }
    }
}

fn thread_count(configured: Option<&str>, available: usize) -> usize {
    configured
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|n| (1..=32).contains(n))
        .unwrap_or(4)
        .min(available.max(1))
}

pub fn inference_threads() -> usize {
    thread_count(
        std::env::var("HEPHAESTUS_INFERENCE_THREADS")
            .ok()
            .as_deref(),
        std::thread::available_parallelism().map_or(1, usize::from),
    )
}
