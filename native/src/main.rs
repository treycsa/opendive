//! Opens opendive: the panel, the overlay and the tray icon.

// A release build on Windows has no console window behind it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
fn claim_desktop() -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;

    let local = opendive_native::system::Folders::of_this_person().local;
    std::fs::create_dir_all(&local)?;
    // Windows releases exclusive access even on a crash. The file itself may stay on disk.
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .share_mode(0)
        .open(local.join("desktop.lock"))
}

fn main() -> std::io::Result<()> {
    #[cfg(windows)]
    let _desktop = match claim_desktop() {
        Ok(file) => file,
        Err(error) if error.raw_os_error() == Some(32) => return Ok(()), // ERROR_SHARING_VIOLATION
        Err(error) => return Err(error),
    };
    opendive_native::shell::run();
    Ok(())
}
