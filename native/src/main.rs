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
    install_tls_provider();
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

fn install_tls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

#[cfg(test)]
mod tests {
    #[test]
    fn startup_tls_provider_allows_ureq_to_start_a_local_https_request() {
        super::install_tls_provider();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let _ = listener.accept();
        });

        let result = ureq::get(&format!("https://{address}/")).call();
        assert!(result.is_err(), "the test listener does not speak TLS");
        server.join().unwrap();
    }
}
