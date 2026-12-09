//! Command-line test driver: runs the same install pipeline as the app, without the UI.
//! Meant for VM tests. Dry run unless `--real` is given.
//!
//! Usage: noflash-cli install [--real] [--first N] <iso>...

use std::path::PathBuf;
use std::process::ExitCode;

use noflash_core::disk::DiskManager;
use noflash_core::iso::IsoExtractor;
use noflash_core::pipeline::{run_install, Services};
use noflash_core::progress::{CancelToken, ProgressEvent, ProgressSink};
use noflash_core::ExecutionMode;

struct Print;

impl ProgressSink for Print {
    fn report(&self, e: ProgressEvent) {
        // Byte progress is noisy; print stage changes and messages only.
        if e.message.is_some() || e.done == 0 {
            println!("[{:?}] {}", e.stage, e.message.unwrap_or_default());
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let Some((cmd, rest)) = args.split_first() else {
        return Err("usage: noflash-cli install [--real] [--first N] <iso>...".into());
    };
    if cmd != "install" {
        return Err(format!("unknown command {cmd}"));
    }
    let mut mode = ExecutionMode::DryRun;
    let mut first = 0usize;
    let mut isos = Vec::new();
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--real" => mode = ExecutionMode::Real,
            "--first" => first = it.next().and_then(|n| n.parse().ok()).ok_or("--first needs a number")?,
            path => isos.push(PathBuf::from(path)),
        }
    }
    if isos.is_empty() {
        return Err("no ISO given".into());
    }

    let disk = noflash_disk::WindowsDiskManager;
    let iso = noflash_disk::IsoUnpacker;
    let boot = noflash_boot::UefiBootManager::default();

    let images = isos
        .iter()
        .map(|p| iso.inspect(p).map_err(|e| format!("{}: {e}", p.display())))
        .collect::<Result<Vec<_>, _>>()?;
    for i in &images {
        println!("image: {} label={:?} {} bytes", i.path.display(), i.volume_label, i.size_bytes);
    }
    let mut plan = disk.plan(&images, mode).map_err(|e| e.to_string())?;
    plan.boot_first = first;
    println!("mode: {mode:?}, bitlocker suspend: {}", plan.suspend_bitlocker);
    for (n, s) in plan.slots.iter().enumerate() {
        println!("slot {n}: {} -> label {} ({} MiB)", s.name, s.label, s.partition_bytes >> 20);
    }

    let services = Services { disk: &disk, iso: &iso, boot: &boot, boot_guard: &boot };
    let out = run_install(&services, &plan, &Print, &CancelToken::new()).map_err(|e| e.to_string())?;
    for (n, s) in out.slots.iter().enumerate() {
        println!(
            "installed {n}: {} partition {} at {} ({} MiB) entry {:?}",
            s.name,
            s.partition.partition_number,
            s.partition.offset_bytes,
            s.partition.size_bytes >> 20,
            s.boot_entry
        );
    }
    println!("BootNext -> slot {}", out.boot_next);
    Ok(())
}
