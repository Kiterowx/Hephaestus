#![cfg_attr(windows, windows_subsystem = "windows")]

use std::{env, io, process::Command};

fn launch() -> hephaestus_package::Result<()> {
    let exe = env::current_exe()?;
    let levels = if cfg!(target_os = "macos") { 4 } else { 1 };
    let home = exe
        .ancestors()
        .nth(levels)
        .ok_or("Missing Hephaestus folder.")?;
    let program = hephaestus_package::installed_program(home)?;
    let mut cmd = Command::new(program);
    cmd.args(env::args_os().skip(1));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(cmd.exec().into())
    }
    #[cfg(windows)]
    {
        use hephaestus_platform::CommandWindow;
        let status = cmd.hidden().status()?;
        std::process::exit(status.code().unwrap_or(1));
    }
}

fn main() -> io::Result<()> {
    launch().map_err(|error| {
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
            let msg: Vec<u16> = error.to_string().encode_utf16().chain([0]).collect();
            unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    msg.as_ptr(),
                    windows_sys::w!("Hephaestus"),
                    MB_ICONERROR,
                );
            }
        }
        io::Error::other(error)
    })
}
