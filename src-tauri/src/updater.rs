//! One-click app updates (card #3354).
//!
//! On launch (when the `check_updates` setting is on) and from Settings → "Check now", the app
//! asks GitHub for the latest release. When it is newer than this build, the banner offers
//! "Update to vX.Y.Z": the app downloads the release's `_x64-setup.exe` into its own temp folder,
//! checks the size, the SHA-256 GitHub publishes for the asset and our own signature from the
//! `.sig` file next to it ([`crate::update_signature`], #7590), starts the NSIS installer in
//! passive mode (`/P /R /UPDATE`: progress bar only, relaunch when done, keep shortcuts) and exits
//! so the installer can replace the files.
//!
//! Test profiles (`PROJECTTRUCKS_DATA_DIR` set) never talk to GitHub: they check only when
//! `PROJECTTRUCKS_UPDATE_FEED` points at a fake feed (the E2E suite serves one from Node), and the
//! download goes under the data dir. Debug builds outside a test profile don't check at all.
//! Builds for other platforms can't replace themselves (unsigned), so they only link to the
//! release page.
//!
//! "Install updates automatically" (card #4683, setting `auto_install_updates`, default off):
//! when a check finds a newer release, the installer downloads and is verified in the background
//! (state `ready`), with a `pending.json` next to it. It installs when the app closes
//! ([`Updater::on_exit`]), or, if that had to wait, on the next launch before the window opens.
//! Both use `/P /R /UPDATE`, so the app opens again on the new version (Shay, #4855). Never while ETS2 is running
//! or a job is being recorded, and never mid-session. Test profiles can fake the running game
//! ([`GAME_RUNNING_ENV`]) and record installer launches instead of running them ([`DRY_RUN_ENV`]).
//!
//! Nothing installs while the app runs as administrator (#7616): the installer would get those
//! rights too. A downloaded update that is refused while no window is open is written to
//! [`REFUSED_FILE`], and the app says so on its next launch ([`UpdateStatus::notice`], #7611).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::io::AsyncWriteExt;

use crate::{db, elevation, update_signature};

/// Test-profile-only override for the release feed (a GitHub "latest release" JSON document).
pub const FEED_ENV: &str = "PROJECTTRUCKS_UPDATE_FEED";
/// Test-profile-only: the public key the fake feed signs with.
pub const KEY_ENV: &str = "PROJECTTRUCKS_UPDATE_KEY";
const GITHUB_FEED: &str =
    "https://api.github.com/repos/PunterDigital/project-trucks/releases/latest";
/// Suffix of the NSIS installer `tauri-action` attaches to each release.
const INSTALLER_SUFFIX: &str = "_x64-setup.exe";
/// Event carrying the new [`UpdateStatus`] whenever it changes.
pub const STATUS_EVENT: &str = "update:status";
/// Flags understood by Tauri's NSIS template (`installer.nsi`): `/P` passive (progress bar, no
/// questions), `/R` start the app again when done, `/UPDATE` update in place (skips the reinstall
/// page and doesn't recreate shortcuts the user removed).
pub const INSTALLER_ARGS: [&str; 3] = ["/P", "/R", "/UPDATE"];
/// Written next to a background download: what the next launch may install.
const PENDING_FILE: &str = "pending.json";
/// Next to the download folder (which gets cleared): an update that was refused on exit.
const REFUSED_FILE: &str = "update-refused.json";
const RUNS_AS_ADMIN: &str = "ProjectTrucks is running as administrator, so it doesn't install updates. Close it, start it the normal way and update then.";
/// Test profiles only: `1` makes [`game_running`] say ETS2 is running.
pub const GAME_RUNNING_ENV: &str = "PROJECTTRUCKS_E2E_GAME_RUNNING";
/// Test profiles only: `1` appends each installer launch to `<data dir>/installer-launches.log`
/// instead of running the installer.
pub const DRY_RUN_ENV: &str = "PROJECTTRUCKS_UPDATE_DRY_RUN";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UpdateState {
    /// No checks in this build or profile (`message` says why).
    Disabled,
    /// Nothing checked yet (the setting is off, or the launch check hasn't run).
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    /// Downloaded and verified in the background ("Install updates automatically"); it installs
    /// when the app closes.
    Ready,
    /// The installer has been started; the app is about to exit.
    Installing,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LatestRelease {
    /// Without the leading `v`.
    pub version: String,
    /// `true` when this build can download and run the installer itself (Windows with an
    /// `_x64-setup.exe` asset); otherwise the banner links to the release page.
    pub can_install: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub current_version: String,
    pub state: UpdateState,
    /// The newer release, while there is one (kept through download errors so the banner can
    /// offer "Try again").
    pub latest: Option<LatestRelease>,
    /// Download progress in bytes (`total` is 0 when unknown).
    pub received: u64,
    pub total: u64,
    /// Error text for `error`, the reason for `disabled`.
    pub message: Option<String>,
    /// A downloaded update that was refused when nobody could see it (on exit, or at launch).
    pub notice: Option<String>,
}

/// Why a downloaded update was refused. Only this goes into [`REFUSED_FILE`], not the text: other
/// programs can write there too, and must not be able to put words on our screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RefusedBecause {
    Changed,
    NotSigned,
    NotPublished,
    NotStarted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    /// Without the leading `v`.
    pub version: String,
    pub because: RefusedBecause,
}

impl Refusal {
    /// `None` when the version isn't one (a file somebody else wrote).
    pub fn notice(&self) -> Option<String> {
        let version = parse_version(&self.version)?;
        let because = match self.because {
            RefusedBecause::Changed => {
                "the downloaded file was changed or removed on this PC after it was checked"
            }
            RefusedBecause::NotSigned => "the downloaded file isn't signed by Punter Digital",
            RefusedBecause::NotPublished => "the release no longer offers the downloaded file",
            RefusedBecause::NotStarted => "Windows couldn't start the installer",
        };
        Some(format!(
            "The update to v{version} wasn't installed: {because}. You still have the version you had."
        ))
    }
}

/// The parts of GitHub's release JSON we use.
#[derive(Debug, Clone, Deserialize)]
pub struct GhRelease {
    pub tag_name: String,
    #[serde(default)]
    pub assets: Vec<GhAsset>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct GhAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
    /// `sha256:<hex>`; GitHub fills it in for assets uploaded since mid 2025.
    #[serde(default)]
    pub digest: Option<String>,
}

/// Where update checks go.
#[derive(Debug, Clone, PartialEq)]
pub enum Feed {
    Off(&'static str),
    Url { url: String, allow_http: bool },
}

/// Test profiles only use an explicit fake feed; debug builds don't check; release builds ask
/// GitHub. The env var is ignored outside a test profile, so it can't redirect a real install.
pub fn resolve_feed(test_profile: bool, debug_build: bool, env_feed: Option<String>) -> Feed {
    let env_feed = env_feed
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty());
    if test_profile {
        match env_feed {
            Some(url) => Feed::Url {
                url,
                allow_http: true,
            },
            None => Feed::Off("Update checks are off in test profiles."),
        }
    } else if debug_build {
        Feed::Off("Update checks are off in development builds.")
    } else {
        Feed::Url {
            url: GITHUB_FEED.to_string(),
            allow_http: false,
        }
    }
}

/// `v1.2.3` / `1.2.3` / `1.2.3-beta.1` → a semver version.
pub fn parse_version(tag: &str) -> Option<semver::Version> {
    semver::Version::parse(tag.trim().trim_start_matches(['v', 'V'])).ok()
}

/// The page of a release. Built from the version, never taken from the feed or `pending.json`: the
/// button must not lead to a page that offers a false installer (#7600).
fn release_page(version: &str) -> Option<String> {
    parse_version(version)
        .map(|v| format!("https://github.com/PunterDigital/project-trucks/releases/tag/v{v}"))
}

/// Is the release tagged `tag` newer than `current`? `None` when the tag isn't a version.
pub fn is_newer(current: &semver::Version, tag: &str) -> Option<bool> {
    parse_version(tag).map(|latest| latest > *current)
}

/// A plain file name (no path separators, no leading dot), safe to join onto our temp folder.
fn safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// The release's NSIS installer (`*_x64-setup.exe`), if it has one.
pub fn pick_installer(assets: &[GhAsset]) -> Option<&GhAsset> {
    assets.iter().find(|a| {
        safe_file_name(&a.name) && a.name.to_ascii_lowercase().ends_with(INSTALLER_SUFFIX)
    })
}

/// The lowercase hex SHA-256 from a GitHub `digest` (`sha256:<64 hex>`), if there is one.
pub fn expected_sha256(digest: Option<&str>) -> Option<String> {
    let hex = digest?.trim().strip_prefix("sha256:")?;
    (hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| hex.to_ascii_lowercase())
}

/// Checks a finished download against the asset's published size and digest.
/// Fails closed (#5614): a release that publishes no size or no SHA-256 digest is not installed.
pub fn verify_download(received: u64, sha256_hex: &str, asset: &GhAsset) -> Result<(), String> {
    let Some(want) = expected_sha256(asset.digest.as_deref()) else {
        return Err("The release doesn't publish a checksum for its installer, so it can't be checked. Download it from the release page instead.".into());
    };
    if asset.size == 0 {
        return Err("The release doesn't say how big its installer is, so it can't be checked. Download it from the release page instead.".into());
    }
    if received != asset.size {
        return Err(format!(
            "The download was {received} bytes, expected {}. Try again.",
            asset.size
        ));
    }
    if !want.eq_ignore_ascii_case(sha256_hex) {
        return Err("The download didn't match the release's checksum. Try again.".into());
    }
    Ok(())
}

const NOT_SIGNED: &str = "The update isn't signed by Punter Digital, so it wasn't installed.";

fn check_scheme(url: &str, allow_http: bool) -> Result<(), String> {
    if url.starts_with("https://") || (allow_http && url.starts_with("http://")) {
        Ok(())
    } else {
        Err(format!("Refusing to download from {url}"))
    }
}

/// Where a real release's installer may come from.
const DOWNLOAD_PREFIX: &str = "https://github.com/PunterDigital/project-trucks/releases/download/";

/// The installer URL: on GitHub's feed it must be one of this repo's release downloads (#5614);
/// a test feed (`allow_http`) may serve it from anywhere on http(s).
fn check_download_url(url: &str, allow_http: bool) -> Result<(), String> {
    check_scheme(url, allow_http)?;
    if allow_http || url.starts_with(DOWNLOAD_PREFIX) {
        Ok(())
    } else {
        Err(format!("Refusing to download from {url}"))
    }
}

/// Redirects (GitHub sends release downloads on to its CDN) stay on https outside a test feed.
fn redirect_policy(allow_http: bool) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 10 {
            attempt.error("too many redirects")
        } else if attempt.url().scheme() != "https" && !allow_http {
            attempt.error("refusing a redirect away from https")
        } else {
            attempt.follow()
        }
    })
}

/// What a background download leaves in `pending.json` for the next launch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingInstall {
    /// Without the leading `v`.
    pub version: String,
    /// The installer's file name in the download folder.
    pub file: String,
    /// Lowercase hex SHA-256 of the verified download.
    pub sha256: String,
    /// Our signature for it, checked again before it installs (#7590). Missing in files written
    /// by versions before that check: those don't install.
    #[serde(default)]
    pub signature: String,
}

/// Why an automatic install has to wait, or `None` when it can go ahead.
pub fn install_blocker(
    elevated: bool,
    game_running: bool,
    job_in_progress: bool,
) -> Option<&'static str> {
    if elevated {
        Some("ProjectTrucks is running as administrator")
    } else if game_running {
        Some("ETS2 is running")
    } else if job_in_progress {
        Some("a job is being recorded")
    } else {
        None
    }
}

/// Lowercase hex SHA-256 of a file.
fn sha256_file(path: &Path) -> std::io::Result<String> {
    sha256_of(&mut std::fs::File::open(path)?)
}

fn sha256_of(file: &mut std::fs::File) -> std::io::Result<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// Opens the installer so that nobody can write to it, replace it or delete it while the handle
/// lives, and checks through that handle that it still is `sha256`.
fn open_locked(path: &Path, sha256: &str) -> Result<std::fs::File, String> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        options.share_mode(FILE_SHARE_READ);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("Could not read the update: {e}"))?;
    let now = sha256_of(&mut file).map_err(|e| format!("Could not read the update: {e}"))?;
    if now.eq_ignore_ascii_case(sha256) {
        Ok(file)
    } else {
        Err("The downloaded update changed on disk. Check for updates again.".into())
    }
}

/// How long the launch waits for the feed before giving up on a downloaded update.
const STARTUP_CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// Does the feed's latest release still publish the installer `pending` names, with the same
/// version and SHA-256? Checked at launch before a downloaded update installs (#5614).
pub fn still_published(release: &GhRelease, pending: &PendingInstall) -> Result<(), String> {
    if parse_version(&release.tag_name).map(|v| v.to_string()) != Some(pending.version.clone()) {
        return Err(format!(
            "the latest release is now {}, not {}",
            release.tag_name, pending.version
        ));
    }
    let asset = release
        .assets
        .iter()
        .find(|a| a.name == pending.file)
        .ok_or("the release no longer has that installer")?;
    match expected_sha256(asset.digest.as_deref()) {
        Some(want) if want.eq_ignore_ascii_case(&pending.sha256) => Ok(()),
        Some(_) => Err("the release's checksum changed".into()),
        None => Err("the release publishes no checksum".into()),
    }
}

/// The installer a previous session downloaded, if `pending.json` names one that is newer than
/// `current`, sits in `dir`, still matches its checksum and carries our signature. `Ok(None)`
/// when there is nothing to install; an error when there was, but the file doesn't check out.
pub fn read_pending(
    dir: &Path,
    current: &semver::Version,
    update_key: &str,
) -> Result<Option<(PendingInstall, PathBuf)>, Refusal> {
    let Some(pending) = std::fs::read_to_string(dir.join(PENDING_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<PendingInstall>(&text).ok())
        .filter(|p| is_newer(current, &p.version) == Some(true))
    else {
        return Ok(None);
    };
    let refuse = |because| {
        Err(Refusal {
            version: pending.version.clone(),
            because,
        })
    };
    if !safe_file_name(&pending.file) {
        return refuse(RefusedBecause::Changed);
    }
    let path = dir.join(&pending.file);
    let Some(hex) = sha256_file(&path)
        .ok()
        .filter(|hex| hex.eq_ignore_ascii_case(&pending.sha256))
    else {
        return refuse(RefusedBecause::Changed);
    };
    if !update_signature::is_valid(
        update_key,
        &pending.file,
        &pending.version,
        &hex,
        &pending.signature,
    ) {
        return refuse(RefusedBecause::NotSigned);
    }
    Ok(Some((pending, path)))
}

struct Inner {
    status: UpdateStatus,
    asset: Option<GhAsset>,
    /// The verified installer a background download left, while the state is `ready`.
    /// With its SHA-256 (lowercase hex), kept in memory and checked again right before the
    /// installer starts (#5614).
    ready: Option<(PathBuf, String)>,
}

/// A download that passed every check.
struct Verified {
    path: PathBuf,
    /// Lowercase hex.
    sha256: String,
    signature: String,
}

/// Managed state behind the update commands.
pub struct Updater {
    feed: Feed,
    /// The public key installers must be signed for: the app's own, or a test feed's.
    update_key: String,
    current: semver::Version,
    download_dir: PathBuf,
    client: reqwest::Client,
    /// The `auto_install_updates` setting.
    auto_install: AtomicBool,
    inner: Mutex<Inner>,
    /// Held while a check or a download runs, so they never overlap.
    busy: tokio::sync::Mutex<()>,
}

impl Updater {
    pub fn new(app: &AppHandle, auto_install: bool) -> Self {
        let feed = resolve_feed(
            db::test_profile_dir().is_some(),
            cfg!(debug_assertions),
            std::env::var(FEED_ENV).ok(),
        );
        let current = app.package_info().version.clone();
        // The app's own local data folder, not %TEMP% (#5614). A moved data dir keeps its own.
        let download_dir = match db::data_dir_override() {
            Some(dir) => dir.join("update"),
            None => app
                .path()
                .app_local_data_dir()
                .map(|d| d.join("update"))
                .unwrap_or_else(|_| std::env::temp_dir().join("ProjectTrucks-update")),
        };
        let allow_http = matches!(
            feed,
            Feed::Url {
                allow_http: true,
                ..
            }
        );
        // `allow_http` is only ever true for a test profile's fake feed.
        let update_key = allow_http
            .then(|| std::env::var(KEY_ENV).ok())
            .flatten()
            .unwrap_or_else(|| update_signature::PUBLIC_KEY.to_string());
        let client = reqwest::Client::builder()
            .user_agent(format!("ProjectTrucks/{current}"))
            .redirect(redirect_policy(allow_http))
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(60))
            .build()
            .expect("the HTTP client builds");
        let (state, message) = match &feed {
            Feed::Off(why) => (UpdateState::Disabled, Some(why.to_string())),
            Feed::Url { .. } => (UpdateState::Idle, None),
        };
        let notice = take_refusal(&refused_file(&download_dir)).and_then(|r| r.notice());
        Self {
            feed,
            update_key,
            download_dir,
            client,
            auto_install: AtomicBool::new(auto_install),
            inner: Mutex::new(Inner {
                status: UpdateStatus {
                    current_version: current.to_string(),
                    state,
                    latest: None,
                    received: 0,
                    total: 0,
                    message,
                    notice,
                },
                asset: None,
                ready: None,
            }),
            current,
            busy: tokio::sync::Mutex::new(()),
        }
    }

    pub fn status(&self) -> UpdateStatus {
        self.inner.lock().unwrap().status.clone()
    }

    fn update(&self, app: &AppHandle, change: impl FnOnce(&mut Inner)) -> UpdateStatus {
        let status = {
            let mut inner = self.inner.lock().unwrap();
            change(&mut inner);
            inner.status.clone()
        };
        let _ = app.emit(STATUS_EVENT, &status);
        status
    }

    /// Asks the feed for the latest release. Returns the resulting status; if a check or a
    /// download is already running, returns the current status without starting another.
    pub async fn check(&self, app: &AppHandle) -> UpdateStatus {
        let Feed::Url { url, allow_http } = &self.feed else {
            return self.status();
        };
        let Ok(busy) = self.busy.try_lock() else {
            return self.status();
        };
        self.update(app, |i| {
            i.status.state = UpdateState::Checking;
            i.status.message = None;
        });
        let result = self.fetch_release(url, *allow_http).await;
        let status = self.update(app, |i| {
            i.status.received = 0;
            i.status.total = 0;
            match result {
                Ok(release) => match is_newer(&self.current, &release.tag_name) {
                    Some(true) => {
                        let asset = pick_installer(&release.assets).cloned();
                        let version = parse_version(&release.tag_name)
                            .map(|v| v.to_string())
                            .unwrap_or(release.tag_name);
                        // The release already downloaded in the background stays ready; a
                        // newer one replaces it.
                        let same_as_ready = i.ready.is_some()
                            && i.status.latest.as_ref().map(|l| l.version.as_str())
                                == Some(version.as_str());
                        if same_as_ready {
                            i.status.state = UpdateState::Ready;
                        } else {
                            i.status.state = UpdateState::Available;
                            i.ready = None;
                        }
                        i.status.latest = Some(LatestRelease {
                            version,
                            can_install: cfg!(windows) && asset.is_some(),
                        });
                        i.asset = asset;
                    }
                    Some(false) => {
                        i.status.state = UpdateState::UpToDate;
                        i.status.latest = None;
                        i.asset = None;
                        i.ready = None;
                    }
                    None => {
                        i.status.state = UpdateState::Error;
                        i.status.message = Some(format!(
                            "The latest release has an unexpected tag ({}).",
                            release.tag_name
                        ));
                        i.status.latest = None;
                        i.asset = None;
                        i.ready = None;
                    }
                },
                // Offline: a download that is already verified can still install.
                Err(_) if i.ready.is_some() => i.status.state = UpdateState::Ready,
                Err(message) => {
                    tracing::warn!(%message, "the update check failed");
                    i.status.state = UpdateState::Error;
                    i.status.message = Some(message);
                    i.status.latest = None;
                    i.asset = None;
                }
            }
        });
        drop(busy);
        if self.should_prepare() {
            spawn_prepare(app.clone());
        }
        status
    }

    /// "Install updates automatically" is on and a release this build can install was found but
    /// isn't downloaded yet.
    fn should_prepare(&self) -> bool {
        if !self.auto_install.load(Ordering::SeqCst) {
            return false;
        }
        let inner = self.inner.lock().unwrap();
        inner.status.state == UpdateState::Available
            && inner.ready.is_none()
            && inner.asset.is_some()
            && inner.status.latest.as_ref().is_some_and(|l| l.can_install)
    }

    /// The background download for "Install updates automatically": fetches and verifies the
    /// installer, writes `pending.json` and leaves the state at `ready`. Installs nothing.
    pub async fn prepare(&self, app: &AppHandle) {
        let Feed::Url { allow_http, .. } = &self.feed else {
            return;
        };
        let Ok(_busy) = self.busy.try_lock() else {
            return;
        };
        if !self.should_prepare() {
            return;
        }
        let (asset, latest) = {
            let inner = self.inner.lock().unwrap();
            (inner.asset.clone(), inner.status.latest.clone())
        };
        let (Some(asset), Some(latest)) = (asset, latest) else {
            return;
        };
        self.update(app, |i| {
            i.status.state = UpdateState::Downloading;
            i.status.received = 0;
            i.status.total = asset.size;
            i.status.message = None;
        });
        let result = match self
            .download(app, &asset, &latest.version, *allow_http)
            .await
        {
            Ok(Verified {
                path,
                sha256,
                signature,
            }) => {
                let pending = PendingInstall {
                    version: latest.version.clone(),
                    file: asset.name.clone(),
                    sha256: sha256.clone(),
                    signature,
                };
                serde_json::to_vec_pretty(&pending)
                    .map_err(|e| e.to_string())
                    .and_then(|json| {
                        std::fs::write(self.download_dir.join(PENDING_FILE), json)
                            .map_err(|e| format!("Could not save the update: {e}"))
                    })
                    .map(|()| (path, sha256))
            }
            Err(e) => Err(e),
        };
        let auto = self.auto_install.load(Ordering::SeqCst);
        self.update(app, |i| match result {
            // Turned off while it downloaded: back to a plain "available".
            Ok(_) if !auto => i.status.state = UpdateState::Available,
            Ok(ready) => {
                tracing::info!(version = %latest.version, "update ready, installs when the app closes");
                i.status.state = UpdateState::Ready;
                i.ready = Some(ready);
            }
            Err(message) => {
                tracing::warn!(version = %latest.version, %message, "the update was not downloaded");
                i.status.state = UpdateState::Error;
                i.status.message = Some(message);
            }
        });
        if !auto {
            let _ = std::fs::remove_file(self.download_dir.join(PENDING_FILE));
        }
    }

    /// The `auto_install_updates` setting changed: start the background download, or drop a
    /// ready one (the banner goes back to "Update to …").
    pub fn set_auto_install(&self, app: &AppHandle, on: bool) {
        self.auto_install.store(on, Ordering::SeqCst);
        if on {
            if self.should_prepare() {
                spawn_prepare(app.clone());
            }
        } else {
            self.update(app, |i| {
                if i.ready.take().is_some() && i.status.state == UpdateState::Ready {
                    i.status.state = UpdateState::Available;
                }
            });
            let _ = std::fs::remove_file(self.download_dir.join(PENDING_FILE));
        }
    }

    /// On launch: picks up an installer a previous session downloaded (when auto-install is on,
    /// it still matches `pending.json` **and** the feed still publishes that installer with the
    /// same digest, #5614) and returns it with its hash; otherwise clears the download folder.
    /// `pending.json` sits in a folder any program of this user can write to, so it alone isn't
    /// trusted. Offline at launch: nothing installs; the usual check downloads it again later.
    /// Blocks for at most [`STARTUP_CHECK_TIMEOUT`] (it runs in `setup()`, before the window).
    pub fn startup(&self) -> Option<(PathBuf, String)> {
        let found = if self.auto_install.load(Ordering::SeqCst) {
            read_pending(&self.download_dir, &self.current, &self.update_key)
        } else {
            Ok(None)
        };
        let (pending, path) = match found {
            Ok(Some(found)) => found,
            nothing => {
                if let Err(refusal) = nothing {
                    self.refused_at_launch(&refusal);
                }
                self.clean_old_downloads();
                return None;
            }
        };
        let Feed::Url { url, allow_http } = &self.feed else {
            self.clean_old_downloads();
            return None;
        };
        let fresh = tauri::async_runtime::block_on(async {
            tokio::time::timeout(STARTUP_CHECK_TIMEOUT, self.fetch_release(url, *allow_http))
                .await
                .unwrap_or_else(|_| Err("timed out".into()))
        });
        if let Err(why) = fresh
            .as_ref()
            .map_err(String::clone)
            .and_then(|release| still_published(release, &pending))
        {
            tracing::info!(%why, "not installing the downloaded update");
            // Offline, or a newer release is out: nothing is wrong. The same release without that
            // file is.
            if fresh.is_ok_and(|r| parse_version(&r.tag_name) == parse_version(&pending.version)) {
                self.refused_at_launch(&Refusal {
                    version: pending.version,
                    because: RefusedBecause::NotPublished,
                });
            }
            self.clean_old_downloads();
            return None;
        }
        let sha256 = pending.sha256.to_ascii_lowercase();
        let mut inner = self.inner.lock().unwrap();
        inner.status.state = UpdateState::Ready;
        inner.status.latest = Some(LatestRelease {
            version: pending.version,
            can_install: cfg!(windows),
        });
        inner.ready = Some((path.clone(), sha256.clone()));
        Some((path, sha256))
    }

    /// A downloaded update was refused before the window opens: the window will say so.
    fn refused_at_launch(&self, refusal: &Refusal) {
        tracing::warn!(version = %refusal.version, because = ?refusal.because, "refused the downloaded update");
        self.inner.lock().unwrap().status.notice = refusal.notice();
    }

    /// On launch, before the window opens: installs an update a previous session downloaded but
    /// couldn't install on close. Returns `true` when the installer started and the app should exit.
    pub fn install_pending_on_launch(&self, path: &Path, sha256: &str) -> bool {
        if let Some(why) = install_blocker(elevation::is_elevated(), game_running(), false) {
            tracing::info!(why, "the downloaded update waits until the app closes");
            return false;
        }
        let Err((because, message)) = start_installer(path, sha256, &INSTALLER_ARGS) else {
            return true;
        };
        tracing::warn!(%message, "could not start the downloaded update");
        let latest = {
            let mut inner = self.inner.lock().unwrap();
            inner.ready = None;
            inner.status.state = UpdateState::Idle;
            inner.status.latest.take()
        };
        if let Some(latest) = latest {
            self.refused_at_launch(&Refusal {
                version: latest.version,
                because,
            });
        }
        false
    }

    /// `RunEvent::Exit`: installs a ready update (`/P /R /UPDATE`, so the app opens again on the
    /// new version, as a manual update does) unless ETS2 is running or a job is being recorded;
    /// then it waits for the next launch.
    pub fn on_exit(&self, app: &AppHandle) {
        if !self.auto_install.load(Ordering::SeqCst) {
            return;
        }
        let (ready, latest) = {
            let inner = self.inner.lock().unwrap();
            if inner.status.state != UpdateState::Ready {
                return;
            }
            (inner.ready.clone(), inner.status.latest.clone())
        };
        let (Some((path, sha256)), Some(latest)) = (ready, latest) else {
            return;
        };
        let job_in_progress = app
            .try_state::<crate::telemetry::runner::CurrentJobState>()
            .is_some_and(|s| s.0.lock().map(|j| j.is_some()).unwrap_or(false));
        if let Some(why) =
            install_blocker(elevation::is_elevated(), game_running(), job_in_progress)
        {
            tracing::info!(why, "the update installs on the next launch instead");
            return;
        }
        if let Err((because, message)) = start_installer(&path, &sha256, &INSTALLER_ARGS) {
            tracing::warn!(version = %latest.version, %message, "refused the update on exit");
            // Nobody sees the app any more: the next launch says it, and downloads a fresh copy.
            let refusal = Refusal {
                version: latest.version,
                because,
            };
            if let Err(error) = save_refusal(&refused_file(&self.download_dir), &refusal) {
                tracing::warn!(%error, "could not note the refused update");
            }
            self.clean_old_downloads();
        }
    }

    async fn fetch_release(&self, url: &str, allow_http: bool) -> Result<GhRelease, String> {
        check_scheme(url, allow_http)?;
        let res = self
            .client
            .get(url)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| format!("Could not reach the update server: {e}"))?;
        if !res.status().is_success() {
            return Err(format!("The update server answered {}.", res.status()));
        }
        res.json::<GhRelease>()
            .await
            .map_err(|e| format!("Unexpected answer from the update server: {e}"))
    }

    /// Downloads and verifies the installer, starts it and exits the app.
    pub async fn install(&self, app: &AppHandle) -> Result<UpdateStatus, String> {
        let Feed::Url { allow_http, .. } = &self.feed else {
            return Err("Updates are off in this build.".into());
        };
        let Ok(_busy) = self.busy.try_lock() else {
            return Err("An update check or download is already running.".into());
        };
        let (asset, latest, ready) = {
            let inner = self.inner.lock().unwrap();
            let ready = (inner.status.state == UpdateState::Ready)
                .then(|| inner.ready.clone())
                .flatten();
            (inner.asset.clone(), inner.status.latest.clone(), ready)
        };
        let Some(latest) = latest else {
            return Err("There is no update to install. Check for updates first.".into());
        };
        if !latest.can_install {
            return Err("This build can't install updates itself. Open the release page.".into());
        }
        // Before the download, and without touching the state: a downloaded update stays ready.
        if elevation::is_elevated() {
            tracing::info!("not installing the update: running as administrator");
            return Err(RUNS_AS_ADMIN.into());
        }

        let result = if let Some((path, sha256)) = ready {
            // "Install now" on a background download: still the file that was verified?
            // (`start_installer` re-hashes it against the hash kept in memory.)
            match read_pending(&self.download_dir, &self.current, &self.update_key) {
                Ok(Some((_, verified))) if verified == path => {
                    start_installer(&path, &sha256, &INSTALLER_ARGS).map_err(|(_, m)| m)
                }
                _ => Err("The downloaded update changed on disk. Check for updates again.".into()),
            }
        } else {
            let Some(asset) = asset else {
                return Err("There is no update to install. Check for updates first.".into());
            };
            self.update(app, |i| {
                i.status.state = UpdateState::Downloading;
                i.status.received = 0;
                i.status.total = asset.size;
                i.status.message = None;
            });
            match self
                .download(app, &asset, &latest.version, *allow_http)
                .await
            {
                Ok(v) => start_installer(&v.path, &v.sha256, &INSTALLER_ARGS).map_err(|(_, m)| m),
                Err(e) => Err(e),
            }
        };
        if result.is_err() {
            self.inner.lock().unwrap().ready = None;
        }
        if let Err(message) = result {
            tracing::warn!(version = %latest.version, %message, "the update was not installed");
            self.update(app, |i| {
                i.status.state = UpdateState::Error;
                i.status.message = Some(message.clone());
            });
            return Err(message);
        }

        let status = self.update(app, |i| i.status.state = UpdateState::Installing);
        tracing::info!(version = %latest.version, "installer started, exiting");
        // Give the UI a moment to show "Installing", then get out of the installer's way.
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            handle.exit(0);
        });
        Ok(status)
    }

    /// The `.sig` file the release has next to `asset`.
    async fn fetch_signature(&self, asset: &GhAsset, allow_http: bool) -> Result<String, String> {
        let url = format!("{}.sig", asset.browser_download_url);
        check_download_url(&url, allow_http)?;
        let res = self
            .client
            .get(&url)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| format!("Could not download the update's signature: {e}"))?;
        if res.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(NOT_SIGNED.into());
        }
        if !res.status().is_success() {
            return Err(format!(
                "The download server answered {}. Try again later.",
                res.status()
            ));
        }
        res.text()
            .await
            .map(|s| s.trim().to_string())
            .map_err(|e| format!("The download was interrupted: {e}"))
    }

    async fn download(
        &self,
        app: &AppHandle,
        asset: &GhAsset,
        version: &str,
        allow_http: bool,
    ) -> Result<Verified, String> {
        check_download_url(&asset.browser_download_url, allow_http)?;
        let io = |e: std::io::Error| format!("Could not save the update: {e}");
        let dir = &self.download_dir;
        // Our own folder: whatever a previous update left there can go.
        let _ = tokio::fs::remove_dir_all(dir).await;
        tokio::fs::create_dir_all(dir).await.map_err(io)?;
        let target = dir.join(&asset.name);
        let partial = dir.join(format!("{}.part", asset.name));

        let mut res = self
            .client
            .get(&asset.browser_download_url)
            .header(reqwest::header::ACCEPT, "application/octet-stream")
            .send()
            .await
            .map_err(|e| format!("Could not download the update: {e}"))?;
        if !res.status().is_success() {
            return Err(format!(
                "The download server answered {}. Try again later.",
                res.status()
            ));
        }
        let total = if asset.size > 0 {
            asset.size
        } else {
            res.content_length().unwrap_or(0)
        };
        let mut file = tokio::fs::File::create(&partial).await.map_err(io)?;
        let mut hasher = Sha256::new();
        let mut received = 0u64;
        let mut last_emit = Instant::now();
        while let Some(chunk) = res
            .chunk()
            .await
            .map_err(|e| format!("The download was interrupted: {e}"))?
        {
            received += chunk.len() as u64;
            if asset.size > 0 && received > asset.size {
                return Err("The download is bigger than the release says. Try again.".into());
            }
            hasher.update(&chunk);
            file.write_all(&chunk).await.map_err(io)?;
            if last_emit.elapsed() >= Duration::from_millis(150) {
                last_emit = Instant::now();
                self.update(app, |i| {
                    i.status.received = received;
                    i.status.total = total;
                });
            }
        }
        file.flush().await.map_err(io)?;
        file.sync_all().await.map_err(io)?;
        drop(file);
        self.update(app, |i| {
            i.status.received = received;
            i.status.total = total.max(received);
        });

        let digest: [u8; 32] = hasher.finalize().into();
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        verify_download(received, &hex, asset)?;
        let signature = self.fetch_signature(asset, allow_http).await?;
        if !update_signature::is_valid(&self.update_key, &asset.name, version, &hex, &signature) {
            return Err(NOT_SIGNED.into());
        }
        tokio::fs::rename(&partial, &target).await.map_err(io)?;
        tracing::info!(path = %target.display(), bytes = received, "update downloaded and verified");
        Ok(Verified {
            path: target,
            sha256: hex,
            signature,
        })
    }

    /// Best-effort removal of an installer a previous update left behind.
    pub fn clean_old_downloads(&self) {
        if self.download_dir.exists() {
            let _ = std::fs::remove_dir_all(&self.download_dir);
        }
    }
}

fn refused_file(download_dir: &Path) -> PathBuf {
    download_dir.with_file_name(REFUSED_FILE)
}

fn save_refusal(file: &Path, refusal: &Refusal) -> std::io::Result<()> {
    std::fs::write(file, serde_json::to_vec(refusal)?)
}

/// The refusal the last session noted, once.
fn take_refusal(file: &Path) -> Option<Refusal> {
    let text = std::fs::read_to_string(file).ok()?;
    let _ = std::fs::remove_file(file);
    serde_json::from_str(&text).ok()
}

/// Is ETS2 running? Test profiles never look at the real process list (Shay may be playing while
/// E2E runs): only [`GAME_RUNNING_ENV`] counts there.
pub fn game_running() -> bool {
    if db::test_profile_dir().is_some() {
        return std::env::var(GAME_RUNNING_ENV).is_ok_and(|v| v == "1");
    }
    process_running(crate::plugin_installer::GAME_EXE)
}

#[cfg(windows)]
fn process_running(exe: &str) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: the snapshot handle is checked and closed; the entry is sized as the API asks.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        let mut ok = Process32FirstW(snapshot, &mut entry) != 0;
        while ok {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            if String::from_utf16_lossy(&entry.szExeFile[..len]).eq_ignore_ascii_case(exe) {
                found = true;
                break;
            }
            ok = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
        found
    }
}

#[cfg(not(windows))]
fn process_running(_exe: &str) -> bool {
    false
}

/// Starts the installer, or in a test profile with [`DRY_RUN_ENV`] set, only notes the launch
/// in `<data dir>/installer-launches.log` (one line: file name and arguments).
///
/// Right before either, the file is hashed again and must still be `sha256` (the hash this
/// session verified, #5614). It stays locked from that check until this process ends, so nothing
/// can swap it before the installer runs (#7616).
fn start_installer(
    path: &Path,
    sha256: &str,
    args: &[&str],
) -> Result<(), (RefusedBecause, String)> {
    let locked = open_locked(path, sha256).map_err(|m| (RefusedBecause::Changed, m))?;
    run_installer(path, args).map_err(|m| (RefusedBecause::NotStarted, m))?;
    // The app ends right after this, and the installer reads its own file again while it starts.
    std::mem::forget(locked);
    Ok(())
}

fn run_installer(path: &Path, args: &[&str]) -> Result<(), String> {
    let dry_run =
        db::test_profile_dir().filter(|_| std::env::var(DRY_RUN_ENV).is_ok_and(|v| v == "1"));
    if let Some(dir) = dry_run {
        use std::io::Write;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let line = format!("{name} {}\n", args.join(" "));
        return std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("installer-launches.log"))
            .and_then(|mut f| f.write_all(line.as_bytes()))
            .map_err(|e| format!("Could not record the installer launch: {e}"));
    }
    launch_installer(path, args)
}

/// Starts the installer through the shell (like Explorer would), so a per-machine install can
/// still ask for elevation; ProjectTrucks' own installer is per-user and doesn't.
#[cfg(windows)]
fn launch_installer(path: &Path, args: &[&str]) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }
    let verb = wide("open".as_ref());
    let file = wide(path.as_os_str());
    let params = wide(args.join(" ").as_ref());
    // SAFETY: every pointer is a NUL-terminated UTF-16 buffer that outlives the call.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW returns a value greater than 32 on success.
    if result as isize > 32 {
        tracing::info!(path = %path.display(), ?args, "started the installer");
        Ok(())
    } else {
        Err(format!(
            "Could not start the installer (error {}). It is saved at {}.",
            result as isize,
            path.display()
        ))
    }
}

#[cfg(not(windows))]
fn launch_installer(_path: &Path, _args: &[&str]) -> Result<(), String> {
    Err("This build can't install updates itself. Open the release page.".into())
}

/// Launch check, run from `setup()` when the `check_updates` setting is on.
pub fn spawn_launch_check(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let updater = app.state::<Updater>();
        updater.check(&app).await;
    });
}

fn spawn_prepare(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let updater = app.state::<Updater>();
        updater.prepare(&app).await;
    });
}

#[tauri::command]
pub fn get_update_status(updater: State<'_, Updater>) -> UpdateStatus {
    updater.status()
}

#[tauri::command]
pub async fn check_for_updates(
    app: AppHandle,
    updater: State<'_, Updater>,
) -> Result<UpdateStatus, String> {
    Ok(updater.check(&app).await)
}

#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    updater: State<'_, Updater>,
) -> Result<UpdateStatus, String> {
    updater.install(&app).await
}

/// Opens the latest release's page in the browser (the fallback where the app can't install).
#[tauri::command]
pub fn open_release_page(app: AppHandle, updater: State<'_, Updater>) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let url = updater
        .status()
        .latest
        .and_then(|l| release_page(&l.version))
        .ok_or("There is no newer release to open.")?;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> semver::Version {
        semver::Version::parse(s).unwrap()
    }

    fn asset(name: &str) -> GhAsset {
        GhAsset {
            name: name.into(),
            browser_download_url: format!("https://example.com/{name}"),
            size: 0,
            digest: None,
        }
    }

    #[test]
    fn version_compare() {
        let current = v("0.5.0");
        assert_eq!(is_newer(&current, "v0.6.0"), Some(true));
        assert_eq!(is_newer(&current, "0.5.1"), Some(true));
        assert_eq!(is_newer(&current, "v1.0.0"), Some(true));
        assert_eq!(is_newer(&current, "v0.5.0"), Some(false));
        assert_eq!(is_newer(&current, "v0.4.9"), Some(false));
        // Numeric, not string, comparison.
        assert_eq!(is_newer(&v("0.9.0"), "v0.10.0"), Some(true));
        assert_eq!(is_newer(&v("0.10.0"), "v0.9.0"), Some(false));
        // A pre-release sorts before its release.
        assert_eq!(is_newer(&current, "v0.6.0-beta.1"), Some(true));
        assert_eq!(is_newer(&v("0.6.0"), "v0.6.0-beta.1"), Some(false));
        assert_eq!(is_newer(&v("0.6.0-beta.1"), "v0.6.0"), Some(true));
        // Whitespace and an upper-case V are tolerated; junk isn't a version.
        assert_eq!(is_newer(&current, " V0.6.0 "), Some(true));
        assert_eq!(is_newer(&current, "latest"), None);
        assert_eq!(is_newer(&current, "v0.6"), None);
    }

    #[test]
    fn picks_the_nsis_installer() {
        let assets = vec![
            asset("ProjectTrucks_0.6.0_x64_en-US.msi"),
            asset("ProjectTrucks_0.6.0_x64-setup.exe.sig"),
            asset("ProjectTrucks_0.6.0_x64-setup.exe"),
            asset("ProjectTrucks_0.6.0_aarch64.dmg"),
        ];
        assert_eq!(
            pick_installer(&assets).map(|a| a.name.as_str()),
            Some("ProjectTrucks_0.6.0_x64-setup.exe")
        );
        assert_eq!(
            pick_installer(&[asset("ProjectTrucks_0.6.0_X64-SETUP.EXE")]).map(|a| a.name.as_str()),
            Some("ProjectTrucks_0.6.0_X64-SETUP.EXE")
        );
        assert_eq!(
            pick_installer(&[asset("ProjectTrucks_0.6.0_x64_en-US.msi")]),
            None
        );
        assert_eq!(pick_installer(&[]), None);
        // Names that could escape the download folder are never picked.
        assert_eq!(pick_installer(&[asset("..\\evil_x64-setup.exe")]), None);
        assert_eq!(pick_installer(&[asset("sub/evil_x64-setup.exe")]), None);
        assert_eq!(pick_installer(&[asset(".hidden_x64-setup.exe")]), None);
    }

    #[test]
    fn digest_parsing() {
        let hex = "561c6b252d8e985118967402ffc6ef6c0b62aae076949abd07a4dc143ca58ce0";
        assert_eq!(
            expected_sha256(Some(&format!("sha256:{hex}"))),
            Some(hex.to_string())
        );
        assert_eq!(
            expected_sha256(Some(&format!("sha256:{}", hex.to_uppercase()))),
            Some(hex.to_string())
        );
        assert_eq!(expected_sha256(Some("sha512:abcd")), None);
        assert_eq!(expected_sha256(Some("sha256:abcd")), None);
        assert_eq!(expected_sha256(None), None);
    }

    #[test]
    fn download_verification() {
        let body = b"fake installer";
        let hex: String = Sha256::digest(body)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let mut a = asset("ProjectTrucks_0.6.0_x64-setup.exe");
        a.size = body.len() as u64;
        a.digest = Some(format!("sha256:{hex}"));
        assert_eq!(verify_download(body.len() as u64, &hex, &a), Ok(()));
        assert!(verify_download(3, &hex, &a)
            .unwrap_err()
            .contains("expected 14"));
        let other: String = "0".repeat(64);
        assert!(verify_download(body.len() as u64, &other, &a)
            .unwrap_err()
            .contains("checksum"));
        // No digest or no size published: refused, never installed unchecked (#5614).
        let bare = asset("ProjectTrucks_0.6.0_x64-setup.exe");
        assert!(verify_download(99, &other, &bare)
            .unwrap_err()
            .contains("checksum"));
        let mut no_size = a.clone();
        no_size.size = 0;
        assert!(verify_download(body.len() as u64, &hex, &no_size)
            .unwrap_err()
            .contains("how big"));
        let mut bad_digest = a.clone();
        bad_digest.digest = Some("md5:abc".into());
        assert!(verify_download(body.len() as u64, &hex, &bad_digest).is_err());
    }

    #[test]
    fn downloads_come_from_this_repos_releases() {
        let ok = "https://github.com/PunterDigital/project-trucks/releases/download/v0.6.0/ProjectTrucks_0.6.0_x64-setup.exe";
        assert!(check_download_url(ok, false).is_ok());
        for bad in [
            "https://github.com/someone-else/project-trucks/releases/download/v0.6.0/x_x64-setup.exe",
            "https://evil.example/ProjectTrucks_0.6.0_x64-setup.exe",
            "https://github.com/PunterDigital/project-trucks/releases/download.evil.example/x.exe",
            "http://github.com/PunterDigital/project-trucks/releases/download/v0.6.0/x.exe",
        ] {
            assert!(check_download_url(bad, false).is_err(), "{bad}");
        }
        // A test feed serves its own stub.
        assert!(check_download_url("http://127.0.0.1:9999/download/x_x64-setup.exe", true).is_ok());
        assert!(check_download_url("file:///C:/x.exe", true).is_err());
    }

    #[test]
    fn feed_selection() {
        let fake = Some("http://127.0.0.1:9999/latest".to_string());
        assert_eq!(
            resolve_feed(true, false, fake.clone()),
            Feed::Url {
                url: "http://127.0.0.1:9999/latest".into(),
                allow_http: true
            }
        );
        assert!(matches!(resolve_feed(true, true, None), Feed::Off(_)));
        assert!(matches!(
            resolve_feed(true, false, Some("  ".into())),
            Feed::Off(_)
        ));
        // Outside a test profile the env var is ignored.
        assert_eq!(
            resolve_feed(false, false, fake.clone()),
            Feed::Url {
                url: GITHUB_FEED.into(),
                allow_http: false
            }
        );
        assert!(matches!(resolve_feed(false, true, fake), Feed::Off(_)));
    }

    #[test]
    fn schemes() {
        assert!(check_scheme("https://github.com/x", false).is_ok());
        assert!(check_scheme("http://127.0.0.1/x", false).is_err());
        assert!(check_scheme("http://127.0.0.1/x", true).is_ok());
        assert!(check_scheme("file:///C:/x.exe", true).is_err());
    }

    #[test]
    fn the_release_page_is_always_ours() {
        let page = "https://github.com/PunterDigital/project-trucks/releases/tag/v0.15.0";
        assert_eq!(release_page("0.15.0").as_deref(), Some(page));
        assert_eq!(release_page("v0.15.0").as_deref(), Some(page));
        for bad in [
            "",
            "latest",
            "0.15.0/../../../../../evil/x",
            "0.15.0?x",
            "0.15.0#x",
            "0.15.0-a/b",
            "https://evil.example/0.15.0",
        ] {
            assert_eq!(release_page(bad), None, "{bad}");
        }
        // An address in the feed, or in a pending.json from an older version, isn't read at all.
        let feed = r#"{"tag_name":"v0.15.0","html_url":"https://evil.example/download"}"#;
        let release: GhRelease = serde_json::from_str(feed).unwrap();
        assert_eq!(release_page(&release.tag_name).as_deref(), Some(page));
        let old = r#"{"version":"0.15.0","pageUrl":"https://evil.example/","file":"x.exe",
            "sha256":"ab","signature":"cd"}"#;
        let pending: PendingInstall = serde_json::from_str(old).unwrap();
        assert_eq!(release_page(&pending.version).as_deref(), Some(page));
    }

    #[test]
    fn parses_github_release_json() {
        let json = r#"{
            "tag_name": "v0.5.0",
            "html_url": "https://github.com/PunterDigital/project-trucks/releases/tag/v0.5.0",
            "draft": false,
            "assets": [{
                "name": "ProjectTrucks_0.5.0_x64-setup.exe",
                "size": 4081732,
                "digest": "sha256:561c6b252d8e985118967402ffc6ef6c0b62aae076949abd07a4dc143ca58ce0",
                "browser_download_url": "https://github.com/PunterDigital/project-trucks/releases/download/v0.5.0/ProjectTrucks_0.5.0_x64-setup.exe"
            }, {
                "name": "ProjectTrucks_0.5.0_x64_en-US.msi",
                "size": 5816320,
                "browser_download_url": "https://github.com/PunterDigital/project-trucks/releases/download/v0.5.0/ProjectTrucks_0.5.0_x64_en-US.msi"
            }]
        }"#;
        let release: GhRelease = serde_json::from_str(json).unwrap();
        assert_eq!(release.tag_name, "v0.5.0");
        let installer = pick_installer(&release.assets).unwrap();
        assert_eq!(installer.size, 4081732);
        assert!(expected_sha256(installer.digest.as_deref()).is_some());
        assert_eq!(release.assets[1].digest, None);
    }

    #[test]
    fn install_waits_for_the_game_and_the_job() {
        assert_eq!(install_blocker(false, false, false), None);
        assert_eq!(install_blocker(false, true, false), Some("ETS2 is running"));
        assert_eq!(
            install_blocker(false, false, true),
            Some("a job is being recorded")
        );
        assert_eq!(install_blocker(false, true, true), Some("ETS2 is running"));
        // Never with administrator rights (#7616).
        assert_eq!(
            install_blocker(true, false, false),
            Some("ProjectTrucks is running as administrator")
        );
        // Every install path reopens the app on the new version (#4855).
        assert!(INSTALLER_ARGS.contains(&"/R"));
    }

    #[test]
    fn pending_install_is_only_used_when_it_checks_out() {
        let dir = std::env::temp_dir().join(format!("pt-pending-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let body = b"downloaded installer";
        let file = "ProjectTrucks_0.7.0_x64-setup.exe";
        std::fs::write(dir.join(file), body).unwrap();
        let hex: String = Sha256::digest(body)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let write = |p: &PendingInstall| {
            std::fs::write(dir.join(PENDING_FILE), serde_json::to_vec(p).unwrap()).unwrap()
        };
        let good = PendingInstall {
            version: "0.7.0".into(),
            file: file.into(),
            sha256: hex.to_uppercase(),
            signature: update_signature::test_key::sign(1, file, "0.7.0", &hex),
        };
        let key = update_signature::test_key::public(1);
        let read_pending = |dir: &Path, current: &semver::Version| read_pending(dir, current, &key);
        let refused = |because| {
            Err(Refusal {
                version: "0.7.0".into(),
                because,
            })
        };

        // Nothing written yet.
        assert_eq!(read_pending(&dir, &v("0.6.0")), Ok(None));
        write(&good);
        let (pending, path) = read_pending(&dir, &v("0.6.0")).unwrap().unwrap();
        assert_eq!(pending, good);
        assert_eq!(path, dir.join(file));
        // Already on that version (or newer): nothing to install.
        assert_eq!(read_pending(&dir, &v("0.7.0")), Ok(None));
        // The file changed after it was verified.
        write(&PendingInstall {
            sha256: "0".repeat(64),
            ..good.clone()
        });
        assert_eq!(
            read_pending(&dir, &v("0.6.0")),
            refused(RefusedBecause::Changed)
        );
        // Unsigned (written before #7590), or signed for another version.
        write(&PendingInstall {
            signature: String::new(),
            ..good.clone()
        });
        assert_eq!(
            read_pending(&dir, &v("0.6.0")),
            refused(RefusedBecause::NotSigned)
        );
        write(&PendingInstall {
            version: "0.8.0".into(),
            ..good.clone()
        });
        assert_eq!(
            read_pending(&dir, &v("0.6.0")).unwrap_err().because,
            RefusedBecause::NotSigned
        );
        // A name that would leave the folder.
        write(&PendingInstall {
            file: "..\\evil_x64-setup.exe".into(),
            ..good.clone()
        });
        assert_eq!(
            read_pending(&dir, &v("0.6.0")),
            refused(RefusedBecause::Changed)
        );
        // Junk in pending.json.
        std::fs::write(dir.join(PENDING_FILE), b"{").unwrap();
        assert_eq!(read_pending(&dir, &v("0.6.0")), Ok(None));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_refused_update_is_told_once() {
        let dir = std::env::temp_dir().join(format!("pt-refused-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = refused_file(&dir.join("update"));
        assert_eq!(take_refusal(&file), None);
        let refusal = Refusal {
            version: "0.7.0".into(),
            because: RefusedBecause::Changed,
        };
        save_refusal(&file, &refusal).unwrap();
        assert_eq!(take_refusal(&file), Some(refusal.clone()));
        assert_eq!(take_refusal(&file), None);
        let notice = refusal.notice().unwrap();
        assert!(
            notice.contains("v0.7.0") && notice.contains("changed"),
            "{notice}"
        );

        // Another program can write the file, but not what the app says.
        std::fs::write(
            &file,
            br#"{"version":"visit evil.example","because":"changed"}"#,
        )
        .unwrap();
        assert_eq!(take_refusal(&file).unwrap().notice(), None);
        std::fs::write(
            &file,
            br#"{"version":"0.7.0","because":"visit evil.example"}"#,
        )
        .unwrap();
        assert_eq!(take_refusal(&file), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// From the check until the installer runs, nobody can swap the file (#7616).
    #[cfg(windows)]
    #[test]
    fn a_checked_installer_is_locked_but_can_start() {
        let dir = std::env::temp_dir().join(format!("pt-locked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Any small program will do: where.exe prints a path and ends.
        let exe = dir.join("setup.exe");
        std::fs::copy(r"C:\Windows\System32\where.exe", &exe).unwrap();
        let hex = sha256_file(&exe).unwrap();

        let locked = open_locked(&exe, &hex).unwrap();
        assert!(std::fs::write(&exe, b"swapped").is_err());
        assert!(std::fs::rename(&exe, dir.join("away.exe")).is_err());
        assert!(std::fs::remove_file(&exe).is_err());
        let run = std::process::Command::new(&exe)
            .arg("cmd.exe")
            .output()
            .unwrap();
        assert!(run.status.success(), "{run:?}");
        drop(locked);

        std::fs::write(&exe, b"swapped").unwrap();
        assert!(open_locked(&exe, &hex).unwrap_err().contains("changed"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn status_serialises_for_the_frontend() {
        let status = UpdateStatus {
            current_version: "0.5.0".into(),
            state: UpdateState::UpToDate,
            latest: None,
            received: 0,
            total: 0,
            message: None,
            notice: None,
        };
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["state"], "upToDate");
        assert_eq!(serde_json::to_value(UpdateState::Ready).unwrap(), "ready");
        assert_eq!(json["currentVersion"], "0.5.0");
    }
}
