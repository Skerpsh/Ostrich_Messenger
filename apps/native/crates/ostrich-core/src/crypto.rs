//! End-to-end encryption, the same scheme as
//! `apps/mobile-web/src/crypto/crypto.ts` and `apps/cli/crypto.go` (see the
//! description there; keep them in step). Checked against
//! `shared/test-vectors/crypto-vectors.json`.
//!
//! Only established primitives from the RustCrypto and dalek crates are used:
//! X25519, Ed25519, HKDF-SHA-256, SHA-256 and XChaCha20-Poly1305.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use ed25519_dalek::{Signer as _, SigningKey, Verifier as _, VerifyingKey};
use hkdf::Hkdf;
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::Error;

pub const NONCE_LEN: usize = 24;
pub const KEY_LEN: usize = 32;

const OSTRICH_ID_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
pub const OSTRICH_ID_LEN: usize = 20;

pub const PREFIX_V1: &str = "e1:";
pub const PREFIX_V2: &str = "e2:";
const MESSAGE_AAD_PREFIX: &str = "ostrich/v2 message";

const KDF_SALT: &[u8] = b"ostrich/v1";
const PRIVATE_KEY_AAD: &[u8] = b"ostrich/v1 private-key";
const CHAT_INFO: &[u8] = b"ostrich/v1 chat";
const SAFETY_INFO: &[u8] = b"ostrich/v1 safety";
const SAFETY_INFO_V2: &[u8] = b"ostrich/v2 safety";
const SIGNING_INFO: &[u8] = b"ostrich/v1 signing";
const ATTACHMENT_AAD: &[u8] = b"ostrich/v1 attachment";
const LINK_INFO: &str = "ostrich/v1 device link";
const SETTINGS_INFO: &str = "ostrich/v1 settings";
const CALL_INFO: &[u8] = b"ostrich/v1 call";
const CALL_AAD_PREFIX: &str = "ostrich/v1 call signal";
pub const CALL_PREFIX: &str = "c1:";
pub const SETTINGS_PREFIX: &str = "s1:";

/// The text shown for a message that cannot be decrypted.
pub const UNREADABLE: &str = "[can't decrypt this message]";

/// An account's X25519 private key; wiped from memory when dropped.
pub type PrivateKey = Zeroizing<[u8; 32]>;

// --- primitives ---

pub(crate) fn hkdf32(secret: &[u8], salt: &[u8], info: &[u8]) -> Zeroizing<[u8; 32]> {
    // An empty salt is the same as none (HMAC pads it with zeros), as in Go
    // and @noble/hashes.
    let hk = Hkdf::<Sha256>::new(Some(salt), secret);
    let mut out = Zeroizing::new([0u8; 32]);
    hk.expand(info, out.as_mut()).expect("32 bytes is a valid HKDF length");
    out
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).expect("the system's random source failed");
    out
}

pub fn random_vec(n: usize) -> Vec<u8> {
    let mut out = vec![0u8; n];
    getrandom::fill(&mut out).expect("the system's random source failed");
    out
}

pub fn b64(data: &[u8]) -> String {
    B64.encode(data)
}

pub fn unb64(text: &str) -> Result<Vec<u8>, Error> {
    B64.decode(text).map_err(|_| Error::Malformed)
}

fn key32(text: &str) -> Result<[u8; 32], Error> {
    unb64(text)?.try_into().map_err(|_| Error::Malformed)
}

/// Seals with XChaCha20-Poly1305: a random nonce, then the ciphertext and tag.
pub(crate) fn seal(key: &[u8], aad: &[u8], plain: &[u8]) -> Vec<u8> {
    let cipher = XChaCha20Poly1305::new_from_slice(key).expect("32-byte key");
    let nonce: [u8; NONCE_LEN] = random_bytes();
    let sealed = cipher
        .encrypt(&XNonce::from(nonce), Payload { msg: plain, aad })
        .expect("XChaCha20-Poly1305 encryption cannot fail for in-memory data");
    let mut out = Vec::with_capacity(NONCE_LEN + sealed.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    out
}

/// Opens what [`seal`] made; `None` if the key or the AAD is not the one it
/// was sealed with, or the data was changed.
pub(crate) fn open(key: &[u8], aad: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < NONCE_LEN {
        return None;
    }
    let cipher = XChaCha20Poly1305::new_from_slice(key).ok()?;
    cipher
        .decrypt(
            &XNonce::try_from(&data[..NONCE_LEN]).ok()?,
            Payload {
                msg: &data[NONCE_LEN..],
                aad,
            },
        )
        .ok()
}

/// X25519, refusing a low-order peer key (an all-zero result), like Go's
/// `curve25519.X25519`.
pub(crate) fn dh(private: &[u8; 32], peer: &[u8; 32]) -> Result<Zeroizing<[u8; 32]>, Error> {
    let secret = StaticSecret::from(*private);
    let shared = secret.diffie_hellman(&PublicKey::from(*peer));
    if !shared.was_contributory() {
        return Err(Error::Malformed);
    }
    Ok(Zeroizing::new(shared.to_bytes()))
}

pub(crate) fn dh_b64(private: &[u8; 32], peer: &str) -> Result<Zeroizing<[u8; 32]>, Error> {
    dh(private, &key32(peer)?)
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// Compares without stopping at the first difference.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

// --- OstrichID ---

/// A new random OstrichID (20 characters, unformatted).
pub fn generate_ostrich_id() -> String {
    let n = OSTRICH_ID_ALPHABET.len() as u8;
    // The largest multiple of n below 256: bytes above it are skipped, so
    // every character is equally likely.
    let limit = 256 - (256 % n as u16);
    let mut id = String::with_capacity(OSTRICH_ID_LEN);
    while id.len() < OSTRICH_ID_LEN {
        for byte in random_bytes::<32>() {
            if (byte as u16) < limit && id.len() < OSTRICH_ID_LEN {
                id.push(OSTRICH_ID_ALPHABET[(byte % n) as usize] as char);
            }
        }
    }
    id
}

/// Groups an ID: "K7QM-3XRA-9TPW-H2DC-M8VN".
pub fn format_ostrich_id(id: &str) -> String {
    id.as_bytes()
        .chunks(4)
        .map(|c| std::str::from_utf8(c).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("-")
}

/// The canonical form of a typed ID, or `None` if it cannot be valid.
pub fn normalize_ostrich_id(input: &str) -> Option<String> {
    let id: String = input.chars().filter(|c| *c != '-' && *c != ' ').collect::<String>().to_uppercase();
    (id.len() == OSTRICH_ID_LEN && id.bytes().all(|b| OSTRICH_ID_ALPHABET.contains(&b))).then_some(id)
}

// --- account keys ---

/// What an OstrichID derives: the key the server checks at login, and the
/// key that wraps the account's private key.
pub struct DerivedKeys {
    pub auth_key: String,
    wrap_key: Zeroizing<[u8; 32]>,
}

pub fn derive_from_ostrich_id(normalized_id: &str) -> DerivedKeys {
    let ikm = normalized_id.as_bytes();
    DerivedKeys {
        auth_key: hex::encode(*hkdf32(ikm, KDF_SALT, b"auth")),
        wrap_key: hkdf32(ikm, KDF_SALT, b"key-wrap"),
    }
}

/// What the server stores for an account.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct KeyMaterial {
    pub auth_key: String,
    pub public_key: String,
    pub encrypted_private_key: String,
}

/// A new key pair for a new account, wrapped with the OstrichID's key.
pub fn create_account_keys(derived: &DerivedKeys) -> (KeyMaterial, PrivateKey) {
    let private = Zeroizing::new(random_bytes::<32>());
    (wrap_account_key(derived, &private), private)
}

/// The account's private key encrypted for storage with what an OstrichID
/// derives (a new ID keeps the key pair).
pub fn wrap_account_key(derived: &DerivedKeys, private: &[u8; 32]) -> KeyMaterial {
    KeyMaterial {
        auth_key: derived.auth_key.clone(),
        public_key: public_key_of(private),
        encrypted_private_key: b64(&seal(derived.wrap_key.as_ref(), PRIVATE_KEY_AAD, private)),
    }
}

/// Decrypts the account's private key; fails if the OstrichID is wrong.
pub fn open_private_key(derived: &DerivedKeys, encrypted: &str) -> Result<PrivateKey, Error> {
    let data = unb64(encrypted).map_err(|_| Error::WrongOstrichId)?;
    let plain = Zeroizing::new(open(derived.wrap_key.as_ref(), PRIVATE_KEY_AAD, &data).ok_or(Error::WrongOstrichId)?);
    let key: [u8; 32] = plain.as_slice().try_into().map_err(|_| Error::WrongOstrichId)?;
    Ok(Zeroizing::new(key))
}

/// Base64 of the X25519 public key of a private key.
pub fn public_key_of(private: &[u8; 32]) -> String {
    b64(PublicKey::from(&StaticSecret::from(*private)).as_bytes())
}

// --- direct messages ---

fn chat_key(private: &[u8; 32], peer_public: &str, chat_id: &str) -> Result<Zeroizing<[u8; 32]>, Error> {
    let shared = dh_b64(private, peer_public)?;
    Ok(hkdf32(shared.as_ref(), chat_id.as_bytes(), CHAT_INFO))
}

/// Binds an "e2" message to its chat, sender and id, so the server can
/// neither move it to another sender or message nor send it again as new.
fn message_aad(chat_id: &str, sender_id: &str, message_id: &str) -> Vec<u8> {
    format!("{MESSAGE_AAD_PREFIX}\0{chat_id}\0{sender_id}\0{message_id}").into_bytes()
}

/// A random UUID (v4) for a new message: the encryption is bound to it.
pub fn new_message_id() -> String {
    let mut b: [u8; 16] = random_bytes();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode(b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

/// Encrypts a direct message as "e2"; `message_id` is a new id or, for an
/// edit, the message's own.
pub fn encrypt_message(
    text: &str,
    message_id: &str,
    sender_id: &str,
    private: &[u8; 32],
    peer_public: &str,
    chat_id: &str,
) -> Result<String, Error> {
    if peer_public.is_empty() {
        return Err(Error::NoPeerKey);
    }
    let key = chat_key(private, peer_public, chat_id)?;
    let sealed = seal(key.as_ref(), &message_aad(chat_id, sender_id, message_id), text.as_bytes());
    Ok(format!("{PREFIX_V2}{}", b64(&sealed)))
}

/// What reading a message gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decrypted {
    Ok(String),
    /// Not encrypted at all: from before end-to-end encryption, or put
    /// there by the server. Must be shown as such.
    Plain(String),
    Failed,
}

/// Decrypts an "e2" or "e1" direct message, or returns plain text as it is.
pub fn decrypt_message(
    content: &str,
    message_id: &str,
    sender_id: &str,
    private: Option<&[u8; 32]>,
    peer_public: &str,
    chat_id: &str,
) -> Decrypted {
    let aad = if content.starts_with(PREFIX_V2) {
        message_aad(chat_id, sender_id, message_id)
    } else if content.starts_with(PREFIX_V1) {
        chat_id.as_bytes().to_vec()
    } else {
        return Decrypted::Plain(content.to_owned());
    };
    let (Some(private), false) = (private, peer_public.is_empty()) else {
        return Decrypted::Failed;
    };
    let Ok(data) = unb64(&content[PREFIX_V2.len()..]) else {
        return Decrypted::Failed;
    };
    let Ok(key) = chat_key(private, peer_public, chat_id) else {
        return Decrypted::Failed;
    };
    match open(key.as_ref(), &aad, &data).map(String::from_utf8) {
        Some(Ok(text)) => Decrypted::Ok(text),
        _ => Decrypted::Failed,
    }
}

/// An "e1" message (older clients) is bound to the chat only: the server
/// could have moved it to another sender or sent it again.
pub fn is_legacy_message(content: &str) -> bool {
    content.starts_with(PREFIX_V1)
}

// --- safety codes ---

fn digit_groups(hash: &[u8; 32], groups: usize, modulus: u32) -> Vec<String> {
    (0..groups)
        .map(|i| {
            let n = u32::from_be_bytes(hash[i * 4..i * 4 + 4].try_into().unwrap()) % modulus;
            format!("{n:05}")
        })
        .collect()
}

/// 40 digits in 8 groups, the same for both members of a chat: if both see
/// the same code, the server has not swapped the keys.
pub fn safety_code(public_a: &str, public_b: &str) -> Result<Vec<String>, Error> {
    let (first, second) = if public_b < public_a {
        (public_b, public_a)
    } else {
        (public_a, public_b)
    };
    let mut input = SAFETY_INFO.to_vec();
    input.extend(unb64(first)?);
    input.extend(unb64(second)?);
    Ok(digit_groups(&sha256(&input), 8, 100_000))
}

/// The same over both keys of each (encryption and signing).
pub fn safety_code_v2(public_a: &str, signing_a: &str, public_b: &str, signing_b: &str) -> Result<Vec<String>, Error> {
    let keys = if public_b < public_a {
        [public_b, signing_b, public_a, signing_a]
    } else {
        [public_a, signing_a, public_b, signing_b]
    };
    let mut input = SAFETY_INFO_V2.to_vec();
    for key in keys {
        input.extend(unb64(key)?);
    }
    Ok(digit_groups(&sha256(&input), 8, 100_000))
}

// --- signing ---

/// The account's Ed25519 key, made from its private key (so every device
/// has it): it signs the changes to a group's members.
pub fn signing_key(private: &[u8; 32]) -> SigningKey {
    SigningKey::from_bytes(&hkdf32(private, &[], SIGNING_INFO))
}

/// Base64 of the account's signing public key.
pub fn signing_key_of(private: &[u8; 32]) -> String {
    b64(signing_key(private).verifying_key().as_bytes())
}

pub fn sign_with(private: &[u8; 32], data: &[u8]) -> String {
    b64(&signing_key(private).sign(data).to_bytes())
}

pub fn signature_valid(signing_public: &str, data: &[u8], signature: &str) -> bool {
    let (Ok(key), Ok(sig)) = (unb64(signing_public), unb64(signature)) else {
        return false;
    };
    let Ok(key) = <[u8; 32]>::try_from(key.as_slice()) else {
        return false;
    };
    let (Ok(key), Ok(sig)) = (VerifyingKey::from_bytes(&key), ed25519_dalek::Signature::from_slice(&sig)) else {
        return false;
    };
    key.verify(data, &sig).is_ok()
}

// --- logging in with a QR code (device link) ---

/// The one-time key pair whose public key goes in the QR code.
pub fn new_link_keys() -> (PrivateKey, String) {
    let private = Zeroizing::new(random_bytes::<32>());
    let public = public_key_of(&private);
    (private, public)
}

/// The account's private key that a logged-in app sealed for this device's
/// one-time key; an error if it was not sealed for it.
pub fn open_link_seal(link_private: &[u8; 32], sealer_public: &str, sealed: &str, link_id: &str) -> Result<PrivateKey, Error> {
    let shared = dh_b64(link_private, sealer_public)?;
    let key = hkdf32(shared.as_ref(), link_id.as_bytes(), LINK_INFO.as_bytes());
    let aad = format!("{LINK_INFO}\0{link_id}");
    let plain = Zeroizing::new(open(key.as_ref(), aad.as_bytes(), &unb64(sealed)?).ok_or(Error::Malformed)?);
    Ok(Zeroizing::new(plain.as_slice().try_into().map_err(|_| Error::Malformed)?))
}

/// Seals the account's private key for a new device's one-time key (the
/// other end of [`open_link_seal`]): the sealed key and the sealer's public
/// key.
pub fn seal_for_link(account_private: &[u8; 32], device_public: &str, link_id: &str) -> Result<(String, String), Error> {
    let own = Zeroizing::new(random_bytes::<32>());
    let shared = dh_b64(&own, device_public)?;
    let key = hkdf32(shared.as_ref(), link_id.as_bytes(), LINK_INFO.as_bytes());
    let aad = format!("{LINK_INFO}\0{link_id}");
    Ok((b64(&seal(key.as_ref(), aad.as_bytes(), account_private)), public_key_of(&own)))
}

// --- attachments ---

/// Encrypts a file with a new key: the key (base64) for the message and the
/// sealed bytes to upload.
pub fn encrypt_attachment(data: &[u8]) -> (String, Vec<u8>) {
    let key = Zeroizing::new(random_bytes::<KEY_LEN>());
    (b64(key.as_ref()), seal(key.as_ref(), ATTACHMENT_AAD, data))
}

/// The hash of an encrypted file as it is uploaded: hex(SHA-256(sealed)). The
/// message carries it, and a download is checked against it before
/// decrypting, so whoever serves the file cannot swap it unnoticed.
pub fn attachment_hash(sealed: &[u8]) -> String {
    hex::encode(sha256(sealed))
}

/// Whether a string is a hash as attachment_hash writes it.
pub fn is_attachment_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Checks a downloaded file against its message's hash (empty for files of
/// older messages, which pass), then decrypts it.
pub fn open_attachment(sealed: &[u8], key: &str, hash: &str) -> Result<Vec<u8>, Error> {
    if !hash.is_empty() && attachment_hash(sealed) != hash {
        return Err(Error::ChangedFile);
    }
    decrypt_attachment(sealed, key)
}

pub fn decrypt_attachment(sealed: &[u8], key: &str) -> Result<Vec<u8>, Error> {
    let key = Zeroizing::new(unb64(key)?);
    if key.len() != KEY_LEN {
        return Err(Error::BadAttachment);
    }
    open(&key, ATTACHMENT_AAD, sealed).ok_or(Error::BadAttachment)
}

// --- calls ---

fn call_key(private: &[u8; 32], peer_public: &str, chat_id: &str) -> Result<Zeroizing<[u8; 32]>, Error> {
    let shared = dh_b64(private, peer_public)?;
    Ok(hkdf32(shared.as_ref(), chat_id.as_bytes(), CALL_INFO))
}

fn call_aad(chat_id: &str, call_id: &str, sender_id: &str) -> Vec<u8> {
    format!("{CALL_AAD_PREFIX}\0{chat_id}\0{call_id}\0{sender_id}").into_bytes()
}

/// A call's signal (JSON) for the other member of a direct chat, bound to
/// the chat, the call and its sender.
pub fn encrypt_call_signal(
    json: &str,
    chat_id: &str,
    call_id: &str,
    sender_id: &str,
    private: &[u8; 32],
    peer_public: &str,
) -> Result<String, Error> {
    let key = call_key(private, peer_public, chat_id)?;
    Ok(format!(
        "{CALL_PREFIX}{}",
        b64(&seal(key.as_ref(), &call_aad(chat_id, call_id, sender_id), json.as_bytes()))
    ))
}

/// The signal's JSON, if it was sent for this call by `sender_id`.
pub fn decrypt_call_signal(
    data: &str,
    chat_id: &str,
    call_id: &str,
    sender_id: &str,
    private: &[u8; 32],
    peer_public: &str,
) -> Option<String> {
    let rest = data.strip_prefix(CALL_PREFIX)?;
    let key = call_key(private, peer_public, chat_id).ok()?;
    let plain = open(key.as_ref(), &call_aad(chat_id, call_id, sender_id), &unb64(rest).ok()?)?;
    String::from_utf8(plain).ok()
}

// --- synced settings ---

fn settings_key(private: &[u8; 32], user_id: &str) -> Zeroizing<[u8; 32]> {
    hkdf32(private, user_id.as_bytes(), SETTINGS_INFO.as_bytes())
}

pub fn encrypt_settings(plain: &str, private: &[u8; 32], user_id: &str) -> String {
    let aad = format!("{SETTINGS_INFO}\0{user_id}");
    format!(
        "{SETTINGS_PREFIX}{}",
        b64(&seal(settings_key(private, user_id).as_ref(), aad.as_bytes(), plain.as_bytes()))
    )
}

pub fn decrypt_settings(encrypted: &str, private: &[u8; 32], user_id: &str) -> Result<String, Error> {
    let rest = encrypted.strip_prefix(SETTINGS_PREFIX).ok_or(Error::Malformed)?;
    let aad = format!("{SETTINGS_INFO}\0{user_id}");
    let plain = open(settings_key(private, user_id).as_ref(), aad.as_bytes(), &unb64(rest)?).ok_or(Error::Malformed)?;
    String::from_utf8(plain).map_err(|_| Error::Malformed)
}
