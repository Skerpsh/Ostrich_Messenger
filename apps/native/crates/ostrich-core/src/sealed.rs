//! Sealed letters, the same as `apps/mobile-web/src/features/chat/sealed.ts`
//! and `apps/cli/sealed.go`: a message's real payload time-locked to a round of
//! drand's quicknet with tlock (an age file), inside the usual end-to-end
//! encryption. Nobody can open it before the round: the round's signature,
//! published by drand then, is its key. Signatures come through the server,
//! which cannot make one up: a wrong one does not open the letter.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::Error;

pub const QUICKNET_HASH: &str = "52db9ba70e0cc0f6eaf7803dd07447a1f5477735fd3f661792ba94600c84e971";
pub const QUICKNET_PUBLIC_KEY: &str = "83cf0f2896adee7eb8b5f01fcad3912212c437e0073e911fb90022d3e760183c8c4b450b6a0a6c3ac6a5776a2d1064510d1fec758c921cc22b0e17e63aaf4bcb5ed66304de9cf809bd274ca73bab4af5a6e9c76a4bc09e76eae8991ef5ece45a";
const QUICKNET_GENESIS: u64 = 1_692_803_367;
const QUICKNET_PERIOD: u64 = 3;

/// The longest a letter can be sealed for.
pub const MAX_SEAL_YEARS: u32 = 10;
/// The text older clients show instead.
pub const SEALED_FALLBACK: &str = "A sealed letter";

/// The first round published at or after `t`.
pub fn round_at(t: SystemTime) -> u64 {
    let ms = t.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as f64;
    let seconds = ms / 1000.0 - QUICKNET_GENESIS as f64;
    (seconds / QUICKNET_PERIOD as f64).ceil().max(0.0) as u64 + 1
}

/// When the round is published.
pub fn opening_time(round: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(QUICKNET_GENESIS + round.saturating_sub(1) * QUICKNET_PERIOD)
}

/// Time-locks an encoded payload until `round` (needs no network: only
/// quicknet's key). Returns the armored age file.
pub fn seal_letter(inner: &str, round: u64) -> Result<String, Error> {
    let hash = hex::decode(QUICKNET_HASH).expect("constant");
    let key = hex::decode(QUICKNET_PUBLIC_KEY).expect("constant");
    let out = tlock_age::armor::ArmoredWriter::wrap_output(Vec::new()).map_err(|_| Error::Malformed)?;
    let mut out = out;
    tlock_age::encrypt(&mut out, inner.as_bytes(), &hash, &key, round).map_err(|_| Error::Malformed)?;
    let bytes = out.finish().map_err(|_| Error::Malformed)?;
    String::from_utf8(bytes).map_err(|_| Error::Malformed)
}

/// The round a box is locked to, read from its header; `None` if it is not a
/// quicknet tlock file.
pub fn locked_round(r#box: &str) -> Option<u64> {
    let header = tlock_age::decrypt_header(r#box.as_bytes()).ok()?;
    (hex::encode(header.hash()) == QUICKNET_HASH).then(|| header.round())
}

/// Opens a letter with its round's signature (hex, as the server gives it).
/// Refuses a box locked to another network or round than the letter says.
pub fn open_letter(r#box: &str, round: u64, signature_hex: &str) -> Result<String, Error> {
    if locked_round(r#box) != Some(round) {
        return Err(Error::Invalid("the letter is not locked to its round"));
    }
    let hash = hex::decode(QUICKNET_HASH).expect("constant");
    let signature = hex::decode(signature_hex).map_err(|_| Error::Malformed)?;
    let mut out = Vec::new();
    tlock_age::decrypt(&mut out, r#box.as_bytes(), &hash, &signature).map_err(|_| Error::Invalid("the letter could not be opened"))?;
    String::from_utf8(out).map_err(|_| Error::Malformed)
}

/// What older apps show instead of a letter, as the apps write it.
pub fn fallback_text(opens: SystemTime) -> String {
    let format =
        time::format_description::parse_borrowed::<2>("[weekday repr:short], [day] [month repr:short] [year] [hour]:[minute]:[second] GMT")
            .expect("constant");
    let when = time::OffsetDateTime::from(opens).format(&format).unwrap_or_default();
    format!("🔒 {SEALED_FALLBACK}: it opens on {when}")
}

/// The payload sent for `inner` sealed until `at`, and when the server is to
/// deliver it (a surprise: only then).
pub fn seal_payload(
    inner: &crate::payload::Payload,
    at: SystemTime,
    surprise: bool,
) -> Result<(crate::payload::Payload, Option<String>), Error> {
    use crate::payload::{self, Payload, SealedLetter};
    let round = round_at(at);
    let r#box = seal_letter(&payload::encode_payload(inner), round)?;
    let opens = opening_time(round);
    let deliver_at = surprise.then(|| {
        time::OffsetDateTime::from(opens)
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default()
    });
    Ok((
        Payload {
            text: fallback_text(opens),
            sealed: Some(SealedLetter { round, r#box, surprise }),
            ..Default::default()
        },
        deliver_at,
    ))
}
