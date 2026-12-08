//! Shared types and the interfaces between NoFlash modules.
//!
//! Every other crate depends on this one and nothing else in the workspace,
//! except `noflash-app`, which wires the implementations together.
//! Changing anything here affects all modules: do it in a separate, reviewed change.

pub mod boot;
pub mod disk;
pub mod distro;
pub mod error;
pub mod iso;
pub mod pipeline;
pub mod progress;

pub use error::{Error, Result};

/// Whether an operation that touches disks or firmware really runs.
///
/// Every implementation of [`disk::DiskManager`] and [`boot::BootManager`]
/// must honour `DryRun`: log what it would do and change nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExecutionMode {
    #[default]
    DryRun,
    Real,
}
