#![cfg(unix)]
use hephaestus_platform::pixels::{FrameLease, MAX_FRAME};
use std::{
    ffi::{CStr, c_char, c_int},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    path::Path,
    process::{Child, Command, Stdio},
    ptr, slice,
};

const PENDING: i32 = 0;
const COMPLETE: i32 = 1;
const FRAME: i32 = 2;
const FAILED: i32 = -1;

struct Session {
    child: Option<Child>,
    socket: UnixStream,
    outgoing: Vec<u8>,
    written: usize,
    data: Vec<u8>,
    max_reply: usize,
    background: bool,
    closed: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            if matches!(child.try_wait(), Ok(None)) {
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

fn start(exe: &str, args: &[String], request: &[u8], background: bool) -> Result<Session, String> {
    if !Path::new(exe).is_absolute() || args.is_empty() || !request.ends_with(b"\n") {
        return Err("Invalid Automation invocation.".into());
    }
    let (parent, child_end) = UnixStream::pair().map_err(|e| e.to_string())?;
    parent.set_nonblocking(true).map_err(|e| e.to_string())?;
    let background = background && args[0] == "timing";
    let mut command = Command::new(exe);
    #[cfg(target_os = "linux")]
    if !background {
        let editor = std::process::id() as libc::pid_t;
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() != editor {
                    return Err(io::Error::from_raw_os_error(libc::EPIPE));
                }
                Ok(())
            });
        }
    }
    let child = command
        .args(args)
        .args(["--session", "inherited"])
        .process_group(0)
        .stdin(Stdio::from(OwnedFd::from(child_end)))
        .stdout(Stdio::null())
        .spawn()
        .map_err(|e| format!("Cannot start {exe}: {e}"))?;
    let limit = if matches!(args[0].as_str(), "warp" | "drawing") {
        128
    } else {
        8
    };
    Ok(Session {
        child: Some(child),
        socket: parent,
        outgoing: request.to_vec(),
        written: 0,
        data: Vec::new(),
        max_reply: limit * 1024 * 1024,
        background,
        closed: false,
    })
}

fn detach(mut child: Child) -> Result<(), String> {
    let pin = unsafe {
        let mut info = std::mem::zeroed::<libc::Dl_info>();
        if libc::dladdr(detach as *const () as *const _, &mut info) == 0 {
            ptr::null_mut()
        } else {
            libc::dlopen(info.dli_fname, libc::RTLD_LAZY | libc::RTLD_NODELETE)
        }
    };
    if pin.is_null() {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Could not keep the background window open.".into());
    }
    unsafe {
        libc::dlclose(pin);
    }
    std::thread::Builder::new()
        .name("hephaestus-wait".into())
        .spawn(move || {
            let _ = child.wait();
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

impl Session {
    fn poll(&mut self, reply: &[u8]) -> Result<i32, String> {
        if !reply.is_empty() {
            if !reply.ends_with(b"\n")
                || self.written != self.outgoing.len()
                || !self.data.starts_with(b"@frame ")
            {
                return Err("Unexpected frame response.".into());
            }
            self.outgoing.clear();
            self.outgoing.extend_from_slice(reply);
            self.written = 0;
            self.data.clear();
        }
        let mut state = libc::pollfd {
            fd: if self.closed {
                -1
            } else {
                self.socket.as_raw_fd()
            },
            events: libc::POLLIN
                | if self.written < self.outgoing.len() {
                    libc::POLLOUT
                } else {
                    0
                },
            revents: 0,
        };
        if unsafe { libc::poll(&mut state, 1, 10) } < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                return Ok(PENDING);
            }
            return Err(e.to_string());
        }
        if state.revents & libc::POLLOUT != 0 && self.written < self.outgoing.len() {
            match self.socket.write(&self.outgoing[self.written..]) {
                Ok(n) => self.written += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        if state.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
            let mut buf = [0; 65536];
            for _ in 0..16 {
                match self.socket.read(&mut buf) {
                    Ok(0) => {
                        self.closed = true;
                        break;
                    }
                    Ok(n) => {
                        if self.data.len() + n > self.max_reply {
                            return Err("Automation response too large.".into());
                        }
                        self.data.extend_from_slice(&buf[..n]);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e.to_string()),
                }
            }
        }
        if self.data.starts_with(b"@") {
            if self.data.len() >= 80 {
                return Err("Invalid frame request.".into());
            }
            if self.data.ends_with(b"\n") {
                return Ok(FRAME);
            }
        }
        if self.background && self.data == b"ack\n" {
            self.socket.write_all(b"ok\n").map_err(|e| e.to_string())?;
            detach(self.child.take().ok_or("Session ended.")?)?;
            self.data = br#"{"background":true}"#.to_vec();
            return Ok(COMPLETE);
        }
        if !self.closed {
            return Ok(PENDING);
        }
        let child = self.child.as_mut().ok_or("Session ended.")?;
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            self.child.take();
            if !status.success() {
                if self.data.is_empty() {
                    return Err(format!("Hephaestus exited with {status}."));
                }
                return Ok(FAILED);
            }
            if self.written != self.outgoing.len() || self.data.is_empty() {
                return Err("Hephaestus closed without completing the session.".into());
            }
            return Ok(COMPLETE);
        }
        Ok(PENDING)
    }
}

unsafe fn input<'a>(p: *const c_char) -> Result<&'a str, String> {
    if p.is_null() {
        return Err("Missing input.".into());
    }
    unsafe { CStr::from_ptr(p) }
        .to_str()
        .map_err(|e| e.to_string())
}
unsafe fn write_string(error: *mut c_char, message: &str) {
    if !error.is_null() {
        let n = message.len().min(1023);
        unsafe {
            ptr::copy_nonoverlapping(message.as_ptr(), error.cast(), n);
            *error.add(n) = 0;
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn hp_start(
    exe: *const c_char,
    args: *const c_char,
    request: *const c_char,
    background: c_int,
    error: *mut c_char,
) -> *mut Session {
    let result = (|| unsafe {
        let args: Vec<String> = serde_json::from_str(input(args)?).map_err(|e| e.to_string())?;
        start(
            input(exe)?,
            &args,
            input(request)?.as_bytes(),
            background != 0,
        )
    })();
    match result {
        Ok(session) => Box::into_raw(Box::new(session)),
        Err(e) => {
            unsafe { write_string(error, &e) };
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn hp_step(
    job: *mut Session,
    reply: *const c_char,
    output: *mut *const u8,
    len: *mut usize,
) -> c_int {
    if job.is_null() || output.is_null() || len.is_null() {
        return FAILED;
    }
    let job = unsafe { &mut *job };
    let answer = if reply.is_null() {
        &[][..]
    } else {
        unsafe { CStr::from_ptr(reply) }.to_bytes()
    };
    let result = job.poll(answer).unwrap_or_else(|e| {
        job.data = e.into_bytes();
        FAILED
    });
    unsafe {
        *output = job.data.as_ptr();
        *len = job.data.len();
    }
    result
}

#[unsafe(no_mangle)]
unsafe extern "C" fn hp_close(job: *mut Session) {
    if !job.is_null() {
        unsafe { drop(Box::from_raw(job)) }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn hp_manage(
    exe: *const c_char,
    args: *const c_char,
    error: *mut c_char,
) -> c_int {
    let result = (|| unsafe {
        let args: Vec<String> = serde_json::from_str(input(args)?).map_err(|e| e.to_string())?;
        let exe = input(exe)?;
        if !Path::new(exe).is_absolute() || args.first().is_none_or(|s| s != "manage") {
            return Err("Invalid launcher.".into());
        }
        let mut manager = Command::new(exe);
        if std::env::var_os("HEPHAESTUS_AEGISUB").is_none()
            && let Ok(editor) = std::env::current_exe()
            && editor.is_absolute()
            && editor.file_name().is_some_and(|name| {
                name.to_string_lossy()
                    .to_ascii_lowercase()
                    .starts_with("aegisub")
            })
        {
            manager.env("HEPHAESTUS_AEGISUB", editor);
        }
        let child = manager
            .args(args)
            .stdin(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        detach(child)
    })();
    match result {
        Ok(()) => 1,
        Err(e) => {
            unsafe { write_string(error, &e) };
            0
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn hp_frame(
    bytes: *const u8,
    size: usize,
    name: *mut *const c_char,
    error: *mut c_char,
) -> *mut FrameLease {
    if bytes.is_null() || name.is_null() || size == 0 || size > MAX_FRAME {
        unsafe { write_string(error, "Invalid frame buffer.") };
        return ptr::null_mut();
    }
    match FrameLease::new(unsafe { slice::from_raw_parts(bytes, size) }) {
        Ok(frame) => {
            unsafe { *name = frame.name().as_ptr() };
            Box::into_raw(Box::new(frame))
        }
        Err(e) => {
            unsafe { write_string(error, &e.to_string()) };
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn hp_release(frame: *mut FrameLease) {
    if !frame.is_null() {
        unsafe { drop(Box::from_raw(frame)) }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn hp_stamp(path: *const c_char, out: *mut c_char) -> c_int {
    use std::os::unix::fs::MetadataExt;
    let Ok(path) = (unsafe { input(path) }) else {
        return 0;
    };
    let Ok(m) = std::fs::metadata(path) else {
        return 0;
    };
    if !m.is_file() || out.is_null() {
        return 0;
    }
    let stamp = format!(
        "{}:{}:{}:{}:{}:{}:{}",
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec()
    );
    unsafe { write_string(out, &stamp) }
    1
}

struct WorkFolder {
    path: std::path::PathBuf,
    name: std::ffi::CString,
    identity: (u64, u64),
}

impl WorkFolder {
    fn new(parent: &str) -> io::Result<Self> {
        use std::os::unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, MetadataExt},
        };
        if !Path::new(parent).is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut entropy = [0; 16];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut entropy)?;
        let suffix = entropy
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let path = Path::new(parent).join(format!("hp-timing-{suffix}"));
        let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        let meta = path.symlink_metadata()?;
        Ok(Self {
            path,
            name,
            identity: (meta.dev(), meta.ino()),
        })
    }
}

impl Drop for WorkFolder {
    fn drop(&mut self) {
        use std::os::unix::fs::MetadataExt;
        let Ok(meta) = self.path.symlink_metadata() else {
            return;
        };
        if !meta.is_dir() || (meta.dev(), meta.ino()) != self.identity {
            return;
        }
        let Ok(files) = self.path.read_dir() else {
            return;
        };
        for entry in files.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_file()) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        let _ = std::fs::remove_dir(&self.path);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn hp_work(
    root: *const c_char,
    name: *mut *const c_char,
    error: *mut c_char,
) -> *mut WorkFolder {
    if name.is_null() {
        return ptr::null_mut();
    }
    let folder =
        unsafe { input(root) }.and_then(|root| WorkFolder::new(root).map_err(|e| e.to_string()));
    match folder {
        Ok(folder) => {
            unsafe { *name = folder.name.as_ptr() };
            Box::into_raw(Box::new(folder))
        }
        Err(e) => {
            unsafe { write_string(error, &e) };
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn hp_work_close(folder: *mut WorkFolder) {
    if !folder.is_null() {
        unsafe { drop(Box::from_raw(folder)) }
    }
}
