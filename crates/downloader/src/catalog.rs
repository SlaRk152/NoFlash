//! The built-in list of popular distributions (x86_64 only, official sources only).
//!
//! Adding a distribution: write one `fn xyz() -> DistroRelease` with the pinned data,
//! optionally one `fn xyz_refresh(&mut DistroRelease, &str)` that updates it from the
//! official listing, and add one line to `SPECS`. If it is signed, put the public key
//! in `keys/` and register it in `openpgp.rs` (the pinned fingerprint is the trust anchor).
//!
//! Where each fingerprint was confirmed (all checked on 2026-12-09, all keys were
//! additionally checked to have exactly this fingerprint by a unit test):
//! * Arch Linux, 3E80CA1A8B89F69CBA57D98A76A5EF9054449A5C: https://archlinux.org/download/
//!   (the "PGP signature" instructions of release 2026.12.01).
//! * Fedora 45, 4F50A6114CD5C6976A7F1179655A4B02F577861E: https://fedoraproject.org/security
//!   (keys list). The issuer fingerprint inside the signature of the Fedora 45 Workstation
//!   CHECKSUM file carries the same value.
//! * Ubuntu CD image signing key (2012), 843938DF228D22F7B3742BC0D94AA3F0EFE21092:
//!   https://ubuntu.com/tutorials/how-to-verify-ubuntu. The signature of
//!   releases.ubuntu.com/26.04.1/SHA256SUMS.gpg names this key as its issuer.
//! * Debian CD signing key (2011), DF9B9C49EAA9298432589D76DA87E80D6294BE9B:
//!   https://www.debian.org/CD/verify (list of CD signing keys).
//! * Linux Mint, 27DEB15644C6B3CF3BD7D291300F846BA25BAE09:
//!   https://linuxmint-installation-guide.readthedocs.io/en/latest/verify.html.

use std::time::Duration;

use noflash_core::distro::{Arch, DistroCatalog, DistroRelease, SignatureInfo};
use noflash_core::Result;

use crate::http::{fetch_small, https_agent};

/// How to update a pinned entry from an official listing.
struct Refresh {
    /// Official checksum list (or listing) that names the newest image.
    list_url: &'static str,
    /// Updates the release from the text of `list_url`; returns `None` if nothing usable was found.
    apply: fn(&mut DistroRelease, &str) -> Option<()>,
}

struct Spec {
    build: fn() -> DistroRelease,
    refresh: Option<Refresh>,
}

fn specs() -> Vec<Spec> {
    vec![
        Spec { build: ubuntu_lts, refresh: Some(Refresh { list_url: "https://releases.ubuntu.com/26.04/SHA256SUMS", apply: ubuntu_refresh }) },
        Spec { build: fedora_workstation, refresh: None },
        Spec { build: linux_mint_cinnamon, refresh: None },
        Spec { build: debian_live_gnome, refresh: Some(Refresh { list_url: "https://cdimage.debian.org/debian-cd/current-live/amd64/iso-hybrid/SHA256SUMS", apply: debian_live_refresh }) },
        Spec { build: debian_netinst, refresh: Some(Refresh { list_url: "https://cdimage.debian.org/debian-cd/current/amd64/iso-cd/SHA256SUMS", apply: debian_netinst_refresh }) },
        Spec { build: arch_linux, refresh: Some(Refresh { list_url: "https://archlinux.org/iso/latest/sha256sums.txt", apply: arch_refresh }) },
    ]
}

/// The built-in list of popular distributions.
///
/// `BuiltinCatalog::default()` is offline: it returns the pinned entries.
/// `BuiltinCatalog::online()` additionally asks the official sites for the newest
/// version and falls back to the pinned entry for anything it cannot reach.
#[derive(Debug, Default)]
pub struct BuiltinCatalog {
    refresh_online: bool,
}

impl BuiltinCatalog {
    pub fn online() -> Self {
        Self { refresh_online: true }
    }
}

impl DistroCatalog for BuiltinCatalog {
    fn releases(&self) -> Result<Vec<DistroRelease>> {
        let agent = if self.refresh_online { https_agent(Duration::from_secs(8)).ok() } else { None };
        let mut out = Vec::new();
        for spec in specs() {
            let mut release = (spec.build)();
            if let (Some(agent), Some(refresh)) = (&agent, &spec.refresh) {
                let mut updated = release.clone();
                let ok = fetch_small(agent, refresh.list_url)
                    .ok()
                    .and_then(|b| String::from_utf8(b).ok())
                    .and_then(|text| (refresh.apply)(&mut updated, &text));
                if ok.is_some() {
                    release = updated;
                }
            }
            out.push(release);
        }
        Ok(out)
    }
}

fn sig(checksums_url: &str, signature_url: &str, fingerprint: &str) -> Option<SignatureInfo> {
    Some(SignatureInfo {
        checksums_url: checksums_url.into(),
        signature_url: signature_url.into(),
        key_fingerprint: fingerprint.into(),
    })
}

// ---------------------------------------------------------------- Ubuntu

const UBUNTU_FP: &str = "843938DF228D22F7B3742BC0D94AA3F0EFE21092";

fn ubuntu_release(version: &str, size: Option<u64>) -> DistroRelease {
    let dir = format!("https://releases.ubuntu.com/{version}");
    let file = format!("ubuntu-{version}-desktop-amd64.iso");
    DistroRelease {
        id: "ubuntu-desktop-lts".into(),
        name: "Ubuntu Desktop (LTS)".into(),
        version: version.into(),
        arch: Arch::X86_64,
        iso_url: format!("{dir}/{file}"),
        iso_file_name: file,
        checksum: None,
        unsigned_checksums_url: None,
        signature: sig(&format!("{dir}/SHA256SUMS"), &format!("{dir}/SHA256SUMS.gpg"), UBUNTU_FP),
        size_bytes: size,
        homepage: "https://ubuntu.com/desktop".into(),
        summary: "Popular, beginner-friendly desktop with long-term support.".into(),
    }
}

fn ubuntu_lts() -> DistroRelease {
    // Verified 2026-12-09: https://releases.ubuntu.com/26.04.1/ (6482409472 bytes).
    ubuntu_release("26.04.1", Some(6_482_409_472))
}

/// Picks the newest `ubuntu-26.04[.N]-desktop-amd64.iso` from the 26.04 series list.
fn ubuntu_refresh(r: &mut DistroRelease, list: &str) -> Option<()> {
    let best = crate::checksums::parse_checksum_list(list)
        .into_iter()
        .filter_map(|(name, _)| {
            let v = name.strip_prefix("ubuntu-")?.strip_suffix("-desktop-amd64.iso")?;
            Some((version_key(v)?, v.to_string()))
        })
        .max()?;
    if best.1 == r.version {
        return Some(());
    }
    *r = ubuntu_release(&best.1, None);
    Some(())
}

// ---------------------------------------------------------------- Fedora

fn fedora_workstation() -> DistroRelease {
    // Fedora signs a CHECKSUM file per compose with a per-release key (a clear-signed
    // text), so the version is pinned together with its key. Verified 2026-12-09 on
    // https://fedoraproject.org/workstation/download and releases.json.
    let dir = "https://dl.fedoraproject.org/pub/fedora/linux/releases/45/Workstation/x86_64/iso";
    let checksum_url = format!("{dir}/Fedora-Workstation-45-1.4-x86_64-CHECKSUM");
    DistroRelease {
        id: "fedora-workstation".into(),
        name: "Fedora Workstation".into(),
        version: "45".into(),
        arch: Arch::X86_64,
        iso_url: format!("{dir}/Fedora-Workstation-Live-45-1.4.x86_64.iso"),
        iso_file_name: "Fedora-Workstation-Live-45-1.4.x86_64.iso".into(),
        checksum: None,
        unsigned_checksums_url: None,
        signature: sig(&checksum_url, &checksum_url, "4F50A6114CD5C6976A7F1179655A4B02F577861E"),
        size_bytes: Some(2_925_092_864),
        homepage: "https://fedoraproject.org/workstation/".into(),
        summary: "Clean GNOME desktop with up-to-date software, from the Fedora Project.".into(),
    }
}

// ---------------------------------------------------------------- Linux Mint

fn linux_mint_cinnamon() -> DistroRelease {
    // Verified 2026-12-09 on https://www.linuxmint.com/edition.php?id=326 (22.3 "Zena").
    let dir = "https://pub.linuxmint.io/stable/22.3";
    DistroRelease {
        id: "linuxmint-cinnamon".into(),
        name: "Linux Mint Cinnamon".into(),
        version: "22.3".into(),
        arch: Arch::X86_64,
        iso_url: format!("{dir}/linuxmint-22.3-cinnamon-64bit.iso"),
        iso_file_name: "linuxmint-22.3-cinnamon-64bit.iso".into(),
        checksum: None,
        unsigned_checksums_url: None,
        signature: sig(
            &format!("{dir}/sha256sum.txt"),
            &format!("{dir}/sha256sum.txt.gpg"),
            "27DEB15644C6B3CF3BD7D291300F846BA25BAE09",
        ),
        size_bytes: Some(3_091_660_800),
        homepage: "https://linuxmint.com".into(),
        summary: "Familiar, Windows-like desktop that works out of the box.".into(),
    }
}

// ---------------------------------------------------------------- Debian

const DEBIAN_FP: &str = "DF9B9C49EAA9298432589D76DA87E80D6294BE9B";

fn debian_live_release(version: &str) -> DistroRelease {
    let dir = "https://cdimage.debian.org/debian-cd/current-live/amd64/iso-hybrid";
    let file = format!("debian-live-{version}-amd64-gnome.iso");
    DistroRelease {
        id: "debian-live-gnome".into(),
        name: "Debian Live (GNOME)".into(),
        version: version.into(),
        arch: Arch::X86_64,
        iso_url: format!("{dir}/{file}"),
        iso_file_name: file,
        checksum: None,
        unsigned_checksums_url: None,
        signature: sig(&format!("{dir}/SHA256SUMS"), &format!("{dir}/SHA256SUMS.sign"), DEBIAN_FP),
        size_bytes: None,
        homepage: "https://www.debian.org".into(),
        summary: "Stable, community-run system. Live image with the GNOME desktop.".into(),
    }
}

fn debian_live_gnome() -> DistroRelease {
    // Verified 2026-12-09: https://cdimage.debian.org/debian-cd/current-live/amd64/iso-hybrid/
    debian_live_release("13.8.0")
}

fn debian_live_refresh(r: &mut DistroRelease, list: &str) -> Option<()> {
    let v = newest_between(list, "debian-live-", "-amd64-gnome.iso")?;
    *r = debian_live_release(&v);
    Some(())
}

fn debian_netinst_release(version: &str) -> DistroRelease {
    let dir = "https://cdimage.debian.org/debian-cd/current/amd64/iso-cd";
    let file = format!("debian-{version}-amd64-netinst.iso");
    DistroRelease {
        id: "debian-netinst".into(),
        name: "Debian (network install)".into(),
        version: version.into(),
        arch: Arch::X86_64,
        iso_url: format!("{dir}/{file}"),
        iso_file_name: file,
        checksum: None,
        unsigned_checksums_url: None,
        signature: sig(&format!("{dir}/SHA256SUMS"), &format!("{dir}/SHA256SUMS.sign"), DEBIAN_FP),
        size_bytes: None,
        homepage: "https://www.debian.org".into(),
        summary: "Small Debian installer that downloads packages during installation.".into(),
    }
}

fn debian_netinst() -> DistroRelease {
    // Verified 2026-12-09: https://cdimage.debian.org/debian-cd/current/amd64/iso-cd/
    debian_netinst_release("13.8.0")
}

fn debian_netinst_refresh(r: &mut DistroRelease, list: &str) -> Option<()> {
    let v = newest_between(list, "debian-", "-amd64-netinst.iso")?;
    *r = debian_netinst_release(&v);
    Some(())
}

// ---------------------------------------------------------------- Arch Linux

fn arch_linux() -> DistroRelease {
    // Arch publishes a stable "latest" alias next to the dated files. The ISO itself is
    // signed (archlinux-x86_64.iso.sig). Verified 2026-12-09 on https://archlinux.org/download/.
    DistroRelease {
        id: "arch-linux".into(),
        name: "Arch Linux".into(),
        version: "latest".into(),
        arch: Arch::X86_64,
        iso_url: "https://geo.mirror.pkgbuild.com/iso/latest/archlinux-x86_64.iso".into(),
        iso_file_name: "archlinux-x86_64.iso".into(),
        checksum: None,
        unsigned_checksums_url: None,
        signature: sig(
            "https://archlinux.org/iso/latest/sha256sums.txt",
            "https://archlinux.org/iso/latest/archlinux-x86_64.iso.sig",
            "3E80CA1A8B89F69CBA57D98A76A5EF9054449A5C",
        ),
        size_bytes: None,
        homepage: "https://archlinux.org".into(),
        summary: "Rolling release for experienced users. Command-line installer.".into(),
    }
}

/// Reads the release date out of the dated file name in `sha256sums.txt`.
fn arch_refresh(r: &mut DistroRelease, list: &str) -> Option<()> {
    let v = newest_between(list, "archlinux-", "-x86_64.iso")?;
    r.version = v;
    Some(())
}

// ---------------------------------------------------------------- helpers

/// Dotted numeric version (`26.04.1`) as a comparable key.
fn version_key(v: &str) -> Option<Vec<u32>> {
    let parts: Option<Vec<u32>> = v.split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| !p.is_empty())
}

/// Finds the highest dotted-numeric version `V` in names of the form `prefix V suffix`.
fn newest_between(list: &str, prefix: &str, suffix: &str) -> Option<String> {
    crate::checksums::parse_checksum_list(list)
        .into_iter()
        .filter_map(|(name, _)| {
            let v = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
            Some((version_key(v)?, v.to_string()))
        })
        .max()
        .map(|(_, v)| v)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn all() -> Vec<DistroRelease> {
        BuiltinCatalog::default().releases().unwrap()
    }

    #[test]
    fn ids_are_unique_and_names_nonempty() {
        let releases = all();
        assert!(releases.len() >= 5);
        let ids: HashSet<_> = releases.iter().map(|r| r.id.clone()).collect();
        assert_eq!(ids.len(), releases.len());
        for r in &releases {
            assert!(!r.name.is_empty() && !r.version.is_empty() && !r.summary.is_empty(), "{}", r.id);
            assert_eq!(r.arch, Arch::X86_64);
            assert!(!r.name.to_lowercase().contains("windows"));
        }
    }

    #[test]
    fn every_url_is_https_and_file_name_matches() {
        for r in all() {
            let mut urls = vec![r.iso_url.clone(), r.homepage.clone()];
            if let Some(s) = &r.signature {
                urls.push(s.checksums_url.clone());
                urls.push(s.signature_url.clone());
            }
            for u in urls {
                assert!(u.starts_with("https://"), "{}: {u}", r.id);
            }
            assert!(r.iso_url.ends_with(&format!("/{}", r.iso_file_name)), "{}", r.id);
            assert!(!r.iso_file_name.contains(['/', '\\']), "{}", r.id);
        }
    }

    #[test]
    fn every_release_can_be_verified() {
        for r in all() {
            let s = r.signature.as_ref().unwrap_or_else(|| panic!("{} has no signature", r.id));
            assert_eq!(s.key_fingerprint.len(), 40, "{}", r.id);
            assert!(crate::openpgp::has_embedded_key(&s.key_fingerprint), "{}", r.id);
            if !crate::verify::signs_iso(s, &r) {
                assert!(!s.checksums_url.is_empty(), "{}", r.id);
            }
        }
    }

    #[test]
    fn refresh_rules() {
        let mut r = debian_live_gnome();
        let h = "a".repeat(64);
        let list = format!(
            "{h}  debian-live-13.9.0-amd64-gnome.iso\n{h}  debian-live-13.10.0-amd64-gnome.iso\n{h}  debian-live-13.10.0-amd64-kde.iso\n"
        );
        debian_live_refresh(&mut r, &list).unwrap();
        assert_eq!(r.version, "13.10.0");
        assert!(r.iso_url.ends_with("/debian-live-13.10.0-amd64-gnome.iso"));
        assert!(debian_live_refresh(&mut r, "nothing useful").is_none());

        let mut r = debian_netinst();
        let list = format!("{h}  debian-edu-13.9.0-amd64-netinst.iso\n{h}  debian-13.9.0-amd64-netinst.iso\n");
        debian_netinst_refresh(&mut r, &list).unwrap();
        assert_eq!(r.version, "13.9.0");

        let mut r = ubuntu_lts();
        let list = format!("{h} *ubuntu-26.04-desktop-amd64.iso\n{h} *ubuntu-26.04.2-desktop-amd64.iso\n{h} *ubuntu-26.04.1-live-server-amd64.iso\n");
        ubuntu_refresh(&mut r, &list).unwrap();
        assert_eq!(r.version, "26.04.2");
        assert_eq!(r.iso_url, "https://releases.ubuntu.com/26.04.2/ubuntu-26.04.2-desktop-amd64.iso");
        assert_eq!(r.signature.as_ref().unwrap().signature_url, "https://releases.ubuntu.com/26.04.2/SHA256SUMS.gpg");

        let mut r = arch_linux();
        let list = format!("{h}  archlinux-2027.01.01-x86_64.iso\n{h}  archlinux-x86_64.iso\n{h}  archlinux-bootstrap-2027.01.01-x86_64.tar.zst\n");
        arch_refresh(&mut r, &list).unwrap();
        assert_eq!(r.version, "2027.01.01");
        assert_eq!(r.iso_file_name, "archlinux-x86_64.iso");
    }

    /// Hits the official sites to refresh versions. Run with `cargo test -- --ignored`.
    #[test]
    #[ignore = "network"]
    fn online_refresh_works() {
        let releases = BuiltinCatalog::online().releases().unwrap();
        for r in releases {
            println!("{} {} {}", r.id, r.version, r.iso_url);
        }
    }
}
