//! UEFI boot entries and one-time boot (`BootNext`).
//! Owner: disk/boot agent. Touch only files under `crates/boot/`.
//!
//! Every changing call honours `ExecutionMode::DryRun`: in dry run all firmware
//! writes go to [`firmware::DryRunVars`], which only records them.

mod efivars;
pub mod firmware;
pub mod guard;
pub mod load_option;
mod sys;
pub mod uefi;

pub use uefi::UefiBootManager;
