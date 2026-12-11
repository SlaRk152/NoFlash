# NoFlash

Install Linux without a USB stick.

NoFlash takes an ISO image (your own, or a popular Linux distribution it
downloads from the official site), makes room on the system drive, creates a
small FAT32 partition, unpacks the image there and tells the UEFI firmware to
boot it **once**. After the installer, the computer boots your current system
(Windows or Linux) as usual.

> NoFlash changes partitions and firmware boot settings. It has been tested in virtual
> machines (Windows 11 and Fedora) with 20 distributions, and on real hardware.
> **Back up your data before using it.** No warranty (see [LICENSE](LICENSE)).

## Download and run

1. Open [Releases](../../releases) and download the latest build:
   - Windows 10/11: `noflash-windows-x64.zip`, unpack it and run `noflash.exe`.
   - Linux: `noflash-linux-x64.tar.gz`, unpack it and run `./noflash`. It runs on
     any 64-bit distribution with glibc 2.28 or newer (Debian 10, Ubuntu 20.04, Mint 20,
     Fedora, Arch, openSUSE and later).
   Check the file against `SHA256SUMS.txt` if you want to be sure it is intact.
2. There is no installer: it is one program file. To remove NoFlash, delete it
   (use **Clean up** first, see below).
3. **Windows SmartScreen** may say "Windows protected your PC" because the build is
   not code-signed. Click **More info**, then **Run anyway**.
4. The app starts in **practice mode**: it shows every step but changes nothing.
   When the plan looks right, press **Switch to real mode**. Windows asks for
   administrator rights (on Linux, `pkexec` asks for your password).
5. Pick a distribution (or your own ISO), check the plan, press **Install**, then restart.
   The computer starts the Linux installer once; the next restart goes back to your system.

## Before you start

- **UEFI and GPT only.** Old BIOS/MBR computers are not supported.
- **Secure Boot.** Ubuntu, Kubuntu, Mint, Fedora, Debian, openSUSE, Zorin, elementary
  and Bazzite boot with it on. Arch, Manjaro, Garuda, CachyOS, EndeavourOS, Omarchy,
  NixOS, Pop!_OS and Nobara need it **off** in the firmware settings. The Guides page in
  the app shows your Secure Boot state.
- **BitLocker** (Windows): NoFlash suspends it for one restart, so Windows does not ask
  for the recovery key. Keep your recovery key at hand anyway.
- **Free space:** NoFlash shrinks C: by about the size of the image (1 to 9 GB).
- **Large images** (Kubuntu, Nobara) hold a file bigger than FAT32 allows, so NoFlash
  adds a second, NTFS partition for that file.
- **Kali Linux on Windows:** Windows Security blocks some of Kali's security tools while
  they are copied. If that happens, turn off Real-time protection for a few minutes
  (Windows Security > Virus & threat protection > Manage settings), install again, then
  turn it back on.
- Windows ISO images can be used as input, but NoFlash never downloads Windows.

## Undo: Clean up

After you have installed Linux (or changed your mind), open NoFlash and press
**Clean up** in the top right. It removes the NoFlash boot entries and partitions and gives
the space back to C: (on Linux: to the disk). The command-line equivalent is
`noflash-cli status` and `noflash-cli remove --real all`.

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

GNU General Public License v3.0 or later. See [LICENSE](LICENSE).
