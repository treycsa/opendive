//! Opens opendive: the panel, the overlay and the tray icon.

// A release build on Windows has no console window behind it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn claim_desktop() -> std::io::Result<std::fs::File> {
    let local = opendive_native::system::Folders::of_this_person().local;
    std::fs::create_dir_all(&local)?;
    let mut options = std::fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    let file = options.create(true).truncate(false).write(true).open(local.join("desktop.lock"))?;
    #[cfg(not(windows))]
    file.try_lock().map_err(std::io::Error::from)?;
    Ok(file)
}

fn main() -> std::io::Result<()> {
    let _desktop = match claim_desktop() {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock || (cfg!(windows) && error.raw_os_error() == Some(32)) => {
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    opendive_native::shell::run();
    Ok(())
}
