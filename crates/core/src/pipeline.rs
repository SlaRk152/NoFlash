//! The order of the install steps. Generic over the traits, so it is the same
//! in dry-run tests and in the real application.

use crate::boot::{BootEntry, BootManager, BootMenuGuard};
use crate::disk::{DiskManager, InstallPlan, PreparedPartition};
use crate::iso::IsoExtractor;
use crate::progress::{CancelToken, ProgressEvent, ProgressSink, Stage};
use crate::Result;

pub struct Services<'a> {
    pub disk: &'a dyn DiskManager,
    pub iso: &'a dyn IsoExtractor,
    pub boot: &'a dyn BootManager,
    pub boot_guard: &'a dyn BootMenuGuard,
}

#[derive(Debug, Clone)]
pub struct InstallOutcome {
    pub partition: PreparedPartition,
    pub boot_entry: BootEntry,
}

/// Runs a plan the user has confirmed: prepare the partition, copy the ISO, set boot-once.
///
/// If a step fails after the partition exists, the partition is removed again.
pub fn run_install(
    services: &Services<'_>,
    plan: &InstallPlan,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<InstallOutcome> {
    progress.report(ProgressEvent::new(Stage::CheckingSystem));
    if !services.boot.is_uefi()? {
        return Err(crate::Error::NotUefi);
    }
    cancel.check()?;

    // Save the current boot menu before anything changes, so entries the firmware
    // may drop later can be restored. In a dry run a failed read (no admin rights) is fine.
    match services.boot_guard.snapshot() {
        Ok(snapshot) => services.boot_guard.save_snapshot(&snapshot, plan.mode)?,
        Err(err) if plan.mode == crate::ExecutionMode::Real => return Err(err),
        Err(_) => {}
    }

    let partition = services.disk.prepare(plan, progress, cancel)?;

    let finish = || -> Result<BootEntry> {
        cancel.check()?;
        services.iso.extract(&plan.iso, &partition.mount_path, partition.mode, progress, cancel)?;
        cancel.check()?;
        progress.report(ProgressEvent::new(Stage::ConfiguringBoot));
        if plan.suspend_bitlocker {
            services.disk.suspend_bitlocker_once(plan.mode)?;
            cancel.check()?;
        }
        services.boot.boot_once(&partition, "NoFlash installer", plan.mode)
    };

    match finish() {
        Ok(boot_entry) => {
            progress.report(ProgressEvent::new(Stage::Done));
            Ok(InstallOutcome { partition, boot_entry })
        }
        Err(err) => {
            // Best effort rollback; the original error is what the user needs to see.
            let _ = services.disk.remove(&partition, plan.mode);
            Err(err)
        }
    }
}
