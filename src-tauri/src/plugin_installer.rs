//! Installs the bundled ETS2 telemetry plugin DLL into the game folder.
//!
//! The DLL (RenCloud's scs-telemetry since #4619) is compiled into the app ([`PLUGIN`]); the copy
//! next to the exe (`bundle.resources` in `tauri.conf.json`) is only for people who copy it by
//! hand. Installing writes it to `<ets2>/bin/win_x64/plugins/scs-telemetry.dll`,
//! keeping a different `scs-telemetry.dll` that was there as `scs-telemetry.dll.bak` (the DLL has
//! no version resource, so an older and a newer build can't be told apart). It also removes the
//! plugin earlier versions installed (Funbit's `ets2-telemetry-server.dll`, only when it is the
//! exact file we shipped) and the `.bak` copy that installer made, so the game loads one
//! ProjectTrucks plugin. Another app's DLL is never touched. The status compares SHA-256 hashes,
//! so a plugin that came with an older app version (or the old plugin left behind) shows as
//! outdated.
//!
//! Every copy goes to a temporary file in the same folder first, is checked there and only then
//! renamed over the target (#7622), so a copy that stops half way never leaves a broken plugin. A
//! backup is only made of a file ProjectTrucks didn't write, and never replaces another backup.
//!
//! A plugin an earlier release shipped is replaced without a question ([`auto_update`], #9285);
//! for anything else the app asks first.
//!
//! When Windows refuses to write there, [`install_telemetry_plugin_with_permission`] does the same
//! through a short-lived helper with administrator rights ([`crate::elevation`], #7616). The app
//! itself never needs to run as administrator.

use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager, State};

use crate::db::AppState;
use crate::{elevation, settings};

/// The plugin this app ships.
pub(crate) const PLUGIN: &[u8] =
    include_bytes!("../../assets/telemetry-plugin/scs-telemetry/win_x64/scs-telemetry.dll");
const DLL_NAME: &str = "scs-telemetry.dll";
const RESOURCE_PATH: &str = "telemetry-plugin/scs-telemetry.dll";
/// The plugin ProjectTrucks installed before #4619.
const OLD_DLL_NAME: &str = "ets2-telemetry-server.dll";
/// SHA-256 of that DLL as we shipped it (Funbit/ets2-telemetry-server 3.2.5, win_x64), so only our
/// own copy is ever removed.
const OLD_DLL_SHA: [u8; 32] =
    hex32("9923e368d5e1abb19f67fbc560f6213433ebc51d664b6227785486f6bc36c160");
/// SHA-256 of every `scs-telemetry.dll` a release has shipped. These are ours, so replacing one
/// makes no backup. Shipping a new build: add its hash and keep the old ones (a test checks that
/// the bundled file is listed).
const SHIPPED_SHAS: [[u8; 32]; 1] = [hex32(
    // RenCloud v1.12.1 (#4619)
    "1d03dbc7a975e72203c60a7b9998021ceb8800b836bf28a131279979ad386cd4",
)];
/// Windows' ERROR_SHARING_VIOLATION: the game has the plugin loaded.
const SHARING_VIOLATION: i32 = 32;
/// SHA-256 of the one file a test profile treats as a plugin of an earlier release (#9285). Without
/// it a test profile never updates by itself: on a developer's PC it finds the real game folder.
const E2E_OLD_PLUGIN_ENV: &str = "PROJECTTRUCKS_E2E_OLD_PLUGIN_SHA";
/// One install at a time: two would use the same temporary file.
static INSTALLING: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// The game's 64-bit executable; its presence is how a folder "looks like ETS2".
pub(crate) const GAME_EXE: &str = "eurotrucks2.exe";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PluginState {
    /// No ETS2 folder saved.
    NoFolder,
    /// The saved folder does not look like ETS2.
    BadFolder,
    NotInstalled,
    /// A DLL is there, but it is not the one this app ships.
    Outdated,
    Installed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginStatus {
    pub state: PluginState,
    /// Where the DLL goes (or is), when the folder is usable.
    pub plugin_path: Option<String>,
    /// SHA-256 (hex) of the plugin this app ships; the first-launch prompt is dismissed per value.
    pub bundled_sha: Option<String>,
}

/// Why an install failed; the UI offers a way on that fits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InstallErrorKind {
    /// Windows doesn't let the app write there: asking for permission can help.
    Denied,
    /// Windows asked, and the answer was no.
    Declined,
    /// The game has the plugin loaded.
    InUse,
    /// The install with permission failed: copying by hand is what is left.
    Failed,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstallError {
    pub kind: InstallErrorKind,
    pub message: String,
}

impl InstallError {
    pub fn new(kind: InstallErrorKind, message: impl Into<String>) -> Self {
        InstallError {
            kind,
            message: message.into(),
        }
    }
}

impl From<String> for InstallError {
    fn from(message: String) -> Self {
        InstallError::new(InstallErrorKind::Other, message)
    }
}

pub(crate) fn plugins_dir(game: &Path) -> PathBuf {
    game.join("bin").join("win_x64").join("plugins")
}

pub(crate) fn looks_like_ets2(game: &Path) -> bool {
    game.join("bin").join("win_x64").join(GAME_EXE).is_file()
}

const fn hex32(s: &str) -> [u8; 32] {
    const fn nibble(c: u8) -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            _ => panic!("not lowercase hex"),
        }
    }
    let b = s.as_bytes();
    assert!(b.len() == 64);
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = (nibble(b[2 * i]) << 4) | nibble(b[2 * i + 1]);
        i += 1;
    }
    out
}

/// Files an older ProjectTrucks left in the plugins folder: our Funbit DLL (only if unchanged)
/// and the `.bak` our old installer made when it replaced a different one.
fn leftovers(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let old = dir.join(OLD_DLL_NAME);
    if sha256_file(&old).is_ok_and(|h| h == OLD_DLL_SHA) {
        found.push(old);
    }
    let old_backup = dir.join(format!("{OLD_DLL_NAME}.bak"));
    if old_backup.is_file() {
        found.push(old_backup);
    }
    found
}

fn sha256_file(path: &Path) -> std::io::Result<[u8; 32]> {
    Ok(Sha256::digest(std::fs::read(path)?).into())
}

fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn status_of(game: Option<&str>, bundled: &[u8]) -> Result<PluginStatus, String> {
    let bundled_sha = Some(sha_hex(bundled));
    let Some(game) = game.map(str::trim).filter(|g| !g.is_empty()) else {
        return Ok(PluginStatus {
            state: PluginState::NoFolder,
            plugin_path: None,
            bundled_sha,
        });
    };
    let game = Path::new(game);
    // A network path an older version saved is not even looked at (#7598).
    if !settings::is_on_a_drive(game) || !looks_like_ets2(game) {
        return Ok(PluginStatus {
            state: PluginState::BadFolder,
            plugin_path: None,
            bundled_sha,
        });
    }
    let target = plugins_dir(game).join(DLL_NAME);
    let state = match sha256_file(&target) {
        Ok(have) => {
            let want: [u8; 32] = Sha256::digest(bundled).into();
            if have == want {
                PluginState::Installed
            } else {
                PluginState::Outdated
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => PluginState::NotInstalled,
        Err(e) => return Err(io_error("read", &target, &e).message),
    };
    // The old plugin still there: "Update" removes it.
    let state = if leftovers(&plugins_dir(game)).is_empty() {
        state
    } else {
        PluginState::Outdated
    };
    Ok(PluginStatus {
        state,
        plugin_path: Some(target.to_string_lossy().into_owned()),
        bundled_sha,
    })
}

pub(crate) fn io_error(action: &str, path: &Path, e: &std::io::Error) -> InstallError {
    let path = path.display();
    if e.kind() == ErrorKind::PermissionDenied {
        InstallError::new(
            InstallErrorKind::Denied,
            format!("Windows doesn't let ProjectTrucks {action} {path}."),
        )
    } else if e.raw_os_error() == Some(SHARING_VIOLATION) {
        InstallError::new(
            InstallErrorKind::InUse,
            format!(
                "Could not {action} {path}: another program is using it. Close ETS2 and try again."
            ),
        )
    } else {
        format!("Could not {action} {path}: {e}").into()
    }
}

/// Puts `bytes` at `to` in one step: a temporary file next to it, read back and compared, then
/// renamed over it. After an error `to` is what it was and the temporary file is gone.
fn place(bytes: &[u8], to: &Path, write: Write) -> Result<(), InstallError> {
    let mut name = to.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let temp = to.with_file_name(name);
    // Left by a copy that was cut off. `write_new` refuses to write into anything already there.
    let _ = std::fs::remove_file(&temp);
    let placed = write(&temp, bytes)
        .and_then(|()| std::fs::read(&temp))
        .map_err(|e| io_error("write", &temp, &e))
        .and_then(|have| {
            if have == bytes {
                std::fs::rename(&temp, to).map_err(|e| io_error("write", to, &e))
            } else {
                Err(format!(
                    "The copy of {} is not complete. Check that the drive isn't full and try again.",
                    to.display()
                )
                .into())
            }
        });
    if placed.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    placed
}

/// How files are written ([`write_new`]; the tests use one that stops half way).
type Write = fn(&Path, &[u8]) -> std::io::Result<()>;

fn write_new(to: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Whether ProjectTrucks wrote this file: a DLL we shipped, or the start of the bundled one (older
/// versions copied it in place, so a copy that stopped left the rest missing or zero).
fn is_ours(existing: &[u8], bundled: &[u8]) -> bool {
    let hash: [u8; 32] = Sha256::digest(existing).into();
    let written = existing.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
    SHIPPED_SHAS.contains(&hash) || bundled.starts_with(&existing[..written])
}

/// Keeps a copy of someone else's `scs-telemetry.dll` as `.bak`, or `.bak2`, `.bak3`, … when
/// there already is a backup of something else.
fn back_up(target: &Path, existing: &[u8], write: Write) -> Result<(), InstallError> {
    for n in 1u32.. {
        let suffix = if n == 1 { String::new() } else { n.to_string() };
        let backup = target.with_file_name(format!("{DLL_NAME}.bak{suffix}"));
        match std::fs::read(&backup) {
            Ok(have) if have == existing => return Ok(()),
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return place(existing, &backup, write);
            }
            Err(e) => return Err(io_error("read", &backup, &e)),
        }
    }
    unreachable!("a free backup name exists")
}

/// Writes the bundled DLL into the game folder, backing up a different DLL already there.
pub fn install(game: &Path, bundled: &[u8]) -> Result<PluginStatus, InstallError> {
    install_into(game, bundled)?;
    Ok(status_of(Some(&game.to_string_lossy()), bundled)?)
}

pub(crate) fn install_into(game: &Path, bundled: &[u8]) -> Result<(), InstallError> {
    install_with(game, bundled, write_new)
}

fn install_with(game: &Path, bundled: &[u8], write: Write) -> Result<(), InstallError> {
    if !looks_like_ets2(game) {
        return Err(format!(
            "{} does not look like an ETS2 folder (bin/win_x64/{GAME_EXE} is missing).",
            game.display()
        )
        .into());
    }
    let dir = plugins_dir(game);
    std::fs::create_dir_all(&dir).map_err(|e| io_error("create", &dir, &e))?;
    let target = dir.join(DLL_NAME);
    match std::fs::read(&target) {
        Ok(existing) => {
            if existing != bundled {
                // A plugin the running game has loaded can't be replaced. Opening it says so;
                // the rename would only answer "access denied".
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(&target)
                    .map_err(|e| io_error("write", &target, &e))?;
                if !is_ours(&existing, bundled) {
                    back_up(&target, &existing, write)?;
                }
                place(bundled, &target, write)?;
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => place(bundled, &target, write)?,
        Err(e) => return Err(io_error("read", &target, &e)),
    }
    for old in leftovers(&dir) {
        std::fs::remove_file(&old).map_err(|e| io_error("remove", &old, &e))?;
    }
    Ok(())
}

/// What [`auto_update`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AutoUpdate {
    Updated,
    /// Ours and old, but the game runs: try again later.
    GameRunning,
    /// Not ours to replace, or it didn't work: the app asks.
    Ask,
}

/// Replaces the plugin without a question, only when the file there is exactly one that an
/// earlier release shipped (#9285). Everything else stays as it is.
fn auto_update(
    game: &Path,
    bundled: &[u8],
    shipped: &[[u8; 32]],
    game_running: impl Fn() -> bool,
) -> AutoUpdate {
    let Ok(existing) = std::fs::read(plugins_dir(game).join(DLL_NAME)) else {
        return AutoUpdate::Ask;
    };
    let hash: [u8; 32] = Sha256::digest(&existing).into();
    if existing == bundled || !shipped.contains(&hash) {
        return AutoUpdate::Ask;
    }
    if game_running() {
        return AutoUpdate::GameRunning;
    }
    match install_into(game, bundled) {
        Ok(()) => {
            tracing::info!("telemetry plugin of an earlier release updated");
            AutoUpdate::Updated
        }
        Err(e) if e.kind == InstallErrorKind::InUse => AutoUpdate::GameRunning,
        Err(e) => {
            tracing::warn!(kind = ?e.kind, error = e.message, "updating the telemetry plugin failed");
            AutoUpdate::Ask
        }
    }
}

/// The plugins [`auto_update`] may replace: in a test profile only the one a test names.
fn replaceable(test_profile: bool, test_sha: Option<&str>) -> Vec<[u8; 32]> {
    if !test_profile {
        return SHIPPED_SHAS.to_vec();
    }
    test_sha
        .filter(|s| s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .map(hex32)
        .into_iter()
        .collect()
}

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    INSTALLING.lock().unwrap_or_else(|e| e.into_inner())
}

/// The loose copy next to the exe, for copying by hand.
fn bundled_dll(app: &AppHandle) -> Result<PathBuf, String> {
    let path = app
        .path()
        .resolve(RESOURCE_PATH, tauri::path::BaseDirectory::Resource)
        .map_err(|e| e.to_string())?;
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!(
            "The bundled plugin is missing ({}).",
            path.display()
        ))
    }
}

async fn saved_folder(state: &State<'_, AppState>) -> Result<Option<String>, String> {
    Ok(settings::load(&state.pool)
        .await
        .map_err(|e| e.to_string())?
        .ets2_install_path)
}

#[tauri::command]
pub async fn telemetry_plugin_status(state: State<'_, AppState>) -> Result<PluginStatus, String> {
    let folder = saved_folder(&state).await?;
    status_of(folder.as_deref(), PLUGIN)
}

/// The saved ETS2 folder, for an install. A network path an older version saved is refused.
async fn game_folder(state: &State<'_, AppState>) -> Result<PathBuf, String> {
    let folder = saved_folder(state)
        .await?
        .ok_or("Set the ETS2 folder first.")?;
    usable_folder(&folder)
}

fn usable_folder(saved: &str) -> Result<PathBuf, String> {
    let folder = PathBuf::from(saved.trim());
    if !settings::is_on_a_drive(&folder) {
        return Err(settings::NOT_ON_A_DRIVE.into());
    }
    Ok(folder)
}

fn log_result(result: &Result<PluginStatus, InstallError>) {
    match result {
        Ok(_) => tracing::info!("telemetry plugin installed"),
        Err(e) => {
            tracing::warn!(kind = ?e.kind, error = e.message, "installing the telemetry plugin failed")
        }
    }
}

#[tauri::command]
pub async fn install_telemetry_plugin(
    state: State<'_, AppState>,
) -> Result<PluginStatus, InstallError> {
    let game = game_folder(&state).await?;
    let result = {
        let _one = one_at_a_time();
        install(&game, PLUGIN)
    };
    log_result(&result);
    result
}

/// Updates a plugin that came with an earlier release, without a question (#9285).
#[tauri::command]
pub async fn auto_update_telemetry_plugin(
    state: State<'_, AppState>,
) -> Result<AutoUpdate, String> {
    let game = game_folder(&state).await?;
    let shipped = replaceable(
        crate::db::test_profile_dir().is_some(),
        std::env::var(E2E_OLD_PLUGIN_ENV).ok().as_deref(),
    );
    let _one = one_at_a_time();
    Ok(auto_update(
        &game,
        PLUGIN,
        &shipped,
        crate::updater::game_running,
    ))
}

/// The same after Windows refused: asks for permission for this one copy (#7616).
#[tauri::command]
pub async fn install_telemetry_plugin_with_permission(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
) -> Result<PluginStatus, InstallError> {
    let game = game_folder(&state).await?;
    #[cfg(windows)]
    let owner = window.hwnd().map_or(0, |h| h.0 as isize);
    #[cfg(not(windows))]
    let owner = {
        let _ = window;
        0
    };
    let result = tauri::async_runtime::spawn_blocking(move || {
        elevation::install_with_permission(&game, owner)?;
        Ok(status_of(Some(&game.to_string_lossy()), PLUGIN)?)
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string().into()));
    log_result(&result);
    result
}

/// Shows the plugin file ("plugin") or where it goes ("game") in Explorer, for copying by hand.
#[tauri::command]
pub async fn open_plugin_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    target: String,
) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let plugin = bundled_dll(&app)?;
    let game = game_folder(&state).await?;
    if !looks_like_ets2(&game) {
        return Err("The saved folder does not look like an ETS2 folder.".into());
    }
    // An Explorer window would take the focus from whoever is at the PC.
    if crate::db::test_profile_dir().is_some() {
        return Ok(());
    }
    if target == "plugin" {
        return app
            .opener()
            .reveal_item_in_dir(plugin)
            .map_err(|e| e.to_string());
    }
    let plugins = plugins_dir(&game);
    let dir = if plugins.is_dir() {
        plugins
    } else {
        game.join("bin").join("win_x64")
    };
    app.opener()
        .open_path(dir.to_string_lossy(), None::<&str>)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        root: PathBuf,
        game: PathBuf,
        bundled: &'static [u8],
    }

    impl Fake {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("pt-plugin-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let game = root.join("ets2");
            std::fs::create_dir_all(game.join("bin").join("win_x64")).unwrap();
            std::fs::write(game.join("bin").join("win_x64").join(GAME_EXE), b"exe").unwrap();
            Fake {
                root,
                game,
                bundled: b"new plugin",
            }
        }
        fn target(&self) -> PathBuf {
            plugins_dir(&self.game).join(DLL_NAME)
        }
        fn backup(&self) -> PathBuf {
            plugins_dir(&self.game).join(format!("{DLL_NAME}.bak"))
        }
        fn state(&self) -> PluginState {
            status_of(Some(&self.game.to_string_lossy()), self.bundled)
                .unwrap()
                .state
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn fresh_install_creates_the_plugins_folder() {
        let f = Fake::new("fresh");
        assert_eq!(f.state(), PluginState::NotInstalled);
        assert_eq!(
            install(&f.game, f.bundled).unwrap().state,
            PluginState::Installed
        );
        assert_eq!(std::fs::read(f.target()).unwrap(), b"new plugin");
        assert!(!f.backup().exists());
        assert_eq!(f.state(), PluginState::Installed);
    }

    #[test]
    fn a_different_dll_is_outdated_and_gets_backed_up() {
        let f = Fake::new("outdated");
        std::fs::create_dir_all(plugins_dir(&f.game)).unwrap();
        std::fs::write(f.target(), b"old plugin").unwrap();
        assert_eq!(f.state(), PluginState::Outdated);

        assert_eq!(
            install(&f.game, f.bundled).unwrap().state,
            PluginState::Installed
        );
        assert_eq!(std::fs::read(f.target()).unwrap(), b"new plugin");
        assert_eq!(std::fs::read(f.backup()).unwrap(), b"old plugin");
    }

    fn sha(bytes: &[u8]) -> [u8; 32] {
        Sha256::digest(bytes).into()
    }

    #[test]
    fn a_plugin_of_an_earlier_release_is_updated_without_a_question() {
        let f = Fake::new("auto");
        let shipped = [sha(b"old release"), sha(f.bundled)];
        put(f.target(), b"old release");

        // The game runs: later.
        assert_eq!(
            auto_update(&f.game, f.bundled, &shipped, || true),
            AutoUpdate::GameRunning
        );
        assert_eq!(std::fs::read(f.target()).unwrap(), b"old release");

        assert_eq!(
            auto_update(&f.game, f.bundled, &shipped, || false),
            AutoUpdate::Updated
        );
        assert_eq!(f.state(), PluginState::Installed);

        // Nothing left to do.
        assert_eq!(
            auto_update(&f.game, f.bundled, &shipped, || false),
            AutoUpdate::Ask
        );
    }

    #[test]
    fn anything_else_is_never_replaced_without_a_question() {
        let f = Fake::new("auto-ask");
        let shipped = [sha(b"old release"), sha(f.bundled)];
        // No plugin yet: nothing is installed.
        assert_eq!(
            auto_update(&f.game, f.bundled, &shipped, || false),
            AutoUpdate::Ask
        );
        assert!(!f.target().exists());

        // Another app's file, and a cut-off copy of our own.
        for other in [&b"another tool's plugin"[..], b"new pl"] {
            put(f.target(), other);
            assert_eq!(
                auto_update(&f.game, f.bundled, &shipped, || false),
                AutoUpdate::Ask
            );
            assert_eq!(std::fs::read(f.target()).unwrap(), other);
        }
    }

    #[test]
    fn a_failed_automatic_update_keeps_the_old_plugin() {
        let f = Fake::new("auto-fail");
        put(f.target(), b"old release");
        // A folder in the way of the temporary file stands in for a refused write.
        std::fs::create_dir_all(plugins_dir(&f.game).join(format!("{DLL_NAME}.tmp"))).unwrap();
        assert_eq!(
            auto_update(&f.game, f.bundled, &[sha(b"old release")], || false),
            AutoUpdate::Ask
        );
        assert_eq!(std::fs::read(f.target()).unwrap(), b"old release");
    }

    #[test]
    fn a_test_profile_only_replaces_the_file_a_test_names() {
        assert_eq!(replaceable(false, None), SHIPPED_SHAS);
        assert_eq!(
            replaceable(false, Some(&sha_hex(b"x"))),
            SHIPPED_SHAS,
            "a real profile ignores the test's variable"
        );
        assert!(replaceable(true, None).is_empty());
        assert!(replaceable(true, Some("not a hash")).is_empty());
        assert_eq!(replaceable(true, Some(&sha_hex(b"x"))), [sha(b"x")]);
    }

    /// Writes half the file and reports success, like a copy cut off by a crash or a full disk.
    fn half_write(to: &Path, bytes: &[u8]) -> std::io::Result<()> {
        std::fs::write(to, &bytes[..bytes.len() / 2])
    }

    fn failing_write(to: &Path, bytes: &[u8]) -> std::io::Result<()> {
        half_write(to, bytes)?;
        Err(std::io::Error::other("disk full"))
    }

    fn files(f: &Fake) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(plugins_dir(&f.game))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_copy_that_stops_half_way_changes_nothing() {
        let f = Fake::new("half");
        for write in [half_write as Write, failing_write] {
            assert!(install_with(&f.game, f.bundled, write).is_err());
            assert!(files(&f).is_empty(), "no broken plugin, no temporary file");
        }

        put(f.target(), b"another tool's plugin");
        for write in [half_write as Write, failing_write] {
            assert!(install_with(&f.game, f.bundled, write).is_err());
            assert_eq!(files(&f), [DLL_NAME]);
            assert_eq!(std::fs::read(f.target()).unwrap(), b"another tool's plugin");
        }

        // The retry works, with the good file as the backup.
        install(&f.game, f.bundled).unwrap();
        assert_eq!(std::fs::read(f.target()).unwrap(), b"new plugin");
        assert_eq!(std::fs::read(f.backup()).unwrap(), b"another tool's plugin");
    }

    #[test]
    fn a_broken_copy_of_our_own_never_replaces_the_backup() {
        let f = Fake::new("partial");
        put(f.backup(), b"another tool's plugin");
        // What an older version could leave: the start of the file, with or without zeros after it.
        for partial in [&b"new pl"[..], b"new pl\0\0\0\0", b""] {
            put(f.target(), partial);
            install(&f.game, f.bundled).unwrap();
            assert_eq!(std::fs::read(f.target()).unwrap(), b"new plugin");
            assert_eq!(std::fs::read(f.backup()).unwrap(), b"another tool's plugin");
            assert_eq!(files(&f), [DLL_NAME.to_string(), format!("{DLL_NAME}.bak")]);
        }
    }

    #[test]
    fn a_plugin_we_shipped_is_replaced_without_a_backup() {
        let hash: [u8; 32] = Sha256::digest(PLUGIN).into();
        assert!(
            SHIPPED_SHAS.contains(&hash),
            "add the bundled plugin's SHA-256 to SHIPPED_SHAS (and keep the old ones)"
        );
        let f = Fake::new("shipped");
        put(f.target(), PLUGIN);
        install(&f.game, f.bundled).unwrap();
        assert_eq!(files(&f), [DLL_NAME]);
        assert_eq!(std::fs::read(f.target()).unwrap(), b"new plugin");
    }

    #[test]
    fn a_second_foreign_plugin_gets_its_own_backup() {
        let f = Fake::new("second");
        put(f.target(), b"tool one");
        install(&f.game, f.bundled).unwrap();
        for _ in 0..2 {
            put(f.target(), b"tool two");
            install(&f.game, f.bundled).unwrap();
        }
        assert_eq!(std::fs::read(f.backup()).unwrap(), b"tool one");
        assert_eq!(
            std::fs::read(plugins_dir(&f.game).join(format!("{DLL_NAME}.bak2"))).unwrap(),
            b"tool two"
        );
        assert_eq!(files(&f).len(), 3, "the same file is backed up once");
    }

    /// The running game holds its plugins without letting anyone write to them.
    #[cfg(windows)]
    #[test]
    fn a_plugin_in_use_says_to_close_the_game() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let f = Fake::new("in-use");
        put(f.target(), b"another tool's plugin");
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(f.target())
            .unwrap();
        let e = install(&f.game, f.bundled).unwrap_err();
        assert_eq!(e.kind, InstallErrorKind::InUse);
        assert!(e.message.contains("Close ETS2"), "{e:?}");
        assert_eq!(files(&f), [DLL_NAME]);
        drop(held);
        install(&f.game, f.bundled).unwrap();
    }

    #[test]
    fn hex32_matches_sha_hex() {
        let hash: [u8; 32] = Sha256::digest(b"new plugin").into();
        assert_eq!(hex32(&sha_hex(b"new plugin")), hash);
    }

    fn put(path: PathBuf, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// Copies the Funbit DLL we used to ship (kept in assets for provenance) into the fake game.
    fn put_our_old_dll(f: &Fake) {
        let real = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../assets/telemetry-plugin/win_x64")
            .join(OLD_DLL_NAME);
        assert_eq!(
            sha256_file(&real).unwrap(),
            OLD_DLL_SHA,
            "OLD_DLL_SHA drifted"
        );
        put(
            plugins_dir(&f.game).join(OLD_DLL_NAME),
            &std::fs::read(&real).unwrap(),
        );
    }

    #[test]
    fn updating_removes_our_old_plugin_and_its_backup() {
        let f = Fake::new("old-ours");
        put_our_old_dll(&f);
        put(
            plugins_dir(&f.game).join(format!("{OLD_DLL_NAME}.bak")),
            b"what was there first",
        );
        // Only the old plugin: an update, not a fresh install.
        assert_eq!(f.state(), PluginState::Outdated);

        assert_eq!(
            install(&f.game, f.bundled).unwrap().state,
            PluginState::Installed
        );
        assert_eq!(std::fs::read(f.target()).unwrap(), b"new plugin");
        assert!(!plugins_dir(&f.game).join(OLD_DLL_NAME).exists());
        assert!(!plugins_dir(&f.game)
            .join(format!("{OLD_DLL_NAME}.bak"))
            .exists());
    }

    #[test]
    fn the_new_plugin_with_our_old_one_still_there_is_outdated() {
        let f = Fake::new("both");
        install(&f.game, f.bundled).unwrap();
        put_our_old_dll(&f);
        assert_eq!(f.state(), PluginState::Outdated);
        install(&f.game, f.bundled).unwrap();
        assert_eq!(f.state(), PluginState::Installed);
        assert!(
            !f.backup().exists(),
            "the right scs-telemetry.dll is not backed up"
        );
    }

    #[test]
    fn other_apps_plugins_are_left_alone() {
        let f = Fake::new("others");
        // Someone else's Funbit build, and another tracker's DLL.
        put(
            plugins_dir(&f.game).join(OLD_DLL_NAME),
            b"another app's funbit build",
        );
        put(
            plugins_dir(&f.game).join("ETSSharedMemoryMapPlugin64v2.dll"),
            b"other tracker",
        );
        assert_eq!(f.state(), PluginState::NotInstalled);
        install(&f.game, f.bundled).unwrap();
        assert_eq!(f.state(), PluginState::Installed);
        assert_eq!(
            std::fs::read(plugins_dir(&f.game).join(OLD_DLL_NAME)).unwrap(),
            b"another app's funbit build"
        );
        assert!(plugins_dir(&f.game)
            .join("ETSSharedMemoryMapPlugin64v2.dll")
            .exists());
    }

    #[test]
    fn installing_twice_changes_nothing() {
        let f = Fake::new("twice");
        install(&f.game, f.bundled).unwrap();
        install(&f.game, f.bundled).unwrap();
        assert!(!f.backup().exists());
    }

    #[test]
    fn bad_and_missing_folders() {
        let f = Fake::new("bad");
        let other = f.root.join("not-a-game");
        std::fs::create_dir_all(&other).unwrap();
        let bad = status_of(Some(&other.to_string_lossy()), f.bundled).unwrap();
        assert_eq!(bad.state, PluginState::BadFolder);
        assert!(install(&other, f.bundled)
            .unwrap_err()
            .message
            .contains("does not look like an ETS2 folder"));
        assert!(!other.join("bin").exists());

        assert_eq!(
            status_of(None, f.bundled).unwrap().state,
            PluginState::NoFolder
        );
        // The same folder, reached as a network path or a device path, is never opened (#7598).
        let game = f.game.to_string_lossy().into_owned();
        for path in [
            format!(r"\\?\{game}"),
            format!(r"\\localhost\{}", game.replacen(':', "$", 1)),
        ] {
            let status = status_of(Some(&path), f.bundled).unwrap();
            assert_eq!(status.state, PluginState::BadFolder, "{path}");
            assert_eq!(status.plugin_path, None);
            assert!(usable_folder(&path).is_err(), "{path}");
        }
        assert_eq!(usable_folder(&format!(" {game} ")), Ok(f.game.clone()));
        assert_eq!(
            status_of(Some("  "), f.bundled).unwrap().state,
            PluginState::NoFolder
        );
    }

    #[test]
    fn a_leftover_temporary_file_is_not_written_into() {
        let f = Fake::new("leftover-temp");
        let temp = plugins_dir(&f.game).join(format!("{DLL_NAME}.tmp"));
        put(temp.clone(), b"cut off");
        assert!(write_new(&temp, b"x").is_err());
        install(&f.game, f.bundled).unwrap();
        assert_eq!(files(&f), [DLL_NAME]);
    }

    /// The app must never send people to "run as administrator" (#7616).
    #[test]
    fn a_refusal_by_windows_can_be_told_apart() {
        let e = std::io::Error::from(ErrorKind::PermissionDenied);
        let e = io_error("write", Path::new(r"C:\Program Files\ETS2\x.dll"), &e);
        assert_eq!(e.kind, InstallErrorKind::Denied);
        assert!(!e.message.contains("administrator"), "{e:?}");
        let json = serde_json::to_value(&e).unwrap();
        assert_eq!(json["kind"], "denied");
    }
}
