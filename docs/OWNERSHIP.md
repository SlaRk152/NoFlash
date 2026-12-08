# Who changes what

Parallel work stays in separate files. Each owner touches only their paths.
A change to `crates/core` (shared types and traits) or to the root
`Cargo.toml` is a separate change that the reviewer approves first.

| Owner | Paths | Implements |
|---|---|---|
| UI | `crates/app/src/ui/**` | iced screens, English text |
| Downloader | `crates/downloader/**` | `DistroCatalog`, `Downloader`, `Verifier` |
| Disk & boot | `crates/disk/**`, `crates/boot/**` | `DiskManager`, `IsoExtractor`, `BootManager` |
| Reviewer / integration | `crates/core/**`, `crates/app/src/main.rs`, `crates/app/src/services.rs`, root files, `docs/` | interfaces, wiring, review |

Dependencies: an owner adds crates to their own `Cargo.toml` only. Shared
version pins in the root `[workspace.dependencies]` go through the reviewer.

Rules for disk and boot code:
- honour `ExecutionMode::DryRun` in every changing call;
- no test touches a real disk or firmware variable;
- the app stays in `DryRun` (see `services.rs`) until the reviewer switches it.
