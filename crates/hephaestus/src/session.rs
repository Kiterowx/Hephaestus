use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::{ffi::OsString, fs::OpenOptions, io::Write};

pub fn authenticate(args: &[OsString]) -> Result<&[OsString], String> {
    if args.first().is_none_or(|a| a != "--authenticate") {
        return Ok(args);
    }
    let [_, handle, rest @ ..] = args else {
        return Err("Incomplete authentication request.".into());
    };
    let pipe = rest
        .windows(2)
        .find(|pair| pair[0] == "--session" || pair[0] == "--output")
        .and_then(|pair| pair[1].to_str())
        .ok_or("Missing session pipe.")?;
    let token = pipe
        .strip_prefix(r"\\.\pipe\hephaestus-")
        .ok_or("Invalid session pipe.")?;
    if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid session identifier.".into());
    }
    let mut secret = read_secret(handle)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(&secret).map_err(|e| e.to_string())?;
    secret.fill(0);
    mac.update(b"Hephaestus IPC v1 ");
    mac.update(token.as_bytes());
    let proof = mac.finalize().into_bytes();
    let mut reply = OpenOptions::new()
        .write(true)
        .open(format!("{pipe}-auth"))
        .map_err(|e| e.to_string())?;
    reply.write_all(&proof).map_err(|e| e.to_string())?;
    Ok(rest)
}

#[cfg(windows)]
fn read_secret(handle: &OsString) -> Result<[u8; 32], String> {
    use std::{fs::File, io::Read, os::windows::io::FromRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType};
    let raw = handle
        .to_str()
        .and_then(|s| s.parse::<usize>().ok())
        .ok_or("Invalid session key handle.")? as *mut std::ffi::c_void;
    if raw.is_null() || unsafe { GetFileType(raw) } != FILE_TYPE_PIPE {
        return Err("The session key requires an inherited pipe.".into());
    }
    let mut key = [0; 32];
    let mut source = unsafe { File::from_raw_handle(raw) };
    source.read_exact(&mut key).map_err(|e| e.to_string())?;
    Ok(key)
}
#[cfg(not(windows))]
fn read_secret(_: &OsString) -> Result<[u8; 32], String> {
    Err("Authenticated sessions require Windows.".into())
}
