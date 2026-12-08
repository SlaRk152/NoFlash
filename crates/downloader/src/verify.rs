//! Integrity and authenticity checks for downloaded ISO images.
//!
//! How an image is checked, from the catalog entry:
//! * `signature` present and the signature file belongs to the ISO itself
//!   (Arch: `archlinux-x86_64.iso.sig`): the OpenPGP signature is verified over the
//!   whole image against the pinned key.
//! * `signature` present and it belongs to a checksum list (Ubuntu, Debian, Mint:
//!   detached; Fedora: clear-signed): the list is verified against the pinned key,
//!   and the digest for the ISO is read from the *verified* text.
//! * `checksum` present: the image must match it too. If both a pinned checksum and a
//!   signed list are present they must agree.
//! * `unsigned_checksums_url` (no signature, no pinned checksum): the official list is
//!   fetched over HTTPS and the entry for the ISO (or a bare digest file) is used.
//! * Neither: there is nothing to verify against, so verification fails
//!   (`Error::Unsupported`) instead of silently passing.
//!
//! A mismatch returns `Error::ChecksumMismatch` / `Error::SignatureInvalid`. The file is
//! left where it is, but the caller must treat it as invalid. A re-download replaces it.

use std::fs::File;
use std::io::Cursor;
use std::path::Path;
use std::time::Duration;

use noflash_core::distro::{Checksum, DistroRelease, SignatureInfo, Verifier};
use noflash_core::progress::{CancelToken, ProgressSink};
use noflash_core::{Error, Result};

use crate::checksums::{Meter, MeteredReader, digest_hex, find_checksum, find_checksum_or_bare, hash_file};
use crate::http::{fetch_small, https_agent};
use crate::openpgp::{load_pinned_key, verify_cleartext, verify_detached};

/// Verifies SHA-256/512 checksums and, when the catalog has one, the OpenPGP signature.
#[derive(Debug, Default)]
pub struct ChecksumVerifier;

/// What must still be checked on the image itself.
struct Plan {
    expected: Option<Checksum>,
    /// Armored or binary signature over the ISO, with the key that must have made it.
    iso_signature: Option<(pgp::composed::SignedPublicKey, Vec<u8>)>,
}

impl Verifier for ChecksumVerifier {
    fn verify(
        &self,
        release: &DistroRelease,
        iso_path: &Path,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<()> {
        cancel.check()?;
        let agent = https_agent(Duration::from_secs(30))?;
        let plan = make_plan(release, &|url| fetch_small(&agent, url))?;
        verify_image(release, iso_path, &plan, progress, cancel)
    }
}

/// True when the signature file belongs to the ISO itself rather than to a checksum list.
pub(crate) fn signs_iso(info: &SignatureInfo, release: &DistroRelease) -> bool {
    let path = info.signature_url.split(['?', '#']).next().unwrap_or("");
    let last = path.rsplit('/').next().unwrap_or("");
    // `<iso>.sig`, not `<iso>.sha256.asc` (openSUSE signs the checksum file).
    !release.iso_file_name.is_empty()
        && last
            .strip_prefix(release.iso_file_name.as_str())
            .is_some_and(|rest| matches!(rest, "" | ".sig" | ".asc" | ".gpg" | ".sign" | ".sign.asc"))
}

/// Fetches and checks the checksum list / signature. `fetch` returns the body of an HTTPS URL.
fn make_plan(release: &DistroRelease, fetch: &dyn Fn(&str) -> Result<Vec<u8>>) -> Result<Plan> {
    let Some(info) = &release.signature else {
        return match (&release.checksum, &release.unsigned_checksums_url) {
            (Some(c), _) => Ok(Plan { expected: Some(c.clone()), iso_signature: None }),
            (None, Some(url)) => {
                // No signature exists: HTTPS to the official host is the only trust anchor.
                let text = utf8(fetch(url)?, url)?;
                let listed = find_checksum_or_bare(&text, &release.iso_file_name).ok_or_else(|| {
                    Error::Network(format!("{url}: no checksum for {}", release.iso_file_name))
                })?;
                Ok(Plan { expected: Some(listed), iso_signature: None })
            }
            (None, None) => Err(Error::Unsupported(format!(
                "{}: no checksum or signature is available to verify the image",
                release.name
            ))),
        };
    };
    let key = load_pinned_key(&info.key_fingerprint)?;

    if signs_iso(info, release) {
        let sig = fetch(&info.signature_url)?;
        let mut expected = release.checksum.clone();
        if expected.is_none() && !info.checksums_url.is_empty() {
            // Unsigned list: only an extra integrity check, the ISO signature is what counts.
            let text = utf8(fetch(&info.checksums_url)?, &info.checksums_url)?;
            expected = find_checksum(&text, &release.iso_file_name);
        }
        return Ok(Plan { expected, iso_signature: Some((key, sig)) });
    }

    let body = utf8(fetch(&info.checksums_url)?, &info.checksums_url)?;
    let signed_text = if body.trim_start().starts_with("-----BEGIN PGP SIGNED MESSAGE-----") {
        verify_cleartext(&key, &body)?
    } else {
        if info.signature_url == info.checksums_url {
            return Err(Error::SignatureInvalid("checksum list is not signed".into()));
        }
        let sig = fetch(&info.signature_url)?;
        let bytes = body.clone().into_bytes();
        verify_detached(&key, &sig, &|| Ok(Box::new(Cursor::new(bytes.clone()))))?;
        body
    };

    let listed = find_signed_entry(&signed_text, &release.iso_file_name).ok_or_else(|| {
        Error::SignatureInvalid(format!(
            "the signed checksum list has no entry for {}",
            release.iso_file_name
        ))
    })?;
    if let Some(pinned) = &release.checksum {
        if pinned != &listed {
            return Err(Error::SignatureInvalid(
                "the pinned checksum disagrees with the signed checksum list".into(),
            ));
        }
    }
    Ok(Plan { expected: Some(listed), iso_signature: None })
}

/// The digest for `file_name` in a verified list. A list with exactly one entry belongs to
/// the image it accompanies even when it names a dated file (openSUSE's `...-Current.iso.sha256`
/// names the `Snapshot...` file).
fn find_signed_entry(text: &str, file_name: &str) -> Option<Checksum> {
    find_checksum(text, file_name).or_else(|| {
        let mut entries = crate::checksums::parse_checksum_list(text);
        (entries.len() == 1).then(|| entries.remove(0).1)
    })
}

fn utf8(bytes: Vec<u8>, url: &str) -> Result<String> {
    String::from_utf8(bytes).map_err(|_| Error::Network(format!("{url}: not a text file")))
}

fn verify_image(
    _release: &DistroRelease,
    iso_path: &Path,
    plan: &Plan,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<()> {
    let size = std::fs::metadata(iso_path)?.len();
    let passes = u64::from(plan.iso_signature.is_some()) + u64::from(plan.expected.is_some());
    let meter = Meter::new(progress, cancel, Some(size.saturating_mul(passes.max(1))));

    if let Some((key, sig)) = &plan.iso_signature {
        meter.set_message("Checking the OpenPGP signature");
        let result = verify_detached(key, sig, &|| {
            Ok(Box::new(MeteredReader::new(File::open(iso_path)?, &meter)))
        });
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        result?;
    }

    if let Some(expected) = &plan.expected {
        meter.set_message("Checking the checksum");
        let actual = hash_file(iso_path, expected, &meter)?;
        if !actual.eq_ignore_ascii_case(digest_hex(expected)) {
            return Err(Error::ChecksumMismatch {
                path: iso_path.to_path_buf(),
                expected: digest_hex(expected).to_string(),
                actual,
            });
        }
    }
    meter.set_message("Image verified");
    meter.finish();
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use noflash_core::distro::Arch;
    use noflash_core::progress::NoProgress;
    use sha2::{Digest, Sha256};

    use super::*;

    const FEDORA_LIST: &str = include_str!("../testdata/fedora45-CHECKSUM");
    const UBUNTU_LIST: &[u8] = include_bytes!("../testdata/ubuntu-26.04.1-SHA256SUMS");
    const UBUNTU_SIG: &[u8] = include_bytes!("../testdata/ubuntu-26.04.1-SHA256SUMS.gpg");
    const MINT_LIST: &[u8] = include_bytes!("../testdata/mint-22.3-sha256sum.txt");
    const MINT_SIG: &[u8] = include_bytes!("../testdata/mint-22.3-sha256sum.txt.gpg");
    const UBUNTU_FP: &str = "843938DF228D22F7B3742BC0D94AA3F0EFE21092";
    const FEDORA_FP: &str = "4F50A6114CD5C6976A7F1179655A4B02F577861E";
    const MINT_FP: &str = "27DEB15644C6B3CF3BD7D291300F846BA25BAE09";

    fn release(file: &str, info: Option<SignatureInfo>, checksum: Option<Checksum>) -> DistroRelease {
        DistroRelease {
            id: "t".into(),
            name: "Test".into(),
            version: "1".into(),
            arch: Arch::X86_64,
            iso_url: format!("https://example.org/{file}"),
            iso_file_name: file.into(),
            checksum,
            unsigned_checksums_url: None,
            secure_boot: noflash_core::distro::SecureBootSupport::Unknown,
            signature: info,
            size_bytes: None,
            homepage: "https://example.org".into(),
            summary: String::new(),
        }
    }

    fn info(list: &str, sig: &str, fp: &str) -> SignatureInfo {
        SignatureInfo {
            checksums_url: list.into(),
            signature_url: sig.into(),
            key_fingerprint: fp.into(),
        }
    }

    fn fake_fetch<'a>(files: &'a [(&'a str, Vec<u8>)]) -> impl Fn(&str) -> Result<Vec<u8>> + 'a {
        move |url| {
            files
                .iter()
                .find(|(u, _)| *u == url)
                .map(|(_, b)| b.clone())
                .ok_or_else(|| Error::Network(format!("unexpected fetch {url}")))
        }
    }

    fn temp_file(name: &str, data: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("noflash-verify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, data).unwrap();
        p
    }

    #[test]
    fn clearsigned_list_fedora() {
        let name = "Fedora-Workstation-Live-45-1.4.x86_64.iso";
        let r = release(name, Some(info("https://x/CHECKSUM", "https://x/CHECKSUM", FEDORA_FP)), None);
        let files = [("https://x/CHECKSUM", FEDORA_LIST.as_bytes().to_vec())];
        let plan = make_plan(&r, &fake_fetch(&files)).unwrap();
        assert_eq!(
            plan.expected,
            Some(Checksum::Sha256(
                "68338c6bfe4f0d64151f2e47efe9f44a8855ad05b460e56b844fb3fa2c9a3beb".into()
            ))
        );
    }

    #[test]
    fn tampered_clearsigned_list_is_rejected() {
        let name = "Fedora-Workstation-Live-45-1.4.x86_64.iso";
        let r = release(name, Some(info("https://x/CHECKSUM", "https://x/CHECKSUM", FEDORA_FP)), None);
        let evil = FEDORA_LIST.replace("68338c6b", "00000000");
        let files = [("https://x/CHECKSUM", evil.into_bytes())];
        let err = make_plan(&r, &fake_fetch(&files)).err().expect("must fail");
        assert!(matches!(err, Error::SignatureInvalid(_)), "{err:?}");
    }

    #[test]
    fn detached_signature_ubuntu_and_mint() {
        let r = release(
            "ubuntu-26.04.1-desktop-amd64.iso",
            Some(info("https://x/SHA256SUMS", "https://x/SHA256SUMS.gpg", UBUNTU_FP)),
            None,
        );
        let files = [
            ("https://x/SHA256SUMS", UBUNTU_LIST.to_vec()),
            ("https://x/SHA256SUMS.gpg", UBUNTU_SIG.to_vec()),
        ];
        let plan = make_plan(&r, &fake_fetch(&files)).unwrap();
        assert!(matches!(plan.expected, Some(Checksum::Sha256(ref h)) if h.starts_with("601e30fb")));

        let r = release(
            "linuxmint-22.3-cinnamon-64bit.iso",
            Some(info("https://x/sha256sum.txt", "https://x/sha256sum.txt.gpg", MINT_FP)),
            None,
        );
        let files = [
            ("https://x/sha256sum.txt", MINT_LIST.to_vec()),
            ("https://x/sha256sum.txt.gpg", MINT_SIG.to_vec()),
        ];
        let plan = make_plan(&r, &fake_fetch(&files)).unwrap();
        assert!(matches!(plan.expected, Some(Checksum::Sha256(ref h)) if h.starts_with("a081ab20")));
    }

    #[test]
    fn detached_signature_with_modified_list_or_wrong_key_fails() {
        let r = release(
            "ubuntu-26.04.1-desktop-amd64.iso",
            Some(info("https://x/SHA256SUMS", "https://x/SHA256SUMS.gpg", UBUNTU_FP)),
            None,
        );
        let mut evil = UBUNTU_LIST.to_vec();
        evil[0] = if evil[0] == b'0' { b'1' } else { b'0' };
        let files = [("https://x/SHA256SUMS", evil), ("https://x/SHA256SUMS.gpg", UBUNTU_SIG.to_vec())];
        let err = make_plan(&r, &fake_fetch(&files)).err().expect("must fail");
        assert!(matches!(err, Error::SignatureInvalid(_)), "{err:?}");

        // Right list and signature, but the catalog pins a different (Mint) key.
        let r = release(
            "ubuntu-26.04.1-desktop-amd64.iso",
            Some(info("https://x/SHA256SUMS", "https://x/SHA256SUMS.gpg", MINT_FP)),
            None,
        );
        let files = [
            ("https://x/SHA256SUMS", UBUNTU_LIST.to_vec()),
            ("https://x/SHA256SUMS.gpg", UBUNTU_SIG.to_vec()),
        ];
        let err = make_plan(&r, &fake_fetch(&files)).err().expect("must fail");
        assert!(matches!(err, Error::SignatureInvalid(_)), "{err:?}");
    }

    #[test]
    fn pinned_checksum_must_agree_with_signed_list() {
        let r = release(
            "ubuntu-26.04.1-desktop-amd64.iso",
            Some(info("https://x/SHA256SUMS", "https://x/SHA256SUMS.gpg", UBUNTU_FP)),
            Some(Checksum::Sha256("0".repeat(64))),
        );
        let files = [
            ("https://x/SHA256SUMS", UBUNTU_LIST.to_vec()),
            ("https://x/SHA256SUMS.gpg", UBUNTU_SIG.to_vec()),
        ];
        assert!(matches!(
            make_plan(&r, &fake_fetch(&files)).err(),
            Some(Error::SignatureInvalid(_))
        ));
    }

    #[test]
    fn signature_over_the_iso_itself() {
        // The Ubuntu list file stands in for an "ISO" signed directly (the Arch layout).
        let r = release(
            "SHA256SUMS",
            Some(info("", "https://x/SHA256SUMS.gpg", UBUNTU_FP)),
            None,
        );
        assert!(signs_iso(r.signature.as_ref().unwrap(), &r));
        let files = [("https://x/SHA256SUMS.gpg", UBUNTU_SIG.to_vec())];
        let plan = make_plan(&r, &fake_fetch(&files)).unwrap();
        assert!(plan.iso_signature.is_some() && plan.expected.is_none());

        let good = temp_file("SHA256SUMS", UBUNTU_LIST);
        verify_image(&r, &good, &plan, &NoProgress, &CancelToken::new()).unwrap();

        let mut bad_bytes = UBUNTU_LIST.to_vec();
        bad_bytes[3] ^= 1;
        let bad = temp_file("SHA256SUMS-bad", &bad_bytes);
        let err = verify_image(&r, &bad, &plan, &NoProgress, &CancelToken::new()).unwrap_err();
        assert!(matches!(err, Error::SignatureInvalid(_)), "{err:?}");

        let cancel = CancelToken::new();
        cancel.cancel();
        let err = verify_image(&r, &good, &plan, &NoProgress, &cancel).unwrap_err();
        assert!(matches!(err, Error::Cancelled), "{err:?}");
    }

    #[test]
    fn arch_signature_file_names_the_pinned_key() {
        let sig = include_bytes!("../testdata/arch-iso.sig");
        let parsed = crate::openpgp::issuer_fingerprints(sig).unwrap();
        assert!(parsed.contains(&"3E80CA1A8B89F69CBA57D98A76A5EF9054449A5C".to_string()), "{parsed:?}");
    }

    #[test]
    fn checksum_only_paths() {
        let data = b"hello iso";
        let p = temp_file("hello.iso", data);
        let good = hex::encode(Sha256::digest(data));
        let r = release("hello.iso", None, Some(Checksum::Sha256(good.to_uppercase())));
        let plan = make_plan(&r, &fake_fetch(&[])).unwrap();
        verify_image(&r, &p, &plan, &NoProgress, &CancelToken::new()).unwrap();

        let r = release("hello.iso", None, Some(Checksum::Sha256("0".repeat(64))));
        let plan = make_plan(&r, &fake_fetch(&[])).unwrap();
        match verify_image(&r, &p, &plan, &NoProgress, &CancelToken::new()) {
            Err(Error::ChecksumMismatch { actual, .. }) => assert_eq!(actual, good),
            other => panic!("{other:?}"),
        }

        let r = release("hello.iso", None, None);
        assert!(matches!(make_plan(&r, &fake_fetch(&[])).err(), Some(Error::Unsupported(_))));
    }

    /// Fetches every catalog entry's checksum list and signature from the official sites and
    /// checks them against the pinned keys (the ISO itself is not downloaded; Arch is skipped
    /// because its signature covers the whole image). Run with `cargo test -- --ignored`.
    #[test]
    #[ignore = "network"]
    fn live_checksum_lists_verify_against_pinned_keys() {
        use noflash_core::distro::DistroCatalog;
        let agent = https_agent(Duration::from_secs(30)).unwrap();
        for r in crate::BuiltinCatalog::default().releases().unwrap() {
            if r.signature.as_ref().is_some_and(|s| signs_iso(s, &r)) {
                continue;
            }
            let plan = make_plan(&r, &|u| fetch_small(&agent, u)).unwrap_or_else(|e| panic!("{}: {e}", r.id));
            if r.signature.is_none() {
                println!("{} unsigned list ok", r.id);
            }
            assert!(plan.expected.is_some(), "{}", r.id);
            println!("{} ok: {:?}", r.id, plan.expected);
        }
    }

    #[test]
    fn unsigned_checksum_list_and_bare_hash() {
        let h = "ab".repeat(32);
        let mut r = release("x.iso", None, None);
        r.unsigned_checksums_url = Some("https://x/sums".into());
        let files = [("https://x/sums", format!("{} other.iso
{h} *x.iso
", "cd".repeat(32)).into_bytes())];
        let plan = make_plan(&r, &fake_fetch(&files)).unwrap();
        assert_eq!(plan.expected, Some(Checksum::Sha256(h.clone())));

        let files = [("https://x/sums", format!("{}
", h.to_uppercase()).into_bytes())];
        let plan = make_plan(&r, &fake_fetch(&files)).unwrap();
        assert_eq!(plan.expected, Some(Checksum::Sha256(h.clone())));

        // A multi-entry list without our file must not be taken for a bare hash.
        let files = [("https://x/sums", format!("{h}  a.iso
{h}  b.iso
").into_bytes())];
        assert!(make_plan(&r, &fake_fetch(&files)).is_err());
        assert!(make_plan(&r, &fake_fetch(&[])).is_err());

        // A pinned checksum wins and nothing is fetched.
        r.checksum = Some(Checksum::Sha256("0".repeat(64)));
        assert!(make_plan(&r, &fake_fetch(&[])).is_ok());
    }

    #[test]
    fn opensuse_signed_single_entry_list() {
        let r = release(
            "openSUSE-Tumbleweed-KDE-Live-x86_64-Current.iso",
            Some(info(
                "https://x/Current.iso.sha256",
                "https://x/openSUSE-Tumbleweed-KDE-Live-x86_64-Current.iso.sha256.asc",
                "AD485664E901B867051AB15F35A2F86E29B700A4",
            )),
            None,
        );
        assert!(!signs_iso(r.signature.as_ref().unwrap(), &r));
        let files = [
            ("https://x/Current.iso.sha256", include_bytes!("../testdata/tumbleweed-kde-live.sha256").to_vec()),
            (
                "https://x/openSUSE-Tumbleweed-KDE-Live-x86_64-Current.iso.sha256.asc",
                include_bytes!("../testdata/tumbleweed-kde-live.sha256.asc").to_vec(),
            ),
        ];
        let plan = make_plan(&r, &fake_fetch(&files)).unwrap();
        assert!(matches!(plan.expected, Some(Checksum::Sha256(ref h)) if h.starts_with("a9ac5e95")));
        let mut evil = files.clone();
        evil[0].1[0] = b'b';
        assert!(matches!(make_plan(&r, &fake_fetch(&evil)).err(), Some(Error::SignatureInvalid(_))));
    }

    #[test]
    fn kubuntu_and_kali_lists() {
        let r = release(
            "kubuntu-26.04.1-desktop-amd64.iso",
            Some(info("https://x/S", "https://x/S.gpg", UBUNTU_FP)),
            None,
        );
        let files = [
            ("https://x/S", include_bytes!("../testdata/kubuntu-26.04.1-SHA256SUMS").to_vec()),
            ("https://x/S.gpg", include_bytes!("../testdata/kubuntu-26.04.1-SHA256SUMS.gpg").to_vec()),
        ];
        let plan = make_plan(&r, &fake_fetch(&files)).unwrap();
        assert!(matches!(plan.expected, Some(Checksum::Sha256(ref h)) if h.starts_with("831e4d4b")));

        let r = release(
            "kali-linux-2026.3-installer-amd64.iso",
            Some(info("https://x/S", "https://x/S.gpg", "827C8569F2518CC677FECA1AED65462EC8D5E4C5")),
            None,
        );
        let files = [
            ("https://x/S", include_bytes!("../testdata/kali-2026.3-SHA256SUMS").to_vec()),
            ("https://x/S.gpg", include_bytes!("../testdata/kali-2026.3-SHA256SUMS.gpg").to_vec()),
        ];
        let plan = make_plan(&r, &fake_fetch(&files)).unwrap();
        assert!(matches!(plan.expected, Some(Checksum::Sha256(ref h)) if h.starts_with("db9cbed3")));
    }

    #[test]
    fn signs_iso_detection() {
        let r = release("archlinux-x86_64.iso", None, None);
        let arch = info("https://a/sha256sums.txt", "https://a/iso/latest/archlinux-x86_64.iso.sig", "");
        assert!(signs_iso(&arch, &r));
        let list = info("https://a/SHA256SUMS", "https://a/SHA256SUMS.gpg", "");
        assert!(!signs_iso(&list, &r));
        let sums = info("https://a/x", "https://a/archlinux-x86_64.iso.sha256.asc", "");
        assert!(!signs_iso(&sums, &r));
    }
}
