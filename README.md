# NoFlash

Install Linux without a USB stick.

NoFlash takes an ISO image (your own, or a popular Linux distribution it
downloads from the official site), makes room on the system drive, creates a
small FAT32 partition, unpacks the image there and tells the UEFI firmware to
boot it **once**. After the installer, the computer boots Windows as usual.

> **Status:** early skeleton. Disk and boot operations are not implemented and
> the app runs in dry-run mode only. Do not use it on a computer with data you
> care about yet.

## Platforms

- Windows 10/11, UEFI, GPT disks: first target.
- Linux: later.

## Layout

| Crate | Path | What it does |
|---|---|---|
| `noflash-core` | `crates/core` | Shared types, errors, trait interfaces, install pipeline |
| `noflash-downloader` | `crates/downloader` | Distro catalog, HTTPS download, SHA-256 / signature checks |
| `noflash-disk` | `crates/disk` | Shrink volume, create and format FAT32 partition, unpack ISO |
| `noflash-boot` | `crates/boot` | UEFI boot entry and `BootNext` |
| `noflash` | `crates/app` | The application: iced UI and wiring |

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

## Safety rules

- Every disk and firmware change goes through `ExecutionMode`; `DryRun` changes nothing.
- The user sees the full plan and confirms it before anything is changed.
- If a step fails, NoFlash undoes what it did.
- Windows ISO images are supported as input but never downloaded by NoFlash.

## License

Not chosen yet. See [LICENSE](LICENSE).
