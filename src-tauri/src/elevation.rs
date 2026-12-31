//! Windows' administrator permission (#7616).
//!
//! The app itself never needs it. When Windows refuses to write into the game folder, "Install
//! with permission" starts this same exe once more through `runas` with [`HELPER_ARG`]: Windows
//! asks, and that second process ([`helper_main`]) copies the plugin and ends without ever
//! opening a window. Its answer is its exit code.
//!
//! The helper runs with more rights than whoever could have prepared the folders around it, so:
//! - the plugin is compiled into the exe ([`plugin_installer::PLUGIN`]), there is no file to swap;
//! - DLLs only load from System32: `build.rs` links the exe with `/DEPENDENTLOADFLAG` (for the
//!   ones loaded before `main`), [`only_system_dlls`] covers the rest;
//! - the only input is the game folder. Its real path must be on a local drive, hold the game's
//!   exe, and have `bin\win_x64\plugins` as real folders, not links that lead somewhere else. The
//!   folders stay open while it works, so nobody can swap them for others.
//!
//! [`is_elevated`] is for the updater, which doesn't install while the app has those rights.
//!
//! Test profiles never ask Windows: [`PERMISSION_ENV`] and [`ELEVATED_ENV`] stand in.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf, Prefix};

use crate::db;
use crate::plugin_installer::{self, InstallError, InstallErrorKind};

/// Starts the exe as the helper; the next argument is the game folder.
pub const HELPER_ARG: &str = "--install-game-plugin";
/// Test profiles only: `yes` runs the helper without asking Windows; anything else is a "No".
pub const PERMISSION_ENV: &str = "PROJECTTRUCKS_E2E_PERMISSION";
/// Test profiles only: `1` makes [`is_elevated`] say yes.
pub const ELEVATED_ENV: &str = "PROJECTTRUCKS_E2E_ELEVATED";

const EXIT_OK: i32 = 0;
const EXIT_OTHER: i32 = 20;
const EXIT_DENIED: i32 = 21;
const EXIT_IN_USE: i32 = 22;

/// Runs the helper when the arguments ask for it and returns its exit code; `None` = start the
/// app as usual. Called first thing in `main`.
pub fn helper_main(args: impl IntoIterator<Item = OsString>) -> Option<i32> {
    let mut args = args.into_iter().skip(1);
    if args.next()? != HELPER_ARG {
        return None;
    }
    only_system_dlls();
    let (Some(game), None) = (args.next(), args.next()) else {
        return Some(EXIT_OTHER);
    };
    Some(match install_locked(Path::new(&game)) {
        Ok(()) => EXIT_OK,
        Err(e) => match e.kind {
            InstallErrorKind::Denied => EXIT_DENIED,
            InstallErrorKind::InUse => EXIT_IN_USE,
            _ => EXIT_OTHER,
        },
    })
}

fn helper_answer(code: i32) -> Result<(), InstallError> {
    let (kind, message) = match code {
        EXIT_OK => return Ok(()),
        EXIT_DENIED => (
            InstallErrorKind::Failed,
            "Windows refused the copy even with your permission.",
        ),
        EXIT_IN_USE => (
            InstallErrorKind::InUse,
            "Another program is using the plugin. Close ETS2 and try again.",
        ),
        _ => (
            InstallErrorKind::Failed,
            "The plugin could not be installed with permission.",
        ),
    };
    Err(InstallError::new(kind, message))
}

fn declined() -> InstallError {
    InstallError::new(
        InstallErrorKind::Declined,
        "Windows didn't get your permission, so the plugin wasn't installed.",
    )
}

/// `path` as one argument on a Windows command line. A path can't contain a quote; backslashes
/// before the closing one are doubled, or they would escape it.
fn quote(path: &str) -> Option<String> {
    if path.contains(['"', '\0']) {
        return None;
    }
    let trailing = path.len() - path.trim_end_matches('\\').len();
    Some(format!("\"{path}{}\"", "\\".repeat(trailing)))
}

/// Asks Windows for permission and installs the plugin into `game`. Blocks until the helper is
/// done. `owner` is the app's window, so the question belongs to it.
pub fn install_with_permission(game: &Path, owner: isize) -> Result<(), InstallError> {
    let failed = |m: String| InstallError::new(InstallErrorKind::Failed, m);
    let exe = std::env::current_exe().map_err(|e| failed(e.to_string()))?;
    if db::test_profile_dir().is_some() {
        if std::env::var(PERMISSION_ENV).as_deref() != Ok("yes") {
            return Err(declined());
        }
        let status = std::process::Command::new(exe)
            .arg(HELPER_ARG)
            .arg(game)
            .status()
            .map_err(|e| failed(e.to_string()))?;
        return helper_answer(status.code().unwrap_or(EXIT_OTHER));
    }
    let folder = quote(&game.to_string_lossy())
        .ok_or_else(|| failed("The ETS2 folder isn't a valid path.".into()))?;
    helper_answer(windows::run_as_admin(
        &exe,
        &format!("{HELPER_ARG} {folder}"),
        owner,
    )?)
}

/// Is the app running with administrator rights it got by asking for them? `false` when Windows
/// never asks on this PC (UAC off, the built-in Administrator): there "start it normally" would
/// be advice nobody can follow.
pub fn is_elevated() -> bool {
    if db::test_profile_dir().is_some() {
        return std::env::var(ELEVATED_ENV).is_ok_and(|v| v == "1");
    }
    windows::has_full_token()
}

/// What the helper does: finds the real folders, holds them, installs.
fn install_locked(game: &Path) -> Result<(), InstallError> {
    let refuse = |why: &str| {
        InstallError::new(
            InstallErrorKind::Failed,
            format!("{} {why}", game.display()),
        )
    };
    let on_a_drive = matches!(
        game.components().next(),
        Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_))
    );
    if !on_a_drive || !game.is_absolute() {
        return Err(refuse("is not a folder on a drive of this PC."));
    }
    // The Steam library may be behind a link the player made; work on where it really is.
    let real = std::fs::canonicalize(game).map_err(|_| refuse("can't be opened."))?;
    if !matches!(
        real.components().next(),
        Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_))
    ) {
        return Err(refuse("is not on a drive of this PC."));
    }
    let bin = real.join("bin").join("win_x64");
    let _bin = hold(&bin).ok_or_else(|| refuse("does not look like an ETS2 folder."))?;
    if !plugin_installer::looks_like_ets2(&real) {
        return Err(refuse("does not look like an ETS2 folder."));
    }
    let plugins = plugin_installer::plugins_dir(&real);
    std::fs::create_dir_all(&plugins)
        .map_err(|e| plugin_installer::io_error("create", &plugins, &e))?;
    let _plugins =
        hold(&plugins).ok_or_else(|| refuse("has a link where its folder should be."))?;
    plugin_installer::install_into(&real, plugin_installer::PLUGIN)
}

/// Opens a folder so that neither it nor a folder above it can be renamed or deleted while the
/// handle lives. `None` when it isn't there, or when `path` leads somewhere else through a link.
fn hold(path: &Path) -> Option<std::fs::File> {
    let handle = windows::open_folder(path).ok()?;
    let real: PathBuf = std::fs::canonicalize(path).ok()?;
    (real.to_string_lossy().to_lowercase() == path.to_string_lossy().to_lowercase())
        .then_some(handle)
}

fn only_system_dlls() {
    windows::only_system_dlls();
}

#[cfg(windows)]
mod windows {
    use std::fs::File;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::Path;

    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_CANCELLED, HANDLE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevationType, TokenElevationTypeFull, TOKEN_ELEVATION_TYPE,
        TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::System::LibraryLoader::{
        SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    use super::{declined, InstallError, InstallErrorKind};

    /// The copy takes well under a second; this only stops an endless wait.
    const HELPER_TIMEOUT_MS: u32 = 60_000;

    pub fn open_folder(path: &Path) -> std::io::Result<File> {
        const FILE_LIST_DIRECTORY: u32 = 0x1;
        const FILE_READ_ATTRIBUTES: u32 = 0x80;
        const FILE_SHARE_READ_WRITE: u32 = 0x3; // no FILE_SHARE_DELETE: it can't be moved away
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        std::fs::OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
    }

    pub fn only_system_dlls() {
        // SAFETY: a plain call that only changes this process's DLL search path.
        unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    }

    pub fn has_full_token() -> bool {
        // SAFETY: the token handle is checked and closed; the buffer is the type the class returns.
        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return false;
            }
            let mut kind: TOKEN_ELEVATION_TYPE = 0;
            let mut len = 0;
            let ok = GetTokenInformation(
                token,
                TokenElevationType,
                (&raw mut kind).cast(),
                std::mem::size_of::<TOKEN_ELEVATION_TYPE>() as u32,
                &mut len,
            );
            CloseHandle(token);
            ok != 0 && kind == TokenElevationTypeFull
        }
    }

    /// Runs `exe params` through Windows' permission question and returns its exit code.
    pub fn run_as_admin(exe: &Path, params: &str, owner: isize) -> Result<i32, InstallError> {
        let wide = |s: &std::ffi::OsStr| -> Vec<u16> { s.encode_wide().chain([0]).collect() };
        let verb = wide("runas".as_ref());
        let file = wide(exe.as_os_str());
        let params = wide(params.as_ref());
        let failed = |m: String| InstallError::new(InstallErrorKind::Failed, m);
        // SAFETY: the strings are NUL-terminated and outlive the call, the struct is sized as the
        // API asks, and the process handle is checked and closed.
        unsafe {
            let com = CoInitializeEx(
                std::ptr::null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            );
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
            info.hwnd = owner as _;
            info.lpVerb = verb.as_ptr();
            info.lpFile = file.as_ptr();
            info.lpParameters = params.as_ptr();
            info.nShow = SW_HIDE;
            let started = ShellExecuteExW(&mut info) != 0;
            let error = GetLastError();
            if com >= 0 {
                CoUninitialize();
            }
            if !started {
                return Err(if error == ERROR_CANCELLED {
                    declined()
                } else {
                    failed(format!(
                        "Windows could not ask for permission (error {error})."
                    ))
                });
            }
            if info.hProcess.is_null() {
                return Err(failed("The plugin installer didn't start.".into()));
            }
            let mut code = 0u32;
            let done = WaitForSingleObject(info.hProcess, HELPER_TIMEOUT_MS) == WAIT_OBJECT_0
                && GetExitCodeProcess(info.hProcess, &mut code) != 0;
            CloseHandle(info.hProcess);
            if done {
                Ok(code as i32)
            } else {
                Err(failed("The plugin installer didn't finish.".into()))
            }
        }
    }
}

#[cfg(not(windows))]
mod windows {
    use super::{InstallError, InstallErrorKind};
    use std::path::Path;

    pub fn open_folder(path: &Path) -> std::io::Result<std::fs::File> {
        std::fs::File::open(path)
    }
    pub fn only_system_dlls() {}
    pub fn has_full_token() -> bool {
        false
    }
    pub fn run_as_admin(_: &Path, _: &str, _: isize) -> Result<i32, InstallError> {
        Err(InstallError::new(
            InstallErrorKind::Failed,
            "Only Windows needs this permission.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("pt-elevation-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Folder(dir)
        }
        fn game(&self) -> PathBuf {
            let game = self.0.join("Euro Truck Simulator 2");
            let bin = game.join("bin").join("win_x64");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(bin.join(plugin_installer::GAME_EXE), b"exe").unwrap();
            game
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn normal_starts_are_not_the_helper() {
        assert_eq!(helper_main(args(&["projecttrucks.exe"])), None);
        assert_eq!(helper_main(args(&["projecttrucks.exe", "C:\\x"])), None);
        assert_eq!(helper_main(args(&[])), None);
    }

    #[test]
    fn a_helper_start_never_becomes_the_app() {
        for bad in [
            &["exe", HELPER_ARG][..],
            &["exe", HELPER_ARG, "C:\\a", "C:\\b"],
            &["exe", HELPER_ARG, "relative\\folder"],
            &["exe", HELPER_ARG, "\\\\server\\share\\ETS2"],
            &["exe", HELPER_ARG, "\\\\?\\C:\\Windows"],
            &["exe", HELPER_ARG, "C:\\Windows"],
        ] {
            assert_eq!(helper_main(args(bad)), Some(EXIT_OTHER), "{bad:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_helper_installs_the_plugin_it_carries() {
        let f = Folder::new("install");
        let game = f.game();
        let code = helper_main(args(&["exe", HELPER_ARG, &game.to_string_lossy()]));
        assert_eq!(code, Some(EXIT_OK));
        let dll = plugin_installer::plugins_dir(&game).join("scs-telemetry.dll");
        assert_eq!(std::fs::read(dll).unwrap(), plugin_installer::PLUGIN);
    }

    /// A junction needs no special rights to make, so it is what an attacker would use.
    #[cfg(windows)]
    fn junction(link: &Path, to: &Path) {
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(to)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    #[cfg(windows)]
    #[test]
    fn a_plugins_folder_that_leads_elsewhere_is_refused() {
        let f = Folder::new("junction");
        let game = f.game();
        let elsewhere = f.0.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        junction(&plugin_installer::plugins_dir(&game), &elsewhere);
        let e = install_locked(&game).unwrap_err();
        assert_eq!(e.kind, InstallErrorKind::Failed);
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        std::fs::remove_dir(plugin_installer::plugins_dir(&game)).unwrap();
    }

    /// Players do move their library and leave a link behind.
    #[cfg(windows)]
    #[test]
    fn a_game_folder_behind_a_link_works() {
        let f = Folder::new("moved");
        let game = f.game();
        let link = f.0.join("link");
        junction(&link, &game);
        install_locked(&link).unwrap();
        assert!(plugin_installer::plugins_dir(&game)
            .join("scs-telemetry.dll")
            .is_file());
        std::fs::remove_dir(&link).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_held_folder_cannot_be_moved_away() {
        let f = Folder::new("held");
        let game = f.game();
        let bin = std::fs::canonicalize(&game)
            .unwrap()
            .join("bin")
            .join("win_x64");
        let away = f.0.join("away");
        let held = hold(&bin).unwrap();
        assert!(std::fs::rename(&bin, &away).is_err());
        assert!(std::fs::rename(&game, &away).is_err());
        drop(held);
        std::fs::rename(&game, &away).unwrap();
    }

    #[test]
    fn paths_stay_one_argument() {
        assert_eq!(
            quote(r"C:\Program Files\ETS2").unwrap(),
            r#""C:\Program Files\ETS2""#
        );
        assert_eq!(quote(r"D:\").unwrap(), r#""D:\\""#);
        assert_eq!(quote(r#"C:\a" --other "b"#), None);
    }

    #[test]
    fn answers_say_what_happened() {
        assert_eq!(helper_answer(EXIT_OK), Ok(()));
        let kind = |code| helper_answer(code).unwrap_err().kind;
        assert_eq!(kind(EXIT_IN_USE), InstallErrorKind::InUse);
        // Not `Denied`: that would offer the same question again as if it were new.
        assert_eq!(kind(EXIT_DENIED), InstallErrorKind::Failed);
        assert_eq!(kind(1), InstallErrorKind::Failed);
    }
}
