//! Our own signature on every release file (#7590). The key lives in Shay's Infisical and never on
//! GitHub, so someone who can change a GitHub release still can't get an installer past this check.
//! `scripts/sign-update.mjs` signs in the Release workflow and builds the same text.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use ed25519_dalek::{Signature, VerifyingKey};

/// The signing key's public half (SPKI, DER, Base64). From: `node scripts/sign-update.mjs public-key`.
pub const PUBLIC_KEY: &str = include_str!("../update-key.pub");

/// What comes before the 32 key bytes in an Ed25519 SPKI document.
const SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

/// Name and version are part of what is signed, so an old installer (with its real signature) can't
/// be offered again as a newer version.
pub fn message(name: &str, version: &str, sha256_hex: &str) -> String {
    format!("project-trucks release file\nname={name}\nversion={version}\nsha256={sha256_hex}\n")
}

fn parse_key(spki_base64: &str) -> Option<VerifyingKey> {
    let der = STANDARD.decode(spki_base64.trim()).ok()?;
    let raw: [u8; 32] = der.strip_prefix(SPKI_PREFIX.as_slice())?.try_into().ok()?;
    VerifyingKey::from_bytes(&raw).ok()
}

/// Is `signature` (Base64) ours, for exactly this file? Anything unreadable, the key included,
/// counts as no.
pub fn is_valid(
    public_key: &str,
    name: &str,
    version: &str,
    sha256_hex: &str,
    signature: &str,
) -> bool {
    let Some(key) = parse_key(public_key) else {
        return false;
    };
    let Some(signature) = STANDARD
        .decode(signature.trim())
        .ok()
        .and_then(|bytes| Signature::from_slice(&bytes).ok())
    else {
        return false;
    };
    let message = message(name, version, &sha256_hex.to_ascii_lowercase());
    key.verify_strict(message.as_bytes(), &signature).is_ok()
}

#[cfg(test)]
pub mod test_key {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    pub fn public(seed: u8) -> String {
        let mut der = SPKI_PREFIX.to_vec();
        der.extend_from_slice(key(seed).verifying_key().as_bytes());
        STANDARD.encode(der)
    }

    pub fn sign(seed: u8, name: &str, version: &str, sha256_hex: &str) -> String {
        let message = message(name, version, sha256_hex);
        STANDARD.encode(key(seed).sign(message.as_bytes()).to_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "ProjectTrucks_0.14.0_x64-setup.exe";

    #[test]
    fn the_key_in_the_app_is_readable() {
        assert!(
            parse_key(PUBLIC_KEY).is_some(),
            "src-tauri/update-key.pub is not an Ed25519 public key"
        );
    }

    #[test]
    fn only_our_signature_for_this_file_counts() {
        let sha = "ab".repeat(32);
        let ours = test_key::public(1);
        let good = test_key::sign(1, NAME, "0.14.0", &sha);
        assert!(is_valid(&ours, NAME, "0.14.0", &sha, &good));
        assert!(is_valid(
            &ours,
            NAME,
            "0.14.0",
            &sha.to_uppercase(),
            &format!("{good}\n")
        ));
        // Another installer, an old one offered as newer, another file, someone else's key.
        assert!(!is_valid(&ours, NAME, "0.14.0", &"cd".repeat(32), &good));
        assert!(!is_valid(&ours, NAME, "0.15.0", &sha, &good));
        assert!(!is_valid(
            &ours,
            "other_x64-setup.exe",
            "0.14.0",
            &sha,
            &good
        ));
        assert!(!is_valid(&test_key::public(2), NAME, "0.14.0", &sha, &good));
        // Missing or damaged signature, unusable key.
        assert!(!is_valid(&ours, NAME, "0.14.0", &sha, ""));
        assert!(!is_valid(&ours, NAME, "0.14.0", &sha, &good[..40]));
        assert!(!is_valid(&ours, NAME, "0.14.0", &sha, "Not Found"));
        assert!(!is_valid("", NAME, "0.14.0", &sha, &good));
    }

    /// Made with the message `scripts/sign-update.mjs` builds, so both sides stay the same.
    #[test]
    fn the_message_is_the_one_the_release_signs() {
        assert_eq!(
            message("a.exe", "1.2.3", "ff"),
            "project-trucks release file\nname=a.exe\nversion=1.2.3\nsha256=ff\n"
        );
    }
}
