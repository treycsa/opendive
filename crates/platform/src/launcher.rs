//! Starts apps and opens folders and addresses, the way the computer's own menus do.
//!
//! Everything goes through the shell of the system, which is given one whole thing to open: an app
//! from the list made here, a folder, or an address `opendive-core` let through. No command line is
//! put together.

use opendive_core::{App, Folder, Launcher, Thing, Window as OpenWindow};

#[cfg(windows)]
use windows_apps as system;

#[cfg(target_os = "macos")]
use mac_apps as system;

/// Opens things on this computer.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemLauncher;

impl Launcher for SystemLauncher {
    fn apps(&mut self) -> Vec<App> {
        system::apps()
    }

    fn open(&mut self, thing: &Thing) -> Result<(), String> {
        match thing {
            Thing::App(app) => open::that_detached(&app.id),
            Thing::Address(address) => open::that_detached(address),
            Thing::Folder(folder) => open::that_detached(path(*folder).ok_or("there is no such folder on this computer")?),
            Thing::Window(window) => return self.focus(window),
        }
        .map_err(|error| error.to_string())
    }

    fn front(&mut self) -> Option<OpenWindow> {
        let front = xcap::Window::all()
            .ok()?
            .into_iter()
            .find(|window| window.is_focused().unwrap_or(false))?;
        Some(OpenWindow {
            id: front.id().ok()?,
            title: front.title().unwrap_or_default(),
        })
    }

    fn windows(&mut self) -> Vec<OpenWindow> {
        let Ok(windows) = xcap::Window::all() else { return Vec::new() };
        windows
            .into_iter()
            .filter(|window| window.pid().is_ok_and(|pid| pid != std::process::id()))
            .filter(|window| !window.is_minimized().unwrap_or(true))
            .filter_map(|window| {
                let title = window.title().ok()?;
                let id = window.id().ok()?;
                (!title.trim().is_empty()).then_some(OpenWindow { id, title })
            })
            .collect()
    }

    fn focus(&mut self, window: &OpenWindow) -> Result<(), String> {
        #[cfg(windows)]
        {
            use uiautomation::core::UIAutomation;
            use uiautomation::types::Handle;

            let live = xcap::Window::all()
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|candidate| candidate.id().ok() == Some(window.id))
                .ok_or_else(|| "That window is no longer open.".to_owned())?;
            if live.pid().ok() == Some(std::process::id())
                || live.is_minimized().unwrap_or(true)
                || live.title().ok().as_deref() != Some(window.title.as_str())
            {
                return Err("That window changed or is unavailable. Ask me to look again.".into());
            }
            let automation = UIAutomation::new().map_err(|error| error.to_string())?;
            let handle = Handle::from(window.id.cast_signed() as isize);
            automation
                .element_from_handle(handle)
                .and_then(|element| element.set_focus())
                .map_err(|error| format!("The window could not be focused: {error}"))
        }
        #[cfg(not(windows))]
        {
            let _ = window;
            Err("Focusing a named existing window is not supported on this computer yet.".into())
        }
    }
}

fn path(folder: Folder) -> Option<std::path::PathBuf> {
    match folder {
        Folder::Desktop => dirs::desktop_dir(),
        Folder::Documents => dirs::document_dir(),
        Folder::Downloads => dirs::download_dir(),
        Folder::Home => dirs::home_dir(),
        Folder::Music => dirs::audio_dir(),
        Folder::Pictures => dirs::picture_dir(),
        Folder::Videos => dirs::video_dir(),
    }
}

/// What the Start menu lists: the apps that came as a package, as all from the Store do, and the
/// shortcuts other installers put there. Then the program files that were registered by name.
#[cfg(windows)]
mod windows_apps {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::thread;

    use opendive_core::App;
    use windows::ApplicationModel::Package;
    use windows::Management::Deployment::PackageManager;
    use windows::core::{HSTRING, Result};
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    const APP_PATHS: &str = r"Software\Microsoft\Windows\CurrentVersion\App Paths";

    /// How many folders inside each other are looked through for shortcuts.
    const DEEPEST: usize = 4;

    /// How many packages are read at once.
    const READERS: usize = 8;

    pub fn apps() -> Vec<App> {
        // A list that cannot be read is left out: the others may have the app.
        let mut apps = packaged().unwrap_or_default();
        for base in [dirs::config_dir(), std::env::var_os("ProgramData").map(PathBuf::from)]
            .into_iter()
            .flatten()
        {
            shortcuts(&base.join(r"Microsoft\Windows\Start Menu\Programs"), DEEPEST, &mut apps);
        }
        for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            registered(&RegKey::predef(root), &mut apps);
        }
        apps
    }

    fn packaged() -> Result<Vec<App>> {
        // No user named is the one who is signed in.
        let packages: Vec<Package> = PackageManager::new()?
            .FindPackagesByUserSecurityId(&HSTRING::new())?
            .into_iter()
            .filter(|package| !package.IsFramework().unwrap_or(false))
            .collect();
        // Windows takes some milliseconds for each, which adds up to more than a second.
        Ok(thread::scope(|scope| {
            let readers: Vec<_> = packages
                .chunks(packages.len().div_ceil(READERS).max(1))
                .map(|packages| {
                    scope.spawn(move || {
                        packages
                            .iter()
                            .filter_map(|package| of_package(package).ok())
                            .flatten()
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            readers.into_iter().filter_map(|reader| reader.join().ok()).flatten().collect()
        }))
    }

    /// The apps in a package. Most have one, and some, such as a driver's, none.
    fn of_package(package: &Package) -> Result<Vec<App>> {
        package
            .GetAppListEntries()?
            .into_iter()
            .map(|entry| {
                Ok(App {
                    name: entry.DisplayInfo()?.DisplayName()?.to_string(),
                    id: format!(r"shell:AppsFolder\{}", entry.AppUserModelId()?),
                    file: false,
                })
            })
            .collect()
    }

    fn shortcuts(folder: &Path, deepest: usize, apps: &mut Vec<App>) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                if deepest > 0 {
                    shortcuts(&path, deepest - 1, apps);
                }
            } else if path.extension().is_some_and(|ending| ending.eq_ignore_ascii_case("lnk")) {
                apps.extend(named(&path, &path, false));
            }
        }
    }

    fn registered(root: &RegKey, apps: &mut Vec<App>) {
        let Ok(list) = root.open_subkey(APP_PATHS) else {
            return;
        };
        for name in list.enum_keys().flatten() {
            let program: Option<String> = list.open_subkey(&name).and_then(|key| key.get_value("")).ok();
            // Some are registered without saying where they are.
            let program = program.map(|program| PathBuf::from(program.trim_matches('"')));
            if let Some(program) = program.filter(|program| program.is_absolute() && program.is_file()) {
                apps.extend(named(Path::new(&name), &program, true));
            }
        }
    }

    /// The app at `target`, called what the file `name` is called without its ending.
    fn named(name: &Path, target: &Path, file: bool) -> Option<App> {
        Some(App {
            name: name.file_stem()?.to_str()?.to_owned(),
            id: target.to_str()?.to_owned(),
            file,
        })
    }
}

/// The apps in the folders Launchpad shows. `open` hands one to Launch Services.
#[cfg(target_os = "macos")]
mod mac_apps {
    use std::fs;
    use std::path::{Path, PathBuf};

    use opendive_core::App;

    pub fn apps() -> Vec<App> {
        let mut apps = Vec::new();
        for folder in ["/Applications", "/System/Applications", "/System/Cryptexes/App/System/Applications"] {
            bundles(Path::new(folder), 1, &mut apps);
        }
        if let Some(home) = dirs::home_dir() {
            bundles(&home.join("Applications"), 1, &mut apps);
        }
        apps.extend(app(&PathBuf::from("/System/Library/CoreServices/Finder.app")));
        apps
    }

    /// Adds the apps in a folder, and in the folders in it: Utilities, or one a maker has.
    fn bundles(folder: &Path, deepest: usize, apps: &mut Vec<App>) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ending| ending == "app") {
                apps.extend(app(&path));
            } else if deepest > 0 && path.is_dir() {
                bundles(&path, deepest - 1, apps);
            }
        }
    }

    fn app(path: &Path) -> Option<App> {
        Some(App {
            name: path.file_stem()?.to_str()?.to_owned(),
            id: path.to_str()?.to_owned(),
            file: false,
        })
    }
}
