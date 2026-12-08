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
//!
//! Added 2026-12-08 (the key blocks are in `keys/`; each unit-tested against its fingerprint):
//! * Omarchy, 40DFB630FF42BCFFB047046CF0134EE680CAC571: README of
//!   https://github.com/omacom-io/omarchy-iso; key from keys.openpgp.org (UID pkgs@omarchy.org).
//! * CachyOS, 882DCFE48E2051D48E2562ABF3B607488DB35A47: the official wiki
//!   (https://wiki.cachyos.org/cachyos_basic/download/) imports key F3B607488DB35A47, which is
//!   the tail of this fingerprint; the issuer fingerprint inside
//!   cachyos-desktop-linux-261123.iso.sig is the same, and keys.openpgp.org lists it for
//!   admin@cachyos.org.
//! * EndeavourOS, 8F43FC374CD4CEEA19CEE323E3D8752ACDF595A1 (Johannes Kamprad): the download
//!   page (https://endeavouros.com/latest-release/) tells users to import key CDF595A1, the tail
//!   of this fingerprint; the issuer fingerprint in EndeavourOS_Titan-Nova-2026.08.15.iso.sig
//!   is the same and keys.openpgp.org holds that key.
//! * Manjaro Build Server, 3B794DE6D4320FCE594F4171279E7CF5D8D56EC8: the Manjaro forum guide
//!   https://forum.manjaro.org/t/root-tip-how-to-forum-mini-guide-to-verify-iso-signature/146680
//!   (gpg --recv-keys of this fingerprint); same issuer fingerprint in the .iso.sig of
//!   manjaro-kde-26.1.0; keys.openpgp.org has it for build@manjaro.org.
//! * openSUSE Project Signing Key (2022), AD485664E901B867051AB15F35A2F86E29B700A4: the key is
//!   served by openSUSE itself (https://download.opensuse.org/tumbleweed/repo/oss/repodata/repomd.xml.key);
//!   it is the issuer of Tumbleweed-*-Current.iso.sha256.asc.
//! * Kali Linux archive key (2025), 827C8569F2518CC677FECA1AED65462EC8D5E4C5:
//!   https://www.kali.org/docs/introduction/download-official-kali-linux-images/ and
//!   https://archive.kali.org/archive-key.asc; issuer of cdimage.kali.org/current/SHA256SUMS.gpg.
//! * Kubuntu uses the Ubuntu CD key above (issuer of cdimage.ubuntu.com/kubuntu/.../SHA256SUMS.gpg).
//!
//! Without any signature (HTTPS to the official host is the trust anchor): NixOS
//! (.iso.sha256 next to the image), Pop!_OS (SHA256SUMS in the build directory), Bazzite
//! (-CHECKSUM file). Pinned checksums copied from the vendor's official pages: Zorin OS
//! (https://help.zorin.com/docs/getting-started/check-the-integrity-of-your-copy-of-zorin-os/)
//! and elementary OS (https://elementary.io/docs/installation).
//!
//! Added 2026-12-09 (gaming), both without a signature (HTTPS to the official host plus the
//! vendor's checksum file next to the image): Nobara (https://nobaraproject.org/download-nobara/
//! links the Desktop ISO and its .sha256sum on nobara-images.nobaraproject.org; no GPG info
//! is published there) and Garuda Dr460nized Gaming (the official ISO release announcement
//! https://forum.garudalinux.org/t/iso-release-260115/47118 links
//! iso.builds.garudalinux.org/iso/latest/garuda/dr460nized-gaming/latest.iso; the ISO
//! directory has a .sha256 and no signature). ChimeraOS was left out: its last install media
//! (2025-04-21) is a ~0.9 GB installer that downloads the system, so it is stale and not offline.

use std::time::Duration;

use noflash_core::distro::{Arch, Checksum, DistroCatalog, DistroRelease, SecureBootSupport, SignatureInfo};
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
        Spec { build: omarchy, refresh: Some(Refresh { list_url: "https://api.github.com/repos/omacom/omarchy/releases/latest", apply: omarchy_refresh }) },
        Spec { build: nixos_graphical, refresh: Some(Refresh { list_url: "https://channels.nixos.org/nixos-26.11/latest-nixos-graphical-x86_64-linux.iso.sha256", apply: nixos_refresh }) },
        Spec { build: nixos_minimal, refresh: Some(Refresh { list_url: "https://channels.nixos.org/nixos-26.11/latest-nixos-minimal-x86_64-linux.iso.sha256", apply: nixos_minimal_refresh }) },
        Spec { build: cachyos, refresh: Some(Refresh { list_url: "https://cachyos.org/download/", apply: cachyos_refresh }) },
        Spec { build: endeavouros, refresh: Some(Refresh { list_url: "https://mirror.moson.org/endeavouros/iso/", apply: endeavouros_refresh }) },
        Spec { build: manjaro_kde, refresh: None },
        Spec { build: pop_os, refresh: Some(Refresh { list_url: "https://api.pop-os.org/builds/26.04/generic?arch=amd64", apply: pop_refresh }) },
        Spec { build: bazzite_kde, refresh: None },
        Spec { build: nobara_desktop, refresh: Some(Refresh { list_url: "https://nobaraproject.org/download-nobara/", apply: nobara_refresh }) },
        Spec { build: garuda_gaming, refresh: Some(Refresh { list_url: "https://iso.builds.garudalinux.org/iso/latest/garuda/dr460nized-gaming/latest.iso.sha256", apply: garuda_refresh }) },
        Spec { build: opensuse_tumbleweed, refresh: None },
        Spec { build: zorin_core, refresh: None },
        Spec { build: kubuntu_lts, refresh: Some(Refresh { list_url: "https://cdimage.ubuntu.com/kubuntu/releases/26.04/release/SHA256SUMS", apply: kubuntu_refresh }) },
        Spec { build: elementary_os, refresh: None },
        Spec { build: kali_installer, refresh: Some(Refresh { list_url: "https://cdimage.kali.org/current/SHA256SUMS", apply: kali_refresh }) },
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
        secure_boot: SecureBootSupport::Works,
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
        secure_boot: SecureBootSupport::Works,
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
        secure_boot: SecureBootSupport::Works,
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
        secure_boot: SecureBootSupport::Works,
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
        secure_boot: SecureBootSupport::Works,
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
        secure_boot: SecureBootSupport::NeedsOff,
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

// ---------------------------------------------------------------- Omarchy

const OMARCHY_FP: &str = "40DFB630FF42BCFFB047046CF0134EE680CAC571";

fn omarchy_release(version: &str, size: Option<u64>, checksum: Option<Checksum>) -> DistroRelease {
    let dir = "https://iso.omarchy.org";
    let file = format!("omarchy-{version}-x86.iso");
    DistroRelease {
        id: "omarchy".into(),
        name: "Omarchy".into(),
        version: version.into(),
        arch: Arch::X86_64,
        iso_url: format!("{dir}/{file}"),
        // The signature covers the ISO itself; the .sha256 is an extra integrity check.
        signature: sig(&format!("{dir}/{file}.sha256"), &format!("{dir}/{file}.sig"), OMARCHY_FP),
        iso_file_name: file,
        checksum,
        unsigned_checksums_url: None,
        secure_boot: SecureBootSupport::NeedsOff,
        size_bytes: size,
        homepage: "https://omarchy.org".into(),
        summary: "Opinionated Arch + Hyprland setup for keyboard-driven developers.".into(),
    }
}

fn omarchy() -> DistroRelease {
    // Verified 2026-12-08: https://iso.omarchy.org/ (6438563840 bytes, sha256 84fcde71...1c55).
    omarchy_release(
        "4.6.0",
        Some(6_438_563_840),
        Some(Checksum::Sha256("84fcde71310d0e121099653788a5e36f7d46658fcbfbb94fa7fbf4462f1b1c55".into())),
    )
}

/// Reads `"tag_name": "v4.6.0"` from the GitHub release JSON. The signature decides trust.
fn omarchy_refresh(r: &mut DistroRelease, json: &str) -> Option<()> {
    let tag = json_string(json, "tag_name")?;
    let v = tag.strip_prefix('v').unwrap_or(&tag);
    version_key(v)?;
    if v != r.version {
        *r = omarchy_release(v, None, None);
    }
    Some(())
}

// ---------------------------------------------------------------- NixOS

/// `flavor` is the ISO flavor in the file name: "graphical" or "minimal".
fn nixos_release(flavor: &str, version: &str) -> Option<DistroRelease> {
    // `version` looks like 26.11.1344.c8885d2a398f; the directory is nixos/<YY.MM>/nixos-<version>.
    let (name, summary) = match flavor {
        "graphical" => (
            "NixOS (graphical, GNOME live)",
            "Declarative Linux: the whole system is configured from one file. Live desktop (GNOME) with a graphical installer; more desktops can be chosen at install time.",
        ),
        "minimal" => (
            "NixOS (minimal, no desktop)",
            "Declarative Linux without a desktop: console installer and rescue tools, a much smaller download.",
        ),
        _ => return None,
    };
    let series: Vec<&str> = version.split('.').take(2).collect();
    if series.len() != 2 || !series.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    if !version.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.') {
        return None;
    }
    let dir = format!("https://releases.nixos.org/nixos/{}.{}/nixos-{version}", series[0], series[1]);
    let file = format!("nixos-{flavor}-{version}-x86_64-linux.iso");
    Some(DistroRelease {
        id: format!("nixos-{flavor}"),
        name: name.into(),
        version: version.into(),
        arch: Arch::X86_64,
        iso_url: format!("{dir}/{file}"),
        unsigned_checksums_url: Some(format!("{dir}/{file}.sha256")),
        secure_boot: SecureBootSupport::NeedsOff,
        iso_file_name: file,
        checksum: None,
        signature: None,
        size_bytes: None,
        homepage: "https://nixos.org".into(),
        summary: summary.into(),
    })
}

// Verified 2026-12-09: https://nixos.org/download/ (26.11 ISO image) lists exactly two official
// installer ISOs per architecture: Graphical and Minimal (x86_64 and aarch64). The channel aliases
// latest-nixos-{graphical,minimal}-x86_64-linux.iso redirect (302) to the pinned build below;
// curl HEAD on each ISO and its .iso.sha256 returned 200. There are no separate GNOME/Plasma ISOs
// for 26.11 (nixos-gnome-*, nixos-plasma6-* are 404 in the release directory); the graphical ISO
// is the GNOME live image. aarch64 ISOs exist but the app targets x86_64 PCs, so they are skipped.
const NIXOS_PINNED: &str = "26.11.1344.c8885d2a398f";

fn nixos_graphical() -> DistroRelease {
    // 4009754624 bytes (Content-Length via HEAD, 2026-12-09), just under 4 GiB (4294967296).
    let mut r = nixos_release("graphical", NIXOS_PINNED).expect("valid pinned version");
    r.size_bytes = Some(4_009_754_624);
    r
}

fn nixos_minimal() -> DistroRelease {
    // 1766227968 bytes (Content-Length via HEAD, 2026-12-09).
    let mut r = nixos_release("minimal", NIXOS_PINNED).expect("valid pinned version");
    r.size_bytes = Some(1_766_227_968);
    r
}

/// The `.sha256` of the channel's "latest" alias names the current build.
fn nixos_refresh_flavor(r: &mut DistroRelease, list: &str, flavor: &str) -> Option<()> {
    let (name, _) = crate::checksums::parse_checksum_list(list).into_iter().next()?;
    let v = name.strip_prefix(&format!("nixos-{flavor}-"))?.strip_suffix("-x86_64-linux.iso")?;
    if v != r.version {
        *r = nixos_release(flavor, v)?;
    }
    Some(())
}

fn nixos_refresh(r: &mut DistroRelease, list: &str) -> Option<()> {
    nixos_refresh_flavor(r, list, "graphical")
}

fn nixos_minimal_refresh(r: &mut DistroRelease, list: &str) -> Option<()> {
    nixos_refresh_flavor(r, list, "minimal")
}

// ---------------------------------------------------------------- CachyOS

fn cachyos_release(date: &str) -> DistroRelease {
    let dir = format!("https://cdn77.cachyos.org/ISO/desktop/{date}");
    let file = format!("cachyos-desktop-linux-{date}.iso");
    DistroRelease {
        id: "cachyos".into(),
        name: "CachyOS".into(),
        version: date.into(),
        arch: Arch::X86_64,
        iso_url: format!("{dir}/{file}"),
        signature: sig(
            &format!("{dir}/{file}.sha256"),
            &format!("{dir}/{file}.sig"),
            "882DCFE48E2051D48E2562ABF3B607488DB35A47",
        ),
        iso_file_name: file,
        checksum: None,
        unsigned_checksums_url: None,
        secure_boot: SecureBootSupport::NeedsOff,
        size_bytes: None,
        homepage: "https://cachyos.org".into(),
        summary: "Fast Arch-based desktop with an optimised kernel; great for gaming.".into(),
    }
}

fn cachyos() -> DistroRelease {
    // Verified 2026-12-08: https://cachyos.org/download/ (KDE desktop edition, 3230695424 bytes).
    let mut r = cachyos_release("261123");
    r.size_bytes = Some(3_230_695_424);
    r
}

/// Finds the newest `desktop/<YYMMDD>/cachyos-desktop-linux-<YYMMDD>.iso` on the download page.
fn cachyos_refresh(r: &mut DistroRelease, page: &str) -> Option<()> {
    let marker = "cachyos-desktop-linux-";
    let best = page
        .match_indices(marker)
        .filter_map(|(i, _)| {
            let d = page[i + marker.len()..].get(..6)?;
            let rest = &page[i + marker.len() + 6..];
            (d.bytes().all(|b| b.is_ascii_digit()) && rest.starts_with(".iso")).then(|| d.to_string())
        })
        .max()?;
    if best != r.version {
        *r = cachyos_release(&best);
    }
    Some(())
}

// ---------------------------------------------------------------- EndeavourOS

fn endeavouros_release(name_stem: &str) -> DistroRelease {
    // `name_stem` is e.g. "Titan-Nova-2026.08.15".
    let dir = "https://mirror.moson.org/endeavouros/iso";
    let file = format!("EndeavourOS_{name_stem}.iso");
    DistroRelease {
        id: "endeavouros".into(),
        name: "EndeavourOS".into(),
        version: name_stem.into(),
        arch: Arch::X86_64,
        iso_url: format!("{dir}/{file}"),
        signature: sig(
            &format!("{dir}/{file}.sha512sum"),
            &format!("{dir}/{file}.sig"),
            "8F43FC374CD4CEEA19CEE323E3D8752ACDF595A1",
        ),
        iso_file_name: file,
        checksum: None,
        unsigned_checksums_url: None,
        secure_boot: SecureBootSupport::NeedsOff,
        size_bytes: None,
        homepage: "https://endeavouros.com".into(),
        summary: "Friendly Arch-based system with a simple installer and many desktops.".into(),
    }
}

fn endeavouros() -> DistroRelease {
    // Verified 2026-12-08 on the mirror listing and the forum download list
    // (https://forum.endeavouros.com/t/endeavouros-download-links/81632); 3898638336 bytes.
    let mut r = endeavouros_release("Titan-Nova-2026.08.15");
    r.size_bytes = Some(3_898_638_336);
    r
}

/// Newest `EndeavourOS_<Name>-<YYYY.MM.DD>.iso` that has its `.iso.sig` next to it.
fn endeavouros_refresh(r: &mut DistroRelease, listing: &str) -> Option<()> {
    let names: Vec<&str> = listing
        .split(|c: char| c == '"' || c == '\'' || c == '<' || c == '>' || c.is_whitespace())
        .filter(|t| t.starts_with("EndeavourOS_"))
        .collect();
    let best = names
        .iter()
        .filter_map(|n| n.strip_suffix(".iso"))
        .filter(|n| names.iter().any(|m| m.strip_suffix(".iso.sig") == Some(n)))
        .filter_map(|n| {
            let stem = n.strip_prefix("EndeavourOS_")?;
            let (_, date) = stem.rsplit_once('-')?;
            let key = version_key(date)?;
            (date.len() == 10 && stem.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'))
                .then(|| (key, stem.to_string()))
        })
        .max()?;
    if best.1 != r.version {
        *r = endeavouros_release(&best.1);
    }
    Some(())
}

// ---------------------------------------------------------------- Manjaro

fn manjaro_kde() -> DistroRelease {
    // Verified 2026-12-08 on https://manjaro.org/products/download/x86 (Plasma edition, 26.1.0).
    // The .iso.sig covers the image; .sha512 is an extra check. 5534201856 bytes.
    let dir = "https://download.manjaro.org/kde/26.1.0";
    let file = "manjaro-kde-26.1.0-260812-linux71.iso";
    DistroRelease {
        id: "manjaro-kde".into(),
        name: "Manjaro KDE Plasma".into(),
        version: "26.1.0".into(),
        arch: Arch::X86_64,
        iso_url: format!("{dir}/{file}"),
        iso_file_name: file.into(),
        checksum: None,
        unsigned_checksums_url: None,
        secure_boot: SecureBootSupport::NeedsOff,
        signature: sig(
            &format!("{dir}/{file}.sha512"),
            &format!("{dir}/{file}.sig"),
            "3B794DE6D4320FCE594F4171279E7CF5D8D56EC8",
        ),
        size_bytes: Some(5_534_201_856),
        homepage: "https://manjaro.org".into(),
        summary: "Beginner-friendly Arch-based desktop with KDE Plasma and graphical tools.".into(),
    }
}

// ---------------------------------------------------------------- Pop!_OS

fn pop_release(build: &str) -> DistroRelease {
    let dir = format!("https://iso.pop-os.org/26.04/amd64/generic/{build}");
    let file = format!("pop-os_26.04_amd64_generic_{build}.iso");
    DistroRelease {
        id: "pop-os".into(),
        name: "Pop!_OS".into(),
        version: format!("26.04 (build {build})"),
        arch: Arch::X86_64,
        iso_url: format!("{dir}/{file}"),
        unsigned_checksums_url: Some(format!("{dir}/SHA256SUMS")),
        secure_boot: SecureBootSupport::NeedsOff,
        iso_file_name: file,
        checksum: None,
        signature: None,
        size_bytes: None,
        homepage: "https://system76.com/pop".into(),
        summary: "Polished COSMIC desktop from System76; good for developers and gamers.".into(),
    }
}

fn pop_os() -> DistroRelease {
    // Verified 2026-12-08: https://api.pop-os.org/builds/26.04/generic?arch=amd64 (build 9,
    // 3087007744 bytes); SHA256SUMS next to the image. Intel/AMD graphics build ("generic").
    let mut r = pop_release("9");
    r.size_bytes = Some(3_087_007_744);
    r
}

fn pop_refresh(r: &mut DistroRelease, json: &str) -> Option<()> {
    let build = json_string(json, "build")?;
    if build.is_empty() || !build.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if r.version != format!("26.04 (build {build})") {
        *r = pop_release(&build);
    }
    Some(())
}

// ---------------------------------------------------------------- Bazzite

fn bazzite_kde() -> DistroRelease {
    // Verified 2026-12-08: download.bazzite.gg (KDE image for AMD/Intel GPUs), 7907770368 bytes,
    // with a -CHECKSUM file next to it. Bazzite signs its container images with cosign, not the ISO.
    let dir = "https://download.bazzite.gg";
    let file = "bazzite-stable-amd64.iso";
    DistroRelease {
        id: "bazzite-kde".into(),
        name: "Bazzite (KDE Plasma)".into(),
        version: "stable".into(),
        arch: Arch::X86_64,
        iso_url: format!("{dir}/{file}"),
        iso_file_name: file.into(),
        checksum: None,
        unsigned_checksums_url: Some(format!("{dir}/{file}-CHECKSUM")),
        secure_boot: SecureBootSupport::Works,
        signature: None,
        size_bytes: Some(7_907_770_368),
        homepage: "https://bazzite.gg".into(),
        summary: "Ready-to-play Fedora-based gaming system with Steam; also suits handhelds.".into(),
    }
}

// ---------------------------------------------------------------- Nobara

fn nobara_release(file: &str, size: Option<u64>) -> Option<DistroRelease> {
    // `file` looks like Nobara-44-Desktop-2026-12-04.iso.
    if !file.ends_with(".iso") || !file.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') {
        return None;
    }
    let (major, date) = file.strip_prefix("Nobara-")?.strip_suffix(".iso")?.split_once("-Desktop-")?;
    let version = format!("{major} (build {date})");
    let dir = "https://nobara-images.nobaraproject.org";
    Some(DistroRelease {
        id: "nobara-desktop".into(),
        name: "Nobara (Desktop)".into(),
        version,
        arch: Arch::X86_64,
        iso_url: format!("{dir}/{file}"),
        iso_file_name: file.into(),
        checksum: None,
        unsigned_checksums_url: Some(format!("{dir}/{file}.sha256sum")),
        secure_boot: SecureBootSupport::NeedsOff,
        signature: None,
        size_bytes: size,
        homepage: "https://nobaraproject.org".into(),
        summary: "Fedora-based system tuned for gaming and streaming, with drivers and codecs included.".into(),
    })
}

fn nobara_desktop() -> DistroRelease {
    // Verified 2026-12-09: https://nobaraproject.org/download-nobara/ (Nobara 44 Desktop, build
    // 2026-12-04; one image for AMD/Intel and NVIDIA). HEAD: 8310761472 bytes; the .sha256sum
    // next to it lists this file name.
    nobara_release("Nobara-44-Desktop-2026-12-04.iso", Some(8_310_761_472)).expect("valid pinned file name")
}

/// Newest `Nobara-<N>-Desktop-<YYYY-MM-DD>.iso` named on the download page.
fn nobara_refresh(r: &mut DistroRelease, page: &str) -> Option<()> {
    let best = page
        .split(|c: char| c == '"' || c == '\'' || c == '<' || c == '>' || c == '/' || c.is_whitespace())
        .filter_map(|t| {
            let rest = t.strip_prefix("Nobara-")?.strip_suffix(".iso")?;
            let (major, date) = rest.split_once("-Desktop-")?;
            let key = (version_key(major)?, date.split('-').map(|p| p.parse::<u32>().ok()).collect::<Option<Vec<_>>>()?);
            (key.1.len() == 3).then(|| (key, t.to_string()))
        })
        .max()?;
    if best.1 != r.iso_file_name {
        *r = nobara_release(&best.1, None)?;
    }
    Some(())
}

// ---------------------------------------------------------------- Garuda Linux

fn garuda_release(date: &str) -> Option<DistroRelease> {
    if date.len() != 6 || !date.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let dir = format!("https://iso.builds.garudalinux.org/iso/garuda/dr460nized-gaming/{date}");
    let file = format!("garuda-dr460nized-gaming-linux-garuda-{date}.iso");
    Some(DistroRelease {
        id: "garuda-gaming".into(),
        name: "Garuda Linux (Dr460nized Gaming)".into(),
        version: date.into(),
        arch: Arch::X86_64,
        iso_url: format!("{dir}/{file}"),
        unsigned_checksums_url: Some(format!("{dir}/{file}.sha256")),
        secure_boot: SecureBootSupport::NeedsOff,
        iso_file_name: file,
        checksum: None,
        signature: None,
        size_bytes: None,
        homepage: "https://garudalinux.org".into(),
        summary: "Arch-based KDE desktop with Steam, Lutris and a gaming kernel preinstalled.".into(),
    })
}

fn garuda_gaming() -> DistroRelease {
    // Verified 2026-12-09: the "latest" alias on iso.builds.garudalinux.org (linked from the
    // official ISO release announcements) redirects to build 260819, 4979345408 bytes; the
    // .sha256 next to it names this file.
    let mut r = garuda_release("260819").expect("valid pinned build");
    r.size_bytes = Some(4_979_345_408);
    r
}

/// The `.sha256` of the "latest" alias names the current dated image.
fn garuda_refresh(r: &mut DistroRelease, list: &str) -> Option<()> {
    let (name, _) = crate::checksums::parse_checksum_list(list).into_iter().next()?;
    let date = name.strip_prefix("garuda-dr460nized-gaming-linux-garuda-")?.strip_suffix(".iso")?;
    if date != r.version {
        *r = garuda_release(date)?;
    }
    Some(())
}

// ---------------------------------------------------------------- openSUSE Tumbleweed

fn opensuse_tumbleweed() -> DistroRelease {
    // Verified 2026-12-08: https://get.opensuse.org/tumbleweed/ . The "Current" alias always
    // points at the newest snapshot; its .sha256 is signed (.sha256.asc) and names the snapshot
    // file, which is the only entry of the list.
    let dir = "https://download.opensuse.org/tumbleweed/iso";
    let file = "openSUSE-Tumbleweed-KDE-Live-x86_64-Current.iso";
    DistroRelease {
        id: "opensuse-tumbleweed-kde".into(),
        name: "openSUSE Tumbleweed (KDE Live)".into(),
        version: "rolling".into(),
        arch: Arch::X86_64,
        iso_url: format!("{dir}/{file}"),
        iso_file_name: file.into(),
        checksum: None,
        unsigned_checksums_url: None,
        secure_boot: SecureBootSupport::Works,
        signature: sig(
            &format!("{dir}/{file}.sha256"),
            &format!("{dir}/{file}.sha256.asc"),
            "AD485664E901B867051AB15F35A2F86E29B700A4",
        ),
        size_bytes: None,
        homepage: "https://get.opensuse.org/tumbleweed/".into(),
        summary: "Rolling release with thoroughly tested updates. Live KDE image with installer.".into(),
    }
}

// ---------------------------------------------------------------- Zorin OS

fn zorin_core() -> DistroRelease {
    // Verified 2026-12-08: https://zorin.com/os/download/18/core/ (mirror list, first entry used)
    // and the checksum on https://help.zorin.com/docs/getting-started/check-the-integrity-of-your-copy-of-zorin-os/
    // (Zorin OS 18.1 Core 64-bit). 3909091328 bytes. No signature is published.
    let file = "Zorin-OS-18.1-Core-64-bit.iso";
    DistroRelease {
        id: "zorin-core".into(),
        name: "Zorin OS Core".into(),
        version: "18.1".into(),
        arch: Arch::X86_64,
        iso_url: format!("https://distro.ibiblio.org/zorinos/18/{file}"),
        iso_file_name: file.into(),
        checksum: Some(Checksum::Sha256("44649b97bd307fc4c8529205d098ebbf98575a1e1ba2ee7d7005b697af1721d5".into())),
        unsigned_checksums_url: None,
        secure_boot: SecureBootSupport::Works,
        signature: None,
        size_bytes: Some(3_909_091_328),
        homepage: "https://zorin.com/os/".into(),
        summary: "Windows-like desktop designed to be easy for people switching from Windows.".into(),
    }
}

// ---------------------------------------------------------------- Kubuntu

fn kubuntu_release(version: &str, size: Option<u64>) -> DistroRelease {
    let dir = format!("https://cdimage.ubuntu.com/kubuntu/releases/{version}/release");
    let file = format!("kubuntu-{version}-desktop-amd64.iso");
    DistroRelease {
        id: "kubuntu-lts".into(),
        name: "Kubuntu (LTS)".into(),
        version: version.into(),
        arch: Arch::X86_64,
        iso_url: format!("{dir}/{file}"),
        iso_file_name: file,
        checksum: None,
        unsigned_checksums_url: None,
        secure_boot: SecureBootSupport::Works,
        signature: sig(&format!("{dir}/SHA256SUMS"), &format!("{dir}/SHA256SUMS.gpg"), UBUNTU_FP),
        size_bytes: size,
        homepage: "https://kubuntu.org".into(),
        summary: "Ubuntu with the customisable KDE Plasma desktop and long-term support.".into(),
    }
}

fn kubuntu_lts() -> DistroRelease {
    // Verified 2026-12-08: https://cdimage.ubuntu.com/kubuntu/releases/26.04.1/release/ (5072990208 bytes).
    kubuntu_release("26.04.1", Some(5_072_990_208))
}

fn kubuntu_refresh(r: &mut DistroRelease, list: &str) -> Option<()> {
    let best = newest_between(list, "kubuntu-", "-desktop-amd64.iso")?;
    if best != r.version {
        *r = kubuntu_release(&best, None);
    }
    Some(())
}

// ---------------------------------------------------------------- elementary OS

/// base64 of the decimal Unix time: the download host wants it as a path segment
/// and accepts it for a few days.
fn elementary_token(now_secs: u64) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let data = now_secs.to_string().into_bytes();
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |a, (i, b)| a | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn elementary_os() -> DistroRelease {
    // Verified 2026-12-08: https://elementary.io/ (8.1, build 20260219) and the SHA-256 printed
    // on https://elementary.io/docs/installation . 3335405568 bytes. The download host
    // dl.elementaryos.org needs a time token in the path (see `elementary_token`).
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let file = "elementaryos-8.1-stable-amd64.20260219.iso";
    DistroRelease {
        id: "elementary-os".into(),
        name: "elementary OS".into(),
        version: "8.1".into(),
        arch: Arch::X86_64,
        iso_url: format!("https://dl.elementaryos.org/{}/{file}", elementary_token(now)),
        iso_file_name: file.into(),
        checksum: Some(Checksum::Sha256("bda93040d08c05911fb159f8150bf8f4ef2db6567ef6e2acd197cb6f395d3446".into())),
        unsigned_checksums_url: None,
        secure_boot: SecureBootSupport::Works,
        signature: None,
        size_bytes: Some(3_335_405_568),
        homepage: "https://elementary.io".into(),
        summary: "Clean, macOS-like desktop that is simple and pleasant for everyday use.".into(),
    }
}

// ---------------------------------------------------------------- Kali Linux

fn kali_release(version: &str) -> DistroRelease {
    let dir = "https://cdimage.kali.org/current";
    let file = format!("kali-linux-{version}-installer-amd64.iso");
    DistroRelease {
        id: "kali-linux".into(),
        name: "Kali Linux".into(),
        version: version.into(),
        arch: Arch::X86_64,
        iso_url: format!("{dir}/{file}"),
        iso_file_name: file,
        checksum: None,
        unsigned_checksums_url: None,
        secure_boot: SecureBootSupport::Unknown,
        signature: sig(
            &format!("{dir}/SHA256SUMS"),
            &format!("{dir}/SHA256SUMS.gpg"),
            "827C8569F2518CC677FECA1AED65462EC8D5E4C5",
        ),
        size_bytes: None,
        homepage: "https://www.kali.org".into(),
        summary: "Toolbox for security testing and penetration testing. Not for everyday use.".into(),
    }
}

fn kali_linux_installer_size(mut r: DistroRelease) -> DistroRelease {
    r.size_bytes = Some(5_047_031_808);
    r
}

fn kali_installer() -> DistroRelease {
    // Verified 2026-12-08: https://cdimage.kali.org/current/ (2026.3 installer, 5047031808 bytes;
    // the live image is not offered in that directory).
    kali_linux_installer_size(kali_release("2026.3"))
}

fn kali_refresh(r: &mut DistroRelease, list: &str) -> Option<()> {
    let v = newest_between(list, "kali-linux-", "-installer-amd64.iso")?;
    if v != r.version {
        *r = kali_release(&v);
    }
    Some(())
}

// ---------------------------------------------------------------- helpers

/// Value of the first `"key": "value"` string in a JSON text (enough for the small
/// documents we read; the value must not contain escapes).
fn json_string(json: &str, key: &str) -> Option<String> {
    let after = &json[json.find(&format!("\"{key}\""))? + key.len() + 2..];
    let after = after.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let value = &after[..after.find('"')?];
    (!value.contains('\\')).then(|| value.to_string())
}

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
        assert!(releases.len() >= 20);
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
            urls.extend(r.unsigned_checksums_url.clone());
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
            let Some(s) = r.signature.as_ref() else {
                // Unsigned: needs a pinned checksum or an official checksum list.
                assert!(r.checksum.is_some() || r.unsigned_checksums_url.is_some(), "{}", r.id);
                continue;
            };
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

    #[test]
    fn new_distro_refresh_rules() {
        let h = "a".repeat(64);
        let mut r = omarchy();
        omarchy_refresh(&mut r, "{\n  \"tag_name\": \"v4.7.1\",\n  \"name\": \"x\"}").unwrap();
        assert_eq!(r.iso_url, "https://iso.omarchy.org/omarchy-4.7.1-x86.iso");
        assert_eq!(r.signature.as_ref().unwrap().signature_url, "https://iso.omarchy.org/omarchy-4.7.1-x86.iso.sig");
        assert!(omarchy_refresh(&mut r, "{\"tag_name\": \"nightly\"}").is_none());
        assert!(omarchy_refresh(&mut r, "not json").is_none());

        let mut r = nixos_graphical();
        nixos_refresh(&mut r, &format!("{h}  nixos-graphical-26.11.2000.abcdef123456-x86_64-linux.iso\n")).unwrap();
        assert_eq!(
            r.iso_url,
            "https://releases.nixos.org/nixos/26.11/nixos-26.11.2000.abcdef123456/nixos-graphical-26.11.2000.abcdef123456-x86_64-linux.iso"
        );
        assert!(r.unsigned_checksums_url.as_ref().unwrap().ends_with(".iso.sha256"));
        assert!(nixos_refresh(&mut r, "garbage").is_none());
        assert!(nixos_release("graphical", "x/../y").is_none());
        assert!(nixos_release("gnome", NIXOS_PINNED).is_none());
        let mut m = nixos_minimal();
        assert_eq!(m.id, "nixos-minimal");
        assert!(nixos_minimal_refresh(&mut m, &format!("{h}  nixos-graphical-26.11.2000.abcdef123456-x86_64-linux.iso
")).is_none());
        nixos_minimal_refresh(&mut m, &format!("{h}  nixos-minimal-26.11.2000.abcdef123456-x86_64-linux.iso
")).unwrap();
        assert!(m.iso_url.ends_with("/nixos-minimal-26.11.2000.abcdef123456-x86_64-linux.iso"));

        let mut r = cachyos();
        cachyos_refresh(&mut r, "x cachyos-desktop-linux-261123.iso y cdn/desktop/270105/cachyos-desktop-linux-270105.iso cachyos-handheld-linux-280101.iso").unwrap();
        assert_eq!(r.version, "270105");
        assert!(r.iso_url.ends_with("/270105/cachyos-desktop-linux-270105.iso"));
        assert!(cachyos_refresh(&mut r, "nothing").is_none());

        let mut r = endeavouros();
        let page = "<a href=\"EndeavourOS_Titan-Nova-2026.08.15.iso\">x</a> <a href=\"EndeavourOS_Titan-Nova-2026.08.15.iso.sig\">\
            <a href=\"EndeavourOS_Next-2027.01.02.iso\"> <a href=\"EndeavourOS_Next-2027.01.02.iso.sig\"> <a href=\"EndeavourOS_Late-2027.05.05.iso\">";
        endeavouros_refresh(&mut r, page).unwrap();
        assert_eq!(r.iso_file_name, "EndeavourOS_Next-2027.01.02.iso");
        assert!(endeavouros_refresh(&mut r, "nothing").is_none());

        let mut r = pop_os();
        pop_refresh(&mut r, "{\"version\":\"26.04\",\"build\":\"12\"}").unwrap();
        assert!(r.iso_url.ends_with("/generic/12/pop-os_26.04_amd64_generic_12.iso"));
        assert!(r.unsigned_checksums_url.as_ref().unwrap().ends_with("/12/SHA256SUMS"));
        assert!(pop_refresh(&mut r, "{\"build\":\"../x\"}").is_none());

        let mut r = nobara_desktop();
        let page = "<a href=\"https://nobara-images.nobaraproject.org/Nobara-44-Desktop-2026-12-04.iso\">             <a href=\"https://x/Nobara-45-Desktop-2027-01-09.iso\"> <a href=\"https://x/Nobara-45-Steam-HTPC-2027-02-01.iso\">";
        nobara_refresh(&mut r, page).unwrap();
        assert_eq!(r.iso_url, "https://nobara-images.nobaraproject.org/Nobara-45-Desktop-2027-01-09.iso");
        assert!(r.unsigned_checksums_url.as_ref().unwrap().ends_with("-09.iso.sha256sum"));
        assert!(nobara_refresh(&mut r, "nothing").is_none());

        let mut r = garuda_gaming();
        garuda_refresh(&mut r, &format!("{h}  garuda-dr460nized-gaming-linux-garuda-270101.iso
")).unwrap();
        assert!(r.iso_url.ends_with("/270101/garuda-dr460nized-gaming-linux-garuda-270101.iso"));
        assert!(garuda_refresh(&mut r, &format!("{h}  other.iso
")).is_none());
        assert!(garuda_release("../x").is_none());

        let mut r = kubuntu_lts();
        kubuntu_refresh(&mut r, &format!("{h} *kubuntu-26.04-desktop-amd64.iso\n{h} *kubuntu-26.04.2-desktop-amd64.iso\n")).unwrap();
        assert_eq!(r.version, "26.04.2");

        let mut r = kali_installer();
        kali_refresh(&mut r, &format!("{h}  kali-linux-2026.4-installer-amd64.iso\n{h}  kali-linux-2026.4-installer-amd64.iso.torrent\n")).unwrap();
        assert_eq!(r.iso_file_name, "kali-linux-2026.4-installer-amd64.iso");
    }

    #[test]
    fn elementary_token_is_base64_of_the_time() {
        assert_eq!(elementary_token(1796763109), "MTc5Njc2MzEwOQ==");
        assert_eq!(elementary_token(1796745140), "MTc5Njc0NTE0MA==");
        let r = elementary_os();
        assert!(r.iso_url.ends_with(&format!("/{}", r.iso_file_name)));
    }

    #[test]
    fn omarchy_pins_match_the_published_data() {
        let r = omarchy();
        assert_eq!(r.signature.as_ref().unwrap().key_fingerprint, "40DFB630FF42BCFFB047046CF0134EE680CAC571");
        assert_eq!(r.size_bytes, Some(6_438_563_840));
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
