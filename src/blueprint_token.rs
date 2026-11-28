//! Blueprints: the token an AI authenticates with.
//!
//! A token is `bp_` followed by 32 base62 characters drawn from the operating
//! system's random source, about 190 bits. The owner sees it once, on the
//! page that minted it. The database keeps only its SHA-256 (and its first 8
//! characters, so the panel can tell tokens apart), and a request is matched
//! by hashing what it sent.
//!
//! SHA-256 and not Argon2, which the PINs use: a PIN is four digits and needs
//! a slow hash to survive a leaked table, while 190 random bits cannot be
//! guessed however fast the hash is. A fast hash also keeps the lookup a
//! single indexed query on every AI request.
//!
//! Nothing here, and nothing that calls it, may log a token.

use argon2::password_hash::rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};

pub const PREFIX: &str = "bp_";

/// How many random characters follow the prefix.
const BODY_LEN: usize = 32;

/// How much of a token the panel keeps readable: `bp_` and five more.
const SHOWN_LEN: usize = 8;

const BASE62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// The largest multiple of 62 that fits in a byte. A random byte at or above
/// it is thrown away rather than folded in with `%`, which would make the
/// first 8 characters of the alphabet slightly likelier than the rest.
const UNBIASED_BELOW: u8 = 248;

/// A token fresh from [`mint`]. `token` is shown to the owner once and then
/// dropped; `prefix` and `hash` are what the row stores.
pub struct Minted {
    pub token: String,
    pub prefix: String,
    pub hash: String,
}

pub fn mint() -> Minted {
    let mut token = String::with_capacity(PREFIX.len() + BODY_LEN);
    token.push_str(PREFIX);
    let mut bytes = [0u8; 64];
    while token.len() < PREFIX.len() + BODY_LEN {
        OsRng.fill_bytes(&mut bytes);
        for b in bytes {
            if b < UNBIASED_BELOW && token.len() < PREFIX.len() + BODY_LEN {
                token.push(BASE62[usize::from(b % 62)] as char);
            }
        }
    }
    Minted {
        prefix: token[..SHOWN_LEN].to_string(),
        hash: hash(&token),
        token,
    }
}

/// Whether `s` has the shape of a token at all. The extractor asks this
/// before it hashes anything, so a request that sends rubbish never reaches
/// the database.
pub fn is_well_formed(s: &str) -> bool {
    s.strip_prefix(PREFIX)
        .is_some_and(|body| body.len() == BODY_LEN && body.bytes().all(|b| BASE62.contains(&b)))
}

/// The SHA-256 of a token, in lower-case hex: what `token_hash` holds.
pub fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_a_minted_token_has_the_documented_shape() {
        let m = mint();
        assert_eq!(m.token.len(), 35);
        assert!(m.token.starts_with("bp_"));
        assert!(m.token[3..].bytes().all(|b| b.is_ascii_alphanumeric()));
        assert!(is_well_formed(&m.token));
        assert_eq!(m.prefix, &m.token[..8]);
        assert_eq!(m.hash, hash(&m.token));
    }

    #[test]
    fn test_two_mints_differ() {
        assert_ne!(mint().token, mint().token);
    }

    /// Every character of the alphabet turns up, and none far more often
    /// than the others: 62 000 characters, about 1 000 expected of each.
    #[test]
    fn test_mint_uses_the_whole_alphabet_evenly() {
        let mut seen = [0u32; 128];
        for _ in 0..(62_000 / BODY_LEN + 1) {
            for b in mint().token[3..].bytes() {
                seen[usize::from(b)] += 1;
            }
        }
        for c in BASE62 {
            let n = seen[usize::from(*c)];
            assert!((800..1200).contains(&n), "{} came up {n} times", *c as char);
        }
    }

    /// Pinned against the published SHA-256 of "abc", so the column really
    /// holds a plain SHA-256 that anything else could recompute.
    #[test]
    fn test_hash_is_sha256_in_lower_case_hex() {
        assert_eq!(
            hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn test_only_the_exact_shape_is_well_formed() {
        let good = format!("bp_{}", "a".repeat(32));
        assert!(is_well_formed(&good));
        for bad in [
            String::new(),
            "bp_".to_string(),
            "bp_nonsense".to_string(),
            format!("bp_{}", "a".repeat(31)),
            format!("bp_{}", "a".repeat(33)),
            format!("xx_{}", "a".repeat(32)),
            format!("bp_{}-", "a".repeat(31)),
            format!("bp_{}é", "a".repeat(30)),
            format!(" {good}"),
        ] {
            assert!(!is_well_formed(&bad), "{bad:?}");
        }
    }
}
