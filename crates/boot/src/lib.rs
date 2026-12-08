//! UEFI boot entries and one-time boot (`BootNext`).
//! Owner: disk/boot agent. Touch only files under `crates/boot/`.
//! Every changing call honours `ExecutionMode::DryRun`.

pub mod uefi;

pub use uefi::UefiBootManager;
