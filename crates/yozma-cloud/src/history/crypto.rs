//! The keys of the history sync (docs/api/plus-contract.md §4.2 in the server's repository).
//!
//! One sync key per account, made by the first device. The server keeps it only sealed: for each
//! device's public key, and for the recovery code. Each history item is sealed with it, so the
//! server holds ciphertext it cannot open. Every value here is versioned by its first byte.

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, Key, KeyInit, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop};

const VERSION: u8 = 0x01;
const NONCE: usize = 12;
const WRAP_INFO: &[u8] = b"yozma-sync-wrap-v1";
const HISTORY_AAD: &str = "yozma-history-v1";
const RECOVERY_AAD: &str = "yozma-recovery-v1";
/// Twenty random bytes: 32 letters and digits of base32, shown in groups of four.
const RECOVERY_BYTES: usize = 20;
/// What the contract asks: 64 MiB, three passes, one lane. Slow on purpose.
const KDF_MEMORY_KIB: u32 = 65_536;
const KDF_PASSES: u32 = 3;
const KDF_LANES: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CryptoError {
    /// Not in the shape this version writes.
    Malformed,
    /// The wrong key, another account or device, or changed on the way.
    WrongKey,
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Malformed => "not a sealed value this version can read",
            Self::WrongKey => "the value does not open with this key",
        })
    }
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).expect("the system has no randomness to give");
    bytes
}

fn seal(key: &[u8; 32], plain: &[u8], aad: &[u8]) -> Vec<u8> {
    let nonce = random::<NONCE>();
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let sealed = cipher.encrypt(Nonce::from_slice(&nonce), Payload { msg: plain, aad }).expect("AES-GCM seals any length this app makes");
    let mut out = Vec::with_capacity(NONCE + sealed.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    out
}

fn open(key: &[u8; 32], sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if sealed.len() < NONCE + 16 {
        return Err(CryptoError::Malformed);
    }
    let (nonce, rest) = sealed.split_at(NONCE);
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    cipher.decrypt(Nonce::from_slice(nonce), Payload { msg: rest, aad }).map_err(|_| CryptoError::WrongKey)
}

/// The version byte, then the rest, as base64.
fn encode(rest: &[u8]) -> String {
    let mut out = Vec::with_capacity(1 + rest.len());
    out.push(VERSION);
    out.extend_from_slice(rest);
    STANDARD.encode(out)
}

fn decode(value: &str) -> Result<Vec<u8>, CryptoError> {
    let bytes = STANDARD.decode(value).map_err(|_| CryptoError::Malformed)?;
    match bytes.split_first() {
        Some((&VERSION, rest)) => Ok(rest.to_vec()),
        _ => Err(CryptoError::Malformed),
    }
}

/// The account's one key for its history. Never leaves a device unsealed.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct SyncKey([u8; 32]);

impl std::fmt::Debug for SyncKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SyncKey(..)")
    }
}

impl SyncKey {
    pub fn generate() -> Self {
        Self(random())
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// One history item. `item` is its uuid, so a blob cannot be moved onto another item.
    pub fn seal_item(&self, account: &str, item: &str, key_version: u32, plain: &[u8]) -> String {
        encode(&seal(&self.0, plain, history_aad(account, item, key_version).as_bytes()))
    }

    pub fn open_item(&self, account: &str, item: &str, key_version: u32, blob: &str) -> Result<Vec<u8>, CryptoError> {
        open(&self.0, &decode(blob)?, history_aad(account, item, key_version).as_bytes())
    }
}

fn history_aad(account: &str, item: &str, key_version: u32) -> String {
    format!("{HISTORY_AAD}\n{account}\n{item}\n{key_version}")
}

fn device_aad(account: &str, device: &str, key_version: u32) -> String {
    format!("{account}|{device}|{key_version}")
}

/// This device's own key pair. The secret half stays in the device's sealed store.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct DeviceKey([u8; 32]);

impl DeviceKey {
    pub fn generate() -> Self {
        Self(random())
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// 32 bytes as base64, the way the backend takes it.
    pub fn public_key(&self) -> String {
        STANDARD.encode(PublicKey::from(&StaticSecret::from(self.0)).as_bytes())
    }

    /// Opens the sync key another device sealed for this one.
    pub fn open_sync_key(&self, envelope: &str, account: &str, device: &str, key_version: u32) -> Result<SyncKey, CryptoError> {
        let bytes = decode(envelope)?;
        if bytes.len() < 32 {
            return Err(CryptoError::Malformed);
        }
        let (ephemeral, sealed) = bytes.split_at(32);
        let ephemeral = PublicKey::from(<[u8; 32]>::try_from(ephemeral).map_err(|_| CryptoError::Malformed)?);
        let mut key = wrap_key(&StaticSecret::from(self.0).diffie_hellman(&ephemeral).to_bytes());
        let plain = open(&key, sealed, device_aad(account, device, key_version).as_bytes());
        key.zeroize();
        let mut plain = plain?;
        let sync = <[u8; 32]>::try_from(plain.as_slice()).map(SyncKey).map_err(|_| CryptoError::Malformed);
        plain.zeroize();
        sync
    }
}

impl std::fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeviceKey(..)")
    }
}

fn wrap_key(shared: &[u8; 32]) -> [u8; 32] {
    let mut key = [0u8; 32];
    Hkdf::<Sha256>::new(None, shared).expand(WRAP_INFO, &mut key).expect("32 bytes is a valid HKDF length");
    key
}

/// Seals the sync key for a device's public key (base64), as a sealed box: a fresh key pair on
/// this side, so only that device can open it.
pub fn seal_for_device(sync: &SyncKey, public_key: &str, account: &str, device: &str, key_version: u32) -> Result<String, CryptoError> {
    let public = STANDARD.decode(public_key).map_err(|_| CryptoError::Malformed)?;
    let public = PublicKey::from(<[u8; 32]>::try_from(public.as_slice()).map_err(|_| CryptoError::Malformed)?);
    let ephemeral = StaticSecret::from(random::<32>());
    let mut key = wrap_key(&ephemeral.diffie_hellman(&public).to_bytes());
    let sealed = seal(&key, &sync.0, device_aad(account, device, key_version).as_bytes());
    key.zeroize();
    let mut out = PublicKey::from(&ephemeral).as_bytes().to_vec();
    out.extend_from_slice(&sealed);
    Ok(encode(&out))
}

/// The six digits both devices show while one approves the other: from the waiting device's
/// public key, so a key slipped in by anyone else shows other digits.
pub fn approval_code(public_key: &str) -> Option<String> {
    let bytes = STANDARD.decode(public_key).ok().filter(|bytes| bytes.len() == 32)?;
    let digest = Sha256::digest(&bytes);
    let first = (u32::from(digest[0]) << 12) | (u32::from(digest[1]) << 4) | (u32::from(digest[2]) >> 4);
    Some(format!("{:06}", first % 1_000_000))
}

/// How the recovery code was stretched, kept beside its envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kdf {
    pub alg: String,
    pub salt: String,
    pub m: u32,
    pub t: u32,
    pub p: u32,
}

/// The code the person writes down. Shown once; it opens the history when every device is gone.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct RecoveryCode([u8; RECOVERY_BYTES]);

impl std::fmt::Debug for RecoveryCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RecoveryCode(..)")
    }
}

impl RecoveryCode {
    pub fn generate() -> Self {
        Self(random())
    }

    /// `ABCD-EFGH-…`: eight groups of four, letters and the digits 2 to 7.
    pub fn display(&self) -> String {
        let letters = data_encoding::BASE32_NOPAD.encode(&self.0);
        letters.as_bytes().chunks(4).map(|group| String::from_utf8_lossy(group).into_owned()).collect::<Vec<_>>().join("-")
    }

    /// Whatever the person typed: any case, with or without dashes and spaces. A zero or a one,
    /// which base32 does not use, reads as the letter O or I it looks like.
    pub fn parse(typed: &str) -> Option<Self> {
        let clean: String = typed
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| match c.to_ascii_uppercase() {
                '0' => 'O',
                '1' => 'I',
                other => other,
            })
            .collect();
        let bytes = data_encoding::BASE32_NOPAD.decode(clean.as_bytes()).ok()?;
        <[u8; RECOVERY_BYTES]>::try_from(bytes.as_slice()).ok().map(Self)
    }

    fn stretch(&self, kdf: &Kdf) -> Result<[u8; 32], CryptoError> {
        if kdf.alg != "argon2id" {
            return Err(CryptoError::Malformed);
        }
        let salt = STANDARD.decode(&kdf.salt).map_err(|_| CryptoError::Malformed)?;
        let params = Params::new(kdf.m, kdf.t, kdf.p, Some(32)).map_err(|_| CryptoError::Malformed)?;
        let mut key = [0u8; 32];
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(&self.0, &salt, &mut key)
            .map_err(|_| CryptoError::Malformed)?;
        Ok(key)
    }

    /// Seals the sync key for this code. Slow: about a second and 64 MiB.
    pub fn seal_sync_key(&self, sync: &SyncKey, account: &str, key_version: u32) -> (String, Kdf) {
        let kdf = Kdf { alg: "argon2id".into(), salt: STANDARD.encode(random::<16>()), m: KDF_MEMORY_KIB, t: KDF_PASSES, p: KDF_LANES };
        let mut key = self.stretch(&kdf).expect("the parameters made here are valid");
        let sealed = seal(&key, &sync.0, recovery_aad(account, key_version).as_bytes());
        key.zeroize();
        (encode(&sealed), kdf)
    }

    pub fn open_sync_key(&self, envelope: &str, kdf: &Kdf, account: &str, key_version: u32) -> Result<SyncKey, CryptoError> {
        // The server chose these numbers: a huge cost would hang the phone, a tiny one is no lock.
        if !(19_456..=1_048_576).contains(&kdf.m) || !(1..=10).contains(&kdf.t) || !(1..=8).contains(&kdf.p) {
            return Err(CryptoError::Malformed);
        }
        let mut key = self.stretch(kdf)?;
        let plain = open(&key, &decode(envelope)?, recovery_aad(account, key_version).as_bytes());
        key.zeroize();
        let mut plain = plain?;
        let sync = <[u8; 32]>::try_from(plain.as_slice()).map(SyncKey).map_err(|_| CryptoError::Malformed);
        plain.zeroize();
        sync
    }
}

fn recovery_aad(account: &str, key_version: u32) -> String {
    format!("{RECOVERY_AAD}\n{account}\n{key_version}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_opens_what_was_sealed_for_it_and_no_other_does() {
        let sync = SyncKey::generate();
        let phone = DeviceKey::generate();
        let laptop = DeviceKey::generate();
        let envelope = seal_for_device(&sync, &phone.public_key(), "acct", "dev-phone", 1).unwrap();

        assert_eq!(phone.open_sync_key(&envelope, "acct", "dev-phone", 1).unwrap(), sync);
        assert_eq!(laptop.open_sync_key(&envelope, "acct", "dev-phone", 1), Err(CryptoError::WrongKey));
        // The envelope names the account, the device and the key version it was made for.
        assert_eq!(phone.open_sync_key(&envelope, "other", "dev-phone", 1), Err(CryptoError::WrongKey));
        assert_eq!(phone.open_sync_key(&envelope, "acct", "dev-laptop", 1), Err(CryptoError::WrongKey));
        assert_eq!(phone.open_sync_key(&envelope, "acct", "dev-phone", 2), Err(CryptoError::WrongKey));
    }

    #[test]
    fn an_envelope_has_the_shape_the_contract_gives() {
        let envelope = seal_for_device(&SyncKey::generate(), &DeviceKey::generate().public_key(), "a", "d", 1).unwrap();
        let bytes = STANDARD.decode(envelope).unwrap();
        // Version, ephemeral key, nonce, the 32-byte key and its 16-byte tag.
        assert_eq!(bytes.len(), 1 + 32 + 12 + 32 + 16);
        assert_eq!(bytes[0], 1);
        assert_eq!(DeviceKey::generate().public_key().len(), 44);
    }

    #[test]
    fn an_item_opens_only_as_itself() {
        let sync = SyncKey::generate();
        let blob = sync.seal_item("acct", "item-1", 1, br#"{"text":"salom"}"#);
        assert_eq!(sync.open_item("acct", "item-1", 1, &blob).unwrap(), br#"{"text":"salom"}"#);
        assert_eq!(sync.open_item("acct", "item-2", 1, &blob), Err(CryptoError::WrongKey));
        assert_eq!(SyncKey::generate().open_item("acct", "item-1", 1, &blob), Err(CryptoError::WrongKey));
        assert_eq!(sync.open_item("acct", "item-1", 1, "bm90IHNlYWxlZA=="), Err(CryptoError::Malformed));
    }

    #[test]
    fn the_recovery_code_reads_back_however_it_was_typed() {
        let code = RecoveryCode::generate();
        let shown = code.display();
        assert_eq!(shown.len(), 8 * 4 + 7);
        assert_eq!(RecoveryCode::parse(&shown), Some(code.clone()));
        assert_eq!(RecoveryCode::parse(&shown.to_lowercase().replace('-', " ")), Some(code.clone()));
        assert_eq!(RecoveryCode::parse("ABCD"), None);
    }

    #[test]
    fn the_recovery_code_opens_the_sync_key_and_a_wrong_one_does_not() {
        let sync = SyncKey::generate();
        let code = RecoveryCode::generate();
        let (envelope, kdf) = code.seal_sync_key(&sync, "acct", 1);
        assert_eq!(kdf.m, 65_536);
        assert_eq!(code.open_sync_key(&envelope, &kdf, "acct", 1).unwrap(), sync);
        assert_eq!(RecoveryCode::generate().open_sync_key(&envelope, &kdf, "acct", 1), Err(CryptoError::WrongKey));
        let greedy = Kdf { m: 4_000_000, ..kdf };
        assert_eq!(code.open_sync_key(&envelope, &greedy, "acct", 1), Err(CryptoError::Malformed));
    }

    #[test]
    fn both_devices_show_the_same_six_digits() {
        let key = DeviceKey::generate().public_key();
        let code = approval_code(&key).unwrap();
        assert_eq!(code.len(), 6);
        assert!(code.chars().all(|c| c.is_ascii_digit()));
        assert_eq!(approval_code(&key), Some(code));
        assert_eq!(approval_code("c2hvcnQ="), None);
    }
}
