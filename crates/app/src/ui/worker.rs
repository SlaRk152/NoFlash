//! Long jobs (download, install) on a background thread, reporting through a channel.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use iced::futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use noflash_core::disk::InstallPlan;
use noflash_core::distro::DistroRelease;
use noflash_core::iso::IsoImage;
use noflash_core::pipeline::{self, InstallOutcome};
use noflash_core::progress::{CancelToken, ProgressEvent, ProgressSink, Stage};

use super::services_ref::Services;
use super::util::AppError;

#[derive(Debug, Clone)]
pub enum JobOutput {
    Downloaded(IsoImage),
    Installed(InstallOutcome),
}

#[derive(Debug, Clone)]
pub enum JobEvent {
    Progress(ProgressEvent),
    Finished(Result<JobOutput, AppError>),
}

pub enum Job {
    Download(DistroRelease),
    Install(Box<InstallPlan>),
}

impl Job {
    /// Stages shown in the progress list, in order.
    pub fn stages(&self) -> &'static [Stage] {
        match self {
            Job::Download(_) => &[Stage::Downloading, Stage::Verifying, Stage::Inspecting],
            Job::Install(_) => &[
                Stage::CheckingSystem,
                Stage::ShrinkingVolume,
                Stage::CreatingPartition,
                Stage::Formatting,
                Stage::Extracting,
                Stage::ConfiguringBoot,
            ],
        }
    }
}

pub fn stage_label(stage: Stage) -> &'static str {
    match stage {
        Stage::Downloading => "Downloading the image",
        Stage::Verifying => "Verifying checksum and signature",
        Stage::Inspecting => "Reading the image",
        Stage::CheckingSystem => "Checking the system",
        Stage::ShrinkingVolume => super::platform::pick("Shrinking the Windows drive", "Making room on the disk"),
        Stage::CreatingPartition => "Creating the NOFLASH partition",
        Stage::Formatting => "Formatting it as FAT32",
        Stage::Extracting => "Copying the installer files",
        Stage::ConfiguringBoot => "Setting the one-time boot entry",
        Stage::Done => "Done",
    }
}

struct ChannelSink {
    tx: UnboundedSender<JobEvent>,
    last: Mutex<Option<(Stage, Instant)>>,
}

impl ProgressSink for ChannelSink {
    fn report(&self, event: ProgressEvent) {
        // Limit the update rate so the UI is never flooded.
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let finished = event.total.is_some_and(|t| event.done >= t);
        if let Some((stage, at)) = *last {
            if stage == event.stage && !finished && now.duration_since(at) < Duration::from_millis(60) {
                return;
            }
        }
        *last = Some((event.stage, now));
        let _ = self.tx.unbounded_send(JobEvent::Progress(event));
    }
}

fn download_dir() -> PathBuf {
    std::env::var_os(if super::platform::LINUX { "HOME" } else { "USERPROFILE" })
        .map(|p| PathBuf::from(p).join("Downloads"))
        .unwrap_or_else(std::env::temp_dir)
        .join("NoFlash")
}

/// Starts the job on a new thread. Dropping the stream does not stop it; use the token.
pub fn start(services: Services, job: Job, cancel: CancelToken) -> UnboundedReceiver<JobEvent> {
    let (tx, rx) = mpsc::unbounded();
    std::thread::spawn(move || {
        let sink = ChannelSink { tx: tx.clone(), last: Mutex::new(None) };
        let result = run(&services, job, &sink, &cancel).map_err(AppError::from);
        let _ = tx.unbounded_send(JobEvent::Finished(result));
    });
    rx
}

fn run(
    s: &Services,
    job: Job,
    sink: &ChannelSink,
    cancel: &CancelToken,
) -> noflash_core::Result<JobOutput> {
    match job {
        Job::Download(release) => {
            let dir = download_dir();
            std::fs::create_dir_all(&dir)?;
            sink.report(ProgressEvent::new(Stage::Downloading));
            let path = s.downloader.download(&release, &dir, sink, cancel)?;
            cancel.check()?;
            sink.report(ProgressEvent::new(Stage::Verifying));
            s.verifier.verify(&release, &path, sink, cancel)?;
            cancel.check()?;
            sink.report(ProgressEvent::new(Stage::Inspecting));
            Ok(JobOutput::Downloaded(s.iso.inspect(&path)?))
        }
        Job::Install(plan) => {
            let svc = pipeline::Services { disk: &*s.disk, iso: &*s.iso, boot: &*s.boot, boot_guard: &*s.boot_guard };
            Ok(JobOutput::Installed(pipeline::run_install(&svc, &plan, sink, cancel)?))
        }
    }
}
