use super::Installer;
use gpui::{AppContext, Context, Timer};
use std::{
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use x11rb::{connection::Connection, xcb_ffi::XCBConnection};

async fn disconnected() -> Option<()> {
    let (connection, _) = XCBConnection::connect(None).ok()?;
    let socket = async_io::Async::new(connection).ok()?;
    loop {
        socket.readable().await.ok()?;
        while let Ok(Some(_)) = socket.get_ref().poll_for_raw_event() {}
        if socket.get_ref().has_error().is_some() {
            return Some(());
        }
    }
}

pub(super) fn watch_display(cx: &mut Context<Installer>) {
    let display = cx.background_spawn(disconnected());
    cx.spawn(async move |view, cx| {
        if display.await.is_none() {
            return;
        }
        while let Ok(true) = view.update(cx, |view, cx| {
            if view.busy {
                view.progress.cancel();
                return true;
            }
            cx.quit();
            false
        }) {
            Timer::after(Duration::from_millis(100)).await;
        }
    })
    .detach();
}

pub(super) async fn show_progress(cx: &mut gpui::AsyncApp) {
    let (ready, frame) = futures::channel::oneshot::channel();
    let _ = cx.update(move |cx| {
        if let Some(handle) = cx.windows().first().copied() {
            let _ = handle.update(cx, |_, window, _| {
                window.on_next_frame(move |_, _| {
                    let _ = ready.send(());
                });
            });
        }
    });
    let _ = futures::future::select(frame, Timer::after(Duration::from_millis(250))).await;
}

pub(super) fn import(
    home: &Path,
    profile: &Path,
    source: &Path,
    model: bool,
) -> Result<String, String> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let operation = if model { "import-model" } else { "import-cuda" };
    let output = Command::new(executable)
        .arg(operation)
        .arg(source)
        .arg("--home")
        .arg(home)
        .arg("--aegisub")
        .arg(profile)
        .stdout(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        return Err(if message.trim().is_empty() {
            format!("Import failed ({})", output.status)
        } else {
            message.trim().to_owned()
        });
    }
    Ok(if model {
        "Vocal model imported. Run Check to verify the session.".into()
    } else {
        super::import::CUDA_INSTALLED.into()
    })
}
