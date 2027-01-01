//! The licence files that are installed with the app: our own licence with the notices of the
//! telemetry plugins (#8918), and those of the packages the app is built with (#8936). Their licences
//! ask us to hand them out with every copy.

use tauri::{AppHandle, Manager};

/// The repo's `LICENSE` (`bundle.resources` in `tauri.conf.json`). The `.txt` is for Windows, which
/// wouldn't know what to open it with otherwise.
const OWN: &str = "LICENSE.txt";
/// Made by `scripts/package-licences.mjs` with every build.
const PACKAGES: &str = "PACKAGE-LICENCES.txt";

#[tauri::command]
pub async fn open_licences(app: AppHandle) -> Result<(), String> {
    open(&app, OWN)
}

#[tauri::command]
pub async fn open_package_licences(app: AppHandle) -> Result<(), String> {
    open(&app, PACKAGES)
}

fn open(app: &AppHandle, file: &str) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let path = app
        .path()
        .resolve(file, tauri::path::BaseDirectory::Resource)
        .map_err(|e| e.to_string())?;
    if !path.is_file() {
        return Err(format!("{} is missing.", path.display()));
    }
    // A Notepad window would take the focus from whoever is at the PC.
    if crate::db::test_profile_dir().is_some() {
        return Ok(());
    }
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(|e| e.to_string())
}
