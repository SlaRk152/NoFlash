//! Command-line test driver: runs the same install pipeline as the app, without the UI.
//! Meant for VM tests. Dry run unless `--real` is given.
//!
//! Usage:
//!   noflash-cli list
//!   noflash-cli download <id> [dir]     (download + checksum/signature verification)
//!   noflash-cli install [--real] [--first N] <iso>...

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
    match cmd.as_str() {
        "list" => return list(),
        "download" => return download(rest),
        "install" => {}
        _ => return Err(format!("unknown command {cmd}")),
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

    let disk = noflash_disk::PlatformDiskManager::default();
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
    println!(
        "root: {:?} {} bytes, free {}, max shrink {:?}",
        plan.source_volume.filesystem, plan.source_volume.size_bytes, plan.source_volume.free_bytes, plan.source_volume.max_shrink_bytes
    );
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

fn releases() -> Result<Vec<noflash_core::distro::DistroRelease>, String> {
    use noflash_core::distro::DistroCatalog;
    noflash_downloader::BuiltinCatalog::online().releases().map_err(|e| e.to_string())
}

fn list() -> Result<(), String> {
    for r in releases()? {
        println!("{}	{} {}	{}	{:?}", r.id, r.name, r.version, r.iso_url, r.secure_boot);
    }
    Ok(())
}

fn download(rest: &[String]) -> Result<(), String> {
    use noflash_core::distro::{Downloader, Verifier};
    let id = rest.first().ok_or("download needs a distribution id (see list)")?;
    let dir = rest.get(1).map(PathBuf::from).unwrap_or_else(|| {
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from)
            .unwrap_or_default()
            .join("Downloads")
            .join("NoFlash")
    });
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let release = releases()?.into_iter().find(|r| &r.id == id).ok_or(format!("no distribution {id}"))?;
    println!("downloading {} {} from {}", release.name, release.version, release.iso_url);
    let cancel = CancelToken::new();
    let path = noflash_downloader::HttpDownloader.download(&release, &dir, &Print, &cancel).map_err(|e| e.to_string())?;
    println!("verifying {}", path.display());
    noflash_downloader::ChecksumVerifier.verify(&release, &path, &Print, &cancel).map_err(|e| e.to_string())?;
    println!("OK {}", path.display());
    Ok(())
}
