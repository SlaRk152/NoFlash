//! OpenPGP signature checks against signing keys pinned by fingerprint.
//!
//! The public key blocks live in `keys/*.asc` and are compiled into the binary.
//! The trust anchor is the *fingerprint* written in the catalog: a key block is
//! used only if its primary-key fingerprint equals the pinned one, so a wrong or
//! tampered key file can never make a bad signature pass.

use std::io::Read;

use noflash_core::{Error, Result};
use pgp::composed::{CleartextSignedMessage, Deserializable, DetachedSignature, SignedPublicKey};
use pgp::types::{KeyDetails, VerifyingKey};

/// (primary-key fingerprint, armored public key block).
const EMBEDDED_KEYS: &[(&str, &str)] = &[
    ("3E80CA1A8B89F69CBA57D98A76A5EF9054449A5C", include_str!("../keys/arch.asc")),
    ("4F50A6114CD5C6976A7F1179655A4B02F577861E", include_str!("../keys/fedora45.asc")),
    ("843938DF228D22F7B3742BC0D94AA3F0EFE21092", include_str!("../keys/ubuntu-2012.asc")),
    ("DF9B9C49EAA9298432589D76DA87E80D6294BE9B", include_str!("../keys/debian-2011.asc")),
    ("27DEB15644C6B3CF3BD7D291300F846BA25BAE09", include_str!("../keys/mint.asc")),
    ("40DFB630FF42BCFFB047046CF0134EE680CAC571", include_str!("../keys/omarchy.asc")),
    ("882DCFE48E2051D48E2562ABF3B607488DB35A47", include_str!("../keys/cachyos.asc")),
    ("8F43FC374CD4CEEA19CEE323E3D8752ACDF595A1", include_str!("../keys/endeavouros.asc")),
    ("3B794DE6D4320FCE594F4171279E7CF5D8D56EC8", include_str!("../keys/manjaro.asc")),
    ("AD485664E901B867051AB15F35A2F86E29B700A4", include_str!("../keys/opensuse.asc")),
    ("827C8569F2518CC677FECA1AED65462EC8D5E4C5", include_str!("../keys/kali.asc")),
];

/// Removes spaces and upper-cases a fingerprint such as `27DE B156 ...`.
pub(crate) fn normalize_fingerprint(fp: &str) -> String {
    fp.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_uppercase()
}

#[cfg(test)]
pub(crate) fn has_embedded_key(fingerprint: &str) -> bool {
    let fp = normalize_fingerprint(fingerprint);
    EMBEDDED_KEYS.iter().any(|(f, _)| *f == fp)
}

/// Loads the key block for a pinned fingerprint and checks that it really has that fingerprint.
pub(crate) fn load_pinned_key(fingerprint: &str) -> Result<SignedPublicKey> {
    let fp = normalize_fingerprint(fingerprint);
    let armored = EMBEDDED_KEYS
        .iter()
        .find(|(f, _)| *f == fp)
        .map(|(_, k)| *k)
        .ok_or_else(|| {
            Error::SignatureInvalid(format!("no public key for pinned fingerprint {fp} is built in"))
        })?;
    parse_key(armored, &fp)
}

fn parse_key(armored: &str, expected_fp: &str) -> Result<SignedPublicKey> {
    let (key, _) = SignedPublicKey::from_string(armored)
        .map_err(|e| Error::SignatureInvalid(format!("cannot read built-in key: {e}")))?;
    let actual = hex::encode_upper(key.fingerprint().as_bytes());
    if actual != expected_fp {
        return Err(Error::SignatureInvalid(format!(
            "built-in key has fingerprint {actual}, expected {expected_fp}"
        )));
    }
    Ok(key)
}

/// Verifies a detached signature (armored or binary) over data produced by `open`.
///
/// `open` is called once per candidate key that matches the signature's issuer,
/// so it must return a fresh reader over the same data every time.
pub(crate) fn verify_detached<'a>(
    key: &SignedPublicKey,
    signature: &[u8],
    open: &dyn Fn() -> std::io::Result<Box<dyn Read + 'a>>,
) -> Result<()> {
    let sig = parse_detached(signature)?;
    let attempt = |k: &dyn VerifyingKeyDyn| -> Result<()> {
        let data = open()?;
        k.verify_sig(&sig, data)
    };

    let first_err = match attempt(&key.primary_key) {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    for sub in &key.public_subkeys {
        match attempt(&sub.key) {
            Ok(()) => return Ok(()),
            Err(_) => {}
        }
    }
    Err(first_err)
}

fn parse_detached(signature: &[u8]) -> Result<DetachedSignature> {
    let armored = signature.iter().take(64).copied().collect::<Vec<u8>>();
    let looks_armored = String::from_utf8_lossy(&armored).contains("-----BEGIN PGP SIGNATURE");
    let parsed = if looks_armored {
        DetachedSignature::from_armor_single(signature).map(|(s, _)| s)
    } else {
        DetachedSignature::from_bytes(signature)
    };
    parsed.map_err(|e| Error::SignatureInvalid(format!("unreadable signature: {e}")))
}

/// Upper-case hex fingerprints that a detached signature names as its issuer (for tests and diagnostics).
#[cfg(test)]
pub(crate) fn issuer_fingerprints(signature: &[u8]) -> Result<Vec<String>> {
    let sig = parse_detached(signature)?;
    Ok(sig
        .signature
        .issuer_fingerprint()
        .into_iter()
        .map(|f| hex::encode_upper(f.as_bytes()))
        .collect())
}

/// Object-safe shim so primary keys and subkeys can be tried through one closure.
trait VerifyingKeyDyn {
    fn verify_sig<'a>(&self, sig: &DetachedSignature, data: Box<dyn Read + 'a>) -> Result<()>;
}

impl<K: VerifyingKey> VerifyingKeyDyn for K {
    fn verify_sig<'a>(&self, sig: &DetachedSignature, data: Box<dyn Read + 'a>) -> Result<()> {
        sig.signature
            .verify(self, data)
            .map_err(|e| Error::SignatureInvalid(e.to_string()))
    }
}

/// Verifies a cleartext-signed message (`-----BEGIN PGP SIGNED MESSAGE-----`) and returns its text.
pub(crate) fn verify_cleartext(key: &SignedPublicKey, message: &str) -> Result<String> {
    let (msg, _) = CleartextSignedMessage::from_string(message)
        .map_err(|e| Error::SignatureInvalid(format!("unreadable signed message: {e}")))?;
    if msg.verify(key).is_ok() {
        return Ok(msg.signed_text());
    }
    for sub in &key.public_subkeys {
        if msg.verify(&sub.key).is_ok() {
            return Ok(msg.signed_text());
        }
    }
    Err(Error::SignatureInvalid("signature does not match the pinned key".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_embedded_key_matches_its_pinned_fingerprint() {
        for (fp, armored) in EMBEDDED_KEYS {
            parse_key(armored, fp).unwrap_or_else(|e| panic!("{fp}: {e}"));
        }
    }

    #[test]
    fn wrong_fingerprint_is_rejected() {
        let (_, armored) = EMBEDDED_KEYS[0];
        let wrong = "0000000000000000000000000000000000000000";
        assert!(matches!(parse_key(armored, wrong), Err(Error::SignatureInvalid(_))));
    }

    #[test]
    fn fingerprint_normalisation() {
        assert_eq!(
            normalize_fingerprint("27de b156 44c6 B3CF 3BD7 D291 300F 846B A25B AE09"),
            "27DEB15644C6B3CF3BD7D291300F846BA25BAE09"
        );
        assert!(has_embedded_key("27DE B156 44C6 B3CF 3BD7 D291 300F 846B A25B AE09"));
        assert!(!has_embedded_key("00"));
    }

    #[test]
    fn garbage_signature_is_invalid() {
        let key = load_pinned_key("27DEB15644C6B3CF3BD7D291300F846BA25BAE09").unwrap();
        let r = verify_detached(&key, b"not a signature", &|| Ok(Box::new(&b"data"[..])));
        assert!(matches!(r, Err(Error::SignatureInvalid(_))));
        let r = verify_cleartext(&key, "not a message");
        assert!(matches!(r, Err(Error::SignatureInvalid(_))));
    }
}
