use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{File, Metadata},
    io::{self, BufReader},
    path::Path,
};

pub fn files() -> Result<BTreeMap<String, String>, String> {
    let manifest = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => include_str!("../../../assets/offline/cuda-windows-x64.json"),
        ("linux", "x86_64") => include_str!("../../../assets/offline/cuda-linux-x64.json"),
        _ => return Err("CUDA 12 is supported on Windows x64 and Linux x64 only.".into()),
    };
    serde_json::from_str(manifest).map_err(|e| e.to_string())
}

fn redirected(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(unix)]
    meta.is_symlink()
}

pub fn digest(path: &Path) -> io::Result<String> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || redirected(&meta) || meta.len() > 512 << 20 {
        return Err(io::Error::other(format!(
            "Invalid provider file: {}",
            path.display()
        )));
    }
    let mut input = BufReader::with_capacity(256 * 1024, File::open(path)?);
    let mut hash = Sha256::new();
    io::copy(&mut input, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

pub fn verify(folder: &Path) -> Result<(), String> {
    for dir in [folder, folder.parent().ok_or("Invalid CUDA directory.")?] {
        let meta = dir
            .symlink_metadata()
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        if !meta.is_dir() || redirected(&meta) {
            return Err(format!("Invalid CUDA directory: {}", dir.display()));
        }
    }
    for (name, expected) in files()? {
        let file = folder.join(&name);
        if digest(&file).map_err(|e| format!("{}: {e}", file.display()))? != expected {
            return Err(format!("Invalid CUDA provider checksum for {name}."));
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[derive(Default)]
pub struct LocalRuntime {
    libraries: Vec<libloading::Library>,
}

#[cfg(target_os = "linux")]
impl LocalRuntime {
    pub fn load(home: &Path) -> Result<Self, String> {
        let mut directories = vec![home.join("providers/nvidia")];
        if let Some(list) = std::env::var_os("HEPHAESTUS_CUDA_BIN") {
            directories.extend(std::env::split_paths(&list));
        }
        directories.retain(|dir| dir.is_absolute() && dir.is_dir());
        let mut runtime = Self::default();
        for name in [
            "libcudart.so.12",
            "libcublasLt.so.12",
            "libcublas.so.12",
            "libnvrtc.so.12",
            "libcurand.so.10",
            "libcufft.so.11",
            "libcudnn.so.9",
        ] {
            if let Some(file) = directories
                .iter()
                .map(|dir| dir.join(name))
                .find(|p| p.is_file())
            {
                let library = unsafe { libloading::Library::new(&file) }
                    .map_err(|e| format!("{}: {e}", file.display()))?;
                runtime.libraries.push(library);
            }
        }
        Ok(runtime)
    }
}

pub fn available() -> bool {
    if cfg!(target_os = "macos") {
        return false;
    }
    unsafe {
        #[cfg(windows)]
        let driver = libloading::os::windows::Library::load_with_flags("nvcuda.dll", 0x800);
        #[cfg(unix)]
        let driver = libloading::Library::new("libcuda.so.1");
        let Ok(lib) = driver else {
            return false;
        };
        let Ok(init) = lib.get::<unsafe extern "system" fn(u32) -> i32>(b"cuInit\0") else {
            return false;
        };
        let Ok(count) =
            lib.get::<unsafe extern "system" fn(*mut i32) -> i32>(b"cuDeviceGetCount\0")
        else {
            return false;
        };
        let Ok(version) =
            lib.get::<unsafe extern "system" fn(*mut i32) -> i32>(b"cuDriverGetVersion\0")
        else {
            return false;
        };
        let (mut devices, mut driver) = (0, 0);
        init(0) == 0
            && count(&mut devices) == 0
            && devices > 0
            && version(&mut driver) == 0
            && driver >= 12000
    }
}
