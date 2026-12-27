use serde_json::Value;
use std::{
    fs::File,
    io::{Read, Write},
    process::Child,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) enum Event {
    Progress(u8, String),
    Done(Result<Value, String>),
}

static CANCELLED: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
use std::os::windows::io::{AsHandle, AsRawHandle, OwnedHandle};
#[cfg(unix)]
type OwnedHandle = u32;

static CHILDREN: Mutex<Vec<OwnedHandle>> = Mutex::new(Vec::new());

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn TerminateProcess(process: *mut std::ffi::c_void, code: u32) -> i32;
}

#[cfg(unix)]
fn stop(process: &OwnedHandle) {
    let pid = *process as libc::pid_t;
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        if libc::waitid(
            libc::P_PID,
            *process,
            &mut info,
            libc::WNOHANG | libc::WEXITED | libc::WNOWAIT,
        ) == 0
            && info.si_pid() == 0
        {
            libc::kill(pid, libc::SIGKILL);
        }
    }
}

#[cfg(windows)]
fn stop(process: &OwnedHandle) {
    unsafe { TerminateProcess(process.as_raw_handle(), 130) };
}

fn identifier(handle: &OwnedHandle) -> usize {
    #[cfg(windows)]
    return handle.as_raw_handle() as usize;
    #[cfg(unix)]
    return *handle as usize;
}

pub(super) struct Tracking(usize);

impl Drop for Tracking {
    fn drop(&mut self) {
        let mut children = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        children.retain(|handle| identifier(handle) != self.0);
    }
}

pub(super) fn track(child: &Child) -> Option<Tracking> {
    #[cfg(unix)]
    let process = child.id();
    #[cfg(windows)]
    let process = child.as_handle().try_clone_to_owned().ok()?;
    let mut children = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
    if CANCELLED.load(Ordering::SeqCst) {
        stop(&process);
    }
    let tracking = Tracking(identifier(&process));
    children.push(process);
    Some(tracking)
}

pub(super) fn cancel() {
    let children = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
    CANCELLED.store(true, Ordering::SeqCst);
    children.iter().for_each(stop);
}

pub(super) fn cancelled() -> bool {
    CANCELLED.load(Ordering::SeqCst)
}

pub(super) fn acknowledge(mut pipe: File) -> Result<(), String> {
    let mut reply = [0; 3];
    pipe.write_all(b"ack\n")
        .and_then(|()| pipe.read_exact(&mut reply))
        .ok()
        .filter(|_| &reply == b"ok\n")
        .ok_or_else(|| "Aegisub did not confirm the background task.".to_owned())
}
