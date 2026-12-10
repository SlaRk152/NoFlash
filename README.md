# NoFlash

Install Linux without a USB stick.

NoFlash takes an ISO image (your own, or a popular Linux distribution it
downloads from the official site), makes room on the system drive, creates a
small FAT32 partition, unpacks the image there and tells the UEFI firmware to
boot it **once**. After the installer, the computer boots your current system
(Windows or Linux) as usual.

> **Status:** experimental. The app starts in dry-run (practice) mode; real disk
> and firmware changes need `--real` and have only been tested in virtual machines
> and on one laptop. Back up your data first.

## Platforms

- Windows 10/11, UEFI, GPT disks.
- Linux, UEFI, GPT disks. The same app (iced GUI) and `noflash-cli`. Room for the
  installer comes from unallocated space on the disk, or from shrinking a **btrfs**
  root filesystem while it runs. An ext4 or XFS root (or root on LUKS/LVM) cannot be
  shrunk while Linux runs from it, so there NoFlash needs unallocated space.

## Layout

| Crate | Path | What it does |
|---|---|---|
| `noflash-core` | `crates/core` | Shared types, errors, trait interfaces, install pipeline |
| `noflash-downloader` | `crates/downloader` | Distro catalog, HTTPS download, SHA-256 / signature checks |
| `noflash-disk` | `crates/disk` | Shrink volume, create and format FAT32 partition, unpack ISO |
| `noflash-boot` | `crates/boot` | UEFI boot entry and `BootNext` |
| `noflash` | `crates/app` | The application: iced UI and wiring |
| `noflash-cli` | `crates/cli` | Command-line driver of the same pipeline (VM tests, terminals) |

Modules talk only through the traits in `noflash-core`. See
[docs/OWNERSHIP.md](docs/OWNERSHIP.md) for who changes which files.

## Building

Needs Rust (stable) and, on Windows, the MSVC linker from
[Build Tools for Visual Studio](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
(workload "Desktop development with C++").

```
cargo build
cargo test
cargo run -p noflash
```

### Linux

Build needs a C compiler, `pkg-config` and the OpenSSL headers. On Fedora:

```
sudo dnf install gcc pkgconf openssl-devel libxkbcommon-devel wayland-devel libX11-devel
```

(Debian/Ubuntu: `build-essential pkg-config libssl-dev libxkbcommon-dev libwayland-dev libx11-dev`.)

At run time NoFlash uses `sfdisk`, `partx`, `resizepart`, `wipefs`, `lsblk`, `findmnt`
(util-linux), `mkfs.vfat` (dosfstools) and, for a btrfs root, `btrfs` (btrfs-progs). Images with a file of 4 GiB or more (Kubuntu, Nobara) also need `mkfs.ntfs` (ntfs-3g, called ntfsprogs on Fedora and Arch), and the kernel's `ntfs3` driver or `ntfs-3g` to write to the new NTFS partition.
The GUI also needs the usual X11/Wayland libraries (libxkbcommon-x11, libXcursor,
libXi, libXrandr, Mesa). Disk and firmware changes need root: the app restarts itself
through `pkexec`, or run `sudo noflash --real`. A desktop entry is in
`packaging/linux/noflash.desktop` (icon: `crates/app/assets/icon/noflash.svg`).

## Safety rules

- Every disk and firmware change goes through `ExecutionMode`; `DryRun` changes nothing.
- The user sees the full plan and confirms it before anything is changed.
- If a step fails, NoFlash undoes what it did.
- Windows ISO images are supported as input but never downloaded by NoFlash.

## License

Not chosen yet. See [LICENSE](LICENSE).
