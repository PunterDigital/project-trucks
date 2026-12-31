//! Where the Hub token lives: Windows Credential Manager for a real install, also when its data
//! folder is moved (#7608), and a file in the data folder for test profiles, so tests never
//! touch the user's credentials.

use std::path::{Path, PathBuf};

/// Credential Manager entry name ("Windows Credentials" → "Generic Credentials").
#[cfg(any(windows, test))]
const CREDENTIAL_TARGET: &str = "ProjectTrucks/hub-token";
/// The token file's name, in a test profile's data folder and on other platforms.
const TOKEN_FILE: &str = "hub-token";

#[derive(Debug, Clone)]
pub enum TokenStore {
    #[cfg(windows)]
    Credential {
        target: String,
        /// Up to 0.14 a moved data folder kept the token in this plain text file.
        old_file: Option<PathBuf>,
    },
    File(PathBuf),
}

/// The credential's name. Each moved data folder has its own link, so its name has a hash of
/// the folder (Windows paths ignore case).
#[cfg(any(windows, test))]
fn credential_target(moved_dir: Option<&Path>) -> String {
    use sha2::{Digest, Sha256};

    let Some(dir) = moved_dir else {
        return CREDENTIAL_TARGET.to_string();
    };
    let full = std::fs::canonicalize(dir)
        .or_else(|_| std::path::absolute(dir))
        .unwrap_or_else(|_| dir.to_path_buf());
    let name = full.to_string_lossy().to_lowercase();
    let hash = Sha256::digest(name.trim_end_matches(['\\', '/']).as_bytes());
    let id: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("{CREDENTIAL_TARGET}/{id}")
}

fn non_empty(token: String) -> Option<String> {
    let token = token.trim().to_string();
    (!token.is_empty()).then_some(token)
}

fn read_file(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().and_then(non_empty)
}

/// A file that is already gone counts as deleted.
fn delete_file(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!(
            "couldn't delete the saved Hub login {} ({e})",
            path.display()
        )),
        _ => Ok(()),
    }
}

/// Moves a token file into the safe store. The file is only deleted once the token can be read
/// back; until then it stays and its token is still used, so nobody has to link again.
#[cfg(any(windows, test))]
fn adopt_file(
    path: &Path,
    write: impl FnOnce(&str) -> Result<(), String>,
    read: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let token = read_file(path)?;
    let moved = write(&token).and_then(|()| {
        if read().as_deref() == Some(token.as_str()) {
            delete_file(path)
        } else {
            Err("the saved token couldn't be read back".to_string())
        }
    });
    match moved {
        Ok(()) => tracing::info!("moved the Hub token file into Windows Credential Manager"),
        Err(e) => tracing::warn!(error = %e, "the Hub token file is still there"),
    }
    Some(token)
}

impl TokenStore {
    /// `test_dir` is the test profile's data folder, if this is one; `moved_dir` is the data
    /// folder when it was moved; `fallback_dir` is used on platforms without Credential Manager.
    pub fn new(
        test_dir: Option<PathBuf>,
        moved_dir: Option<PathBuf>,
        fallback_dir: PathBuf,
    ) -> Self {
        if let Some(dir) = test_dir {
            return TokenStore::File(dir.join(TOKEN_FILE));
        }
        #[cfg(windows)]
        {
            let _ = fallback_dir;
            TokenStore::Credential {
                target: credential_target(moved_dir.as_deref()),
                old_file: moved_dir.map(|dir| dir.join(TOKEN_FILE)),
            }
        }
        #[cfg(not(windows))]
        TokenStore::File(moved_dir.unwrap_or(fallback_dir).join(TOKEN_FILE))
    }

    /// The saved token. A token file from an older version moves into Credential Manager first.
    /// It wins over the credential: the app deletes the file with every save, so one that is
    /// there was written last.
    pub fn get(&self) -> Option<String> {
        match self {
            #[cfg(windows)]
            TokenStore::Credential { target, old_file } => {
                let read = || credential::read(target).and_then(non_empty);
                old_file
                    .as_deref()
                    .and_then(|file| adopt_file(file, |t| credential::write(target, t), read))
                    .or_else(read)
            }
            TokenStore::File(path) => read_file(path),
        }
    }

    pub fn set(&self, token: &str) -> Result<(), String> {
        match self {
            #[cfg(windows)]
            TokenStore::Credential { target, old_file } => {
                credential::write(target, token)?;
                old_file.as_deref().map_or(Ok(()), delete_file)
            }
            TokenStore::File(path) => std::fs::write(path, token).map_err(|e| e.to_string()),
        }
    }

    /// An error means the token is still on this PC.
    pub fn delete(&self) -> Result<(), String> {
        match self {
            #[cfg(windows)]
            TokenStore::Credential { target, old_file } => {
                let file = old_file.as_deref().map_or(Ok(()), delete_file);
                credential::delete(target).and(file)
            }
            TokenStore::File(path) => delete_file(path),
        }
    }
}

#[cfg(windows)]
mod credential {
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, FILETIME};
    use windows_sys::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
        CRED_TYPE_GENERIC,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn write(target: &str, secret: &str) -> Result<(), String> {
        let mut target_w = wide(target);
        let mut user_w = wide("ProjectTrucks");
        let mut blob = secret.as_bytes().to_vec();
        let credential = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target_w.as_mut_ptr(),
            Comment: null_mut(),
            LastWritten: FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: null_mut(),
            TargetAlias: null_mut(),
            UserName: user_w.as_mut_ptr(),
        };
        // SAFETY: every pointer in `credential` points into a buffer that outlives the call.
        let ok = unsafe { CredWriteW(&credential, 0) };
        if ok == 0 {
            Err(format!(
                "couldn't save the Hub token in Windows Credential Manager ({})",
                std::io::Error::last_os_error()
            ))
        } else {
            Ok(())
        }
    }

    pub fn read(target: &str) -> Option<String> {
        let target_w = wide(target);
        let mut found: *mut CREDENTIALW = null_mut();
        // SAFETY: `target_w` is NUL-terminated; on success Windows allocates `found`, freed below.
        let ok = unsafe { CredReadW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) };
        if ok == 0 || found.is_null() {
            return None;
        }
        // SAFETY: `found` is a valid CREDENTIALW from CredReadW; the blob is `CredentialBlobSize`
        // bytes long. Copied out before CredFree.
        let secret = unsafe {
            let c = &*found;
            let bytes = if c.CredentialBlob.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
            };
            CredFree(found as *const _);
            bytes
        };
        String::from_utf8(secret).ok()
    }

    /// An entry that isn't there counts as deleted.
    pub fn delete(target: &str) -> Result<(), String> {
        let target_w = wide(target);
        // SAFETY: `target_w` is NUL-terminated.
        let ok = unsafe { CredDeleteW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok != 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
            return Ok(());
        }
        Err(format!(
            "couldn't delete \"{target}\" from Windows Credential Manager ({error})"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pt-hub-token-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn file_store_round_trip() {
        let dir = temp_dir();
        let store = TokenStore::new(Some(dir.clone()), Some(dir.clone()), dir.clone());
        assert!(matches!(store, TokenStore::File(_)), "a test profile");
        assert_eq!(store.get(), None);
        store.set("1|abc").unwrap();
        assert_eq!(store.get().as_deref(), Some("1|abc"));
        store.delete().unwrap();
        assert_eq!(store.get(), None);
        store.delete().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_token_that_cant_be_deleted_is_an_error() {
        let dir = temp_dir();
        // A folder with that name can't be removed as a file.
        std::fs::create_dir(dir.join(TOKEN_FILE)).unwrap();
        let store = TokenStore::File(dir.join(TOKEN_FILE));
        assert!(store.delete().is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn each_moved_folder_has_its_own_credential() {
        let (a, b) = (temp_dir(), temp_dir());
        assert_eq!(credential_target(None), CREDENTIAL_TARGET);
        let target = credential_target(Some(&a));
        assert!(target.starts_with("ProjectTrucks/hub-token/"));
        assert_eq!(target, credential_target(Some(&a.join(""))));
        assert_eq!(
            target,
            credential_target(Some(&a.join("..").join(a.file_name().unwrap())))
        );
        assert_ne!(target, credential_target(Some(&b)));
        std::fs::remove_dir_all(a).unwrap();
        std::fs::remove_dir_all(b).unwrap();
    }

    #[test]
    fn a_token_file_is_only_deleted_once_its_token_is_safe() {
        let dir = temp_dir();
        let file = dir.join(TOKEN_FILE);
        let saved = std::cell::RefCell::new(None::<String>);
        let write = |t: &str| {
            *saved.borrow_mut() = Some(t.to_string());
            Ok(())
        };
        assert_eq!(adopt_file(&file, write, || None), None, "no file");
        assert_eq!(*saved.borrow(), None);

        std::fs::write(&file, "1|abc\n").unwrap();
        // Saving fails, or something else is read back: the file stays and is still used.
        let refused = adopt_file(&file, |_| Err("no".into()), || None);
        assert_eq!(refused.as_deref(), Some("1|abc"));
        assert!(file.exists());
        let lost = adopt_file(&file, |_| Ok(()), || Some("other".into()));
        assert_eq!(lost.as_deref(), Some("1|abc"));
        assert!(file.exists());

        let moved = adopt_file(&file, write, || saved.borrow().clone());
        assert_eq!(moved.as_deref(), Some("1|abc"));
        assert_eq!(saved.borrow().as_deref(), Some("1|abc"));
        assert!(!file.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The real Credential Manager, with an entry of its own (named after a new temp folder)
    /// that is removed again.
    #[cfg(windows)]
    #[test]
    fn a_moved_folder_uses_credential_manager() {
        struct Cleanup(TokenStore, PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = self.0.delete();
                let _ = std::fs::remove_dir_all(&self.1);
            }
        }
        let dir = temp_dir();
        let store = TokenStore::new(None, Some(dir.clone()), dir.clone());
        let _cleanup = Cleanup(store.clone(), dir.clone());
        let file = dir.join(TOKEN_FILE);

        assert_eq!(store.get(), None);
        std::fs::write(&file, "1|old").unwrap();
        assert_eq!(store.get().as_deref(), Some("1|old"));
        assert!(!file.exists(), "moved");
        assert_eq!(store.get().as_deref(), Some("1|old"), "from the credential");

        std::fs::write(&file, "1|older").unwrap();
        store.set("2|new").unwrap();
        assert!(!file.exists(), "a new link replaces the file too");
        assert_eq!(store.get().as_deref(), Some("2|new"));

        store.delete().unwrap();
        assert_eq!(store.get(), None);
        store.delete().expect("nothing left to delete is fine");
    }
}
