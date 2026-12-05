use serde_json::Value;
use std::{
    fs::File,
    io::{Read, Write},
    os::windows::io::{AsHandle, AsRawHandle, OwnedHandle},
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
static CHILDREN: Mutex<Vec<OwnedHandle>> = Mutex::new(Vec::new());

#[link(name = "kernel32")]
unsafe extern "system" {
    fn TerminateProcess(process: *mut std::ffi::c_void, code: u32) -> i32;
}

fn stop(process: &OwnedHandle) {
    unsafe { TerminateProcess(process.as_raw_handle(), 130) };
}

pub(super) fn track(child: &Child) {
    let Ok(process) = child.as_handle().try_clone_to_owned() else { return };
    let mut children = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
    if CANCELLED.load(Ordering::SeqCst) {
        stop(&process);
    }
    children.push(process);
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
