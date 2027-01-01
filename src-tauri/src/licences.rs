//! The licence file that is installed with the app (#8918): our own licence, and the notices of the
//! parts made by others, which their licences ask us to hand out with every copy.

use tauri::{AppHandle, Manager};

/// The repo's `LICENSE` (`bundle.resources` in `tauri.conf.json`). The `.txt` is for Windows, which
/// wouldn't know what to open it with otherwise.
const RESOURCE_PATH: &str = "LICENSE.txt";

#[tauri::command]
pub async fn open_licences(app: AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let path = app
        .path()
        .resolve(RESOURCE_PATH, tauri::path::BaseDirectory::Resource)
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
