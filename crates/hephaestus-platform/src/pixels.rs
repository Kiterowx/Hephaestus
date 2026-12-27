use std::{
    ffi::{CStr, CString},
    fs::File,
    io::{self, Read},
    os::fd::{AsRawFd, FromRawFd},
    ptr,
};

pub const MAX_FRAME: usize = 512 * 1024 * 1024;
const PREFIX: &str = "/hp-";

fn open(name: &CStr, flags: i32) -> io::Result<File> {
    let fd = unsafe { libc::shm_open(name.as_ptr(), flags, 0o600 as libc::c_uint) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

struct View {
    ptr: *mut libc::c_void,
    len: usize,
}
impl View {
    fn map(fd: &File, len: usize, protection: i32) -> io::Result<Self> {
        if len == 0 || len > MAX_FRAME {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                protection,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { ptr, len })
    }
}
impl Drop for View {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr, self.len);
        }
    }
}

pub struct FrameLease(CString);

impl FrameLease {
    pub fn new(bytes: &[u8]) -> io::Result<Self> {
        if bytes.is_empty() || bytes.len() > MAX_FRAME {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut token = [0u8; 13];
        File::open("/dev/urandom")?.read_exact(&mut token)?;
        let name = CString::new(format!(
            "{PREFIX}{}",
            token.iter().map(|b| format!("{b:02x}")).collect::<String>()
        ))?;
        let file = open(&name, libc::O_CREAT | libc::O_EXCL | libc::O_RDWR)?;
        let lease = Self(name);
        file.set_len(bytes.len() as u64)?;
        #[cfg(target_os = "linux")]
        {
            let err =
                unsafe { libc::posix_fallocate(file.as_raw_fd(), 0, bytes.len() as libc::off_t) };
            if err != 0 {
                return Err(io::Error::from_raw_os_error(err));
            }
        }
        let view = View::map(&file, bytes.len(), libc::PROT_WRITE | libc::PROT_READ)?;
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), view.ptr.cast(), bytes.len());
        }
        Ok(lease)
    }
    pub fn name(&self) -> &CStr {
        &self.0
    }
}
impl Drop for FrameLease {
    fn drop(&mut self) {
        unsafe {
            libc::shm_unlink(self.0.as_ptr());
        }
    }
}

pub fn read_frame<T>(name: &str, len: usize, read: impl FnOnce(&[u8]) -> T) -> io::Result<T> {
    use std::os::unix::fs::MetadataExt;
    if !name
        .strip_prefix(PREFIX)
        .is_some_and(|s| s.len() == 26 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let file = open(&CString::new(name)?, libc::O_RDONLY)?;
    let meta = file.metadata()?;
    if meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o077 != 0
        || meta.len() < len as u64
        || meta.len() > MAX_FRAME as u64
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let view = View::map(&file, len, libc::PROT_READ)?;
    Ok(read(unsafe {
        std::slice::from_raw_parts(view.ptr.cast(), len)
    }))
}
