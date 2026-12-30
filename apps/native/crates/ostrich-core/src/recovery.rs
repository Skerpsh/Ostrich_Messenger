//! Recovery through friends, the same as `apps/mobile-web/src/crypto/crypto.ts`
//! and `apps/cli/recovery_crypto.go`: the OstrichID split among guardians with
//! Shamir's secret sharing over GF(256), each share sealed for its guardian,
//! and sealed again for the device that recovers.

use std::collections::HashSet;
use std::sync::LazyLock;

use zeroize::Zeroizing;

use crate::Error;
use crate::crypto::{
    b64, derive_from_ostrich_id, dh_b64, hkdf32, normalize_ostrich_id, open, open_private_key, public_key_of, random_bytes, seal, sha256,
    unb64,
};

const RECOVERY_INFO: &str = "ostrich/v1 recovery";
const RECOVERY_CODE_INFO: &str = "ostrich/v1 recovery code";

// GF(256) with the AES polynomial, by logarithms (generator 3).
static TABLES: LazyLock<([u8; 510], [u8; 256])> = LazyLock::new(|| {
    let mut exp = [0u8; 510];
    let mut log = [0u8; 256];
    let mut x: u16 = 1;
    for i in 0..255 {
        exp[i] = x as u8;
        exp[i + 255] = x as u8;
        log[x as usize] = i as u8;
        let mut next = x ^ (x << 1);
        if x & 0x80 != 0 {
            next ^= 0x11b;
        }
        x = next & 0xff;
    }
    (exp, log)
});

fn gf_mul(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 {
        return 0;
    }
    let (exp, log) = &*TABLES;
    exp[log[a as usize] as usize + log[b as usize] as usize]
}

fn gf_div(a: u8, b: u8) -> u8 {
    if a == 0 {
        return 0;
    }
    let (exp, log) = &*TABLES;
    exp[log[a as usize] as usize + 255 - log[b as usize] as usize]
}

/// `total` shares (x, then a byte per byte of the secret), any `threshold` of
/// which give the secret back; `coefficients`: secret length × (threshold − 1)
/// random bytes.
pub fn split_secret(secret: &[u8], total: usize, threshold: usize, coefficients: &[u8]) -> Result<Vec<Vec<u8>>, Error> {
    if threshold < 2 || threshold > total || total > 255 || coefficients.len() != secret.len() * (threshold - 1) {
        return Err(Error::Invalid("choose at least 2 shares out of no more than all of them"));
    }
    Ok((1..=total)
        .map(|x| {
            let mut share = Vec::with_capacity(secret.len() + 1);
            share.push(x as u8);
            for (i, s) in secret.iter().enumerate() {
                let mut y = 0u8;
                for c in (0..threshold - 1).rev() {
                    y = gf_mul(y ^ coefficients[i * (threshold - 1) + c], x as u8);
                }
                share.push(y ^ s);
            }
            share
        })
        .collect())
}

/// Splits with fresh random coefficients.
pub fn split_secret_random(secret: &[u8], total: usize, threshold: usize) -> Result<Vec<Vec<u8>>, Error> {
    let coefficients = Zeroizing::new(crate::crypto::random_vec(secret.len() * threshold.saturating_sub(1)));
    split_secret(secret, total, threshold, &coefficients)
}

/// The secret from `threshold` or more shares (Lagrange at 0).
pub fn combine_shares(shares: &[Vec<u8>]) -> Result<Zeroizing<Vec<u8>>, Error> {
    if shares.len() < 2 {
        return Err(Error::Invalid("not enough shares"));
    }
    let mut seen = HashSet::new();
    for share in shares {
        if share.len() != shares[0].len() || share[0] == 0 || !seen.insert(share[0]) {
            return Err(Error::Invalid("the shares are not of one secret"));
        }
    }
    let mut secret = Zeroizing::new(vec![0u8; shares[0].len() - 1]);
    for i in 0..secret.len() {
        let mut value = 0u8;
        for (j, share) in shares.iter().enumerate() {
            let mut weight = 1u8;
            for (m, other) in shares.iter().enumerate() {
                if m != j {
                    weight = gf_mul(weight, gf_div(other[0], other[0] ^ share[0]));
                }
            }
            value ^= gf_mul(share[i + 1], weight);
        }
        secret[i] = value;
    }
    Ok(secret)
}

fn recovery_key(own_private: &[u8; 32], other_public: &str, context: &str) -> Result<Zeroizing<[u8; 32]>, Error> {
    let shared = dh_b64(own_private, other_public)?;
    Ok(hkdf32(shared.as_ref(), context.as_bytes(), RECOVERY_INFO.as_bytes()))
}

fn recovery_aad(context: &str) -> Vec<u8> {
    format!("{RECOVERY_INFO}\0{context}").into_bytes()
}

/// Seals data for a public key with a one-time key; `context` binds it
/// (whose share, which request). Returns the sealed data and the sealer's
/// public key.
pub fn seal_for_recovery(recipient_public: &str, data: &[u8], context: &str) -> Result<(String, String), Error> {
    let own = Zeroizing::new(random_bytes::<32>());
    let key = recovery_key(&own, recipient_public, context)?;
    Ok((b64(&seal(key.as_ref(), &recovery_aad(context), data)), public_key_of(&own)))
}

/// An error if it was not sealed for this key in this context.
pub fn open_for_recovery(own_private: &[u8; 32], sealer_public: &str, sealed: &str, context: &str) -> Result<Zeroizing<Vec<u8>>, Error> {
    let data = unb64(sealed).map_err(|_| Error::Invalid("invalid share"))?;
    let key = recovery_key(own_private, sealer_public, context)?;
    open(key.as_ref(), &recovery_aad(context), &data)
        .map(Zeroizing::new)
        .ok_or(Error::Invalid("invalid share"))
}

pub fn share_context(setup_id: &str, guardian_id: &str) -> String {
    format!("share:{setup_id}:{guardian_id}")
}

pub fn request_context(request_id: &str) -> String {
    format!("request:{request_id}")
}

/// "381 904", compared aloud between the one recovering and a guardian.
pub fn recovery_code(public_key: &str) -> Result<String, Error> {
    let mut input = RECOVERY_CODE_INFO.as_bytes().to_vec();
    input.extend(unb64(public_key)?);
    let hash = sha256(&input);
    let digits = format!("{:06}", u32::from_be_bytes(hash[..4].try_into().unwrap()) % 1_000_000);
    Ok(format!("{} {}", &digits[..3], &digits[3..]))
}

/// The OstrichID from the shares the guardians gave: tries each `threshold`
/// of them (one guardian could have sent a wrong share) until the ID opens
/// the account's private key.
pub fn recover_ostrich_id(shares: &[Vec<u8>], threshold: usize, encrypted_private_key: &str) -> Option<String> {
    fn pick(shares: &[Vec<u8>], threshold: usize, key: &str, from: usize, chosen: &mut Vec<Vec<u8>>) -> Option<String> {
        if chosen.len() == threshold {
            let secret = combine_shares(chosen).ok()?;
            let id = normalize_ostrich_id(std::str::from_utf8(&secret).ok()?)?;
            open_private_key(&derive_from_ostrich_id(&id), key).ok()?;
            return Some(id);
        }
        for i in from..=shares.len() - (threshold - chosen.len()) {
            chosen.push(shares[i].clone());
            let found = pick(shares, threshold, key, i + 1, chosen);
            chosen.pop();
            if found.is_some() {
                return found;
            }
        }
        None
    }
    if threshold < 2 || shares.len() < threshold {
        return None;
    }
    pick(shares, threshold, encrypted_private_key, 0, &mut Vec::new())
}
