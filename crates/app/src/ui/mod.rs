//! The iced user interface. English only.
//! Owner: UI agent. Touch only files under `crates/app/src/ui/`.

mod checks;
mod platform;
mod screens;
mod services_ref;
mod theme;
mod util;
mod widgets;
mod worker;

use std::collections::HashSet;
use std::path::PathBuf;

use iced::widget::{button, column, container, row, scrollable, text, Space};
use iced::{Center, Element, Fill, Task, Theme};
use noflash_core::boot::{MissingEntry, SecureBootState};
use noflash_core::disk::{InstallPlan, MAX_SLOTS};
use noflash_core::distro::{DistroRelease, SecureBootSupport};
use noflash_core::iso::IsoImage;
use noflash_core::pipeline::InstalledSlot;
use noflash_core::progress::{CancelToken, ProgressEvent};
use noflash_core::ExecutionMode;

use crate::services::AppServices;
use services_ref::Services;
use util::{blocking, AppError};
use worker::{Job, JobEvent, JobOutput};

pub fn run(services: AppServices) -> iced::Result {
    iced::application(move || App::new(services.clone().into()), App::update, App::view)
        .title("NoFlash")
        .font(theme::FONT_REGULAR)
        .font(theme::FONT_SEMIBOLD)
        .default_font(theme::DEFAULT_FONT)
        .theme(|app: &App| -> Theme { theme::iced_theme(app.theme_kind) })
        .window(iced::window::Settings {
            // Fits a 1080p screen at 150% scaling (1280x720 logical, minus the taskbar).
            size: iced::Size::new(940.0, 620.0),
            min_size: Some(iced::Size::new(720.0, 520.0)),
            icon: iced::window::icon::from_rgba(
                include_bytes!("../../assets/icon/noflash-64.rgba").to_vec(),
                64,
                64,
            )
            .ok(),
            ..Default::default()
        })
        .run()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    Source,
    Check,
    Review,
    Progress,
    Done,
    Cleanup,
    Guides,
}

impl Screen {
    fn step(self) -> usize {
        match self {
            Screen::Source | Screen::Cleanup | Screen::Guides => 0,
            Screen::Check => 1,
            Screen::Review => 2,
            Screen::Progress => 3,
            Screen::Done => 4,
        }
    }
}

pub(crate) enum Loadable<T> {
    Loading,
    Ready(T),
    Failed(AppError),
}

pub(crate) struct Running {
    pub title: String,
    pub stages: &'static [noflash_core::progress::Stage],
    pub cancel: CancelToken,
    pub last: Option<ProgressEvent>,
    pub cancelling: bool,
    /// For a download: what to do with the image once it is verified.
    pub then: DownloadThen,
}

/// What happens to a downloaded image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DownloadThen {
    /// Only fill the path box on the Source screen.
    Fill,
    /// Add it to "Images to install" and stay on the Source screen.
    Add,
    /// Add it and continue straight to the checks.
    Install,
}

pub(crate) enum DoneState {
    Installed,
    Failed { error: AppError, back: Screen },
}

/// What the saved boot-menu snapshot says about dropped firmware entries.
pub(crate) enum BootMenuState {
    Checking,
    Checked(Vec<MissingEntry>),
    Failed(AppError),
}

pub(crate) enum RestoreState {
    Idle,
    Working,
    Finished(Result<Vec<MissingEntry>, AppError>),
}

pub(crate) enum CleanupState {
    Idle,
    Working,
    Finished(Result<(), AppError>),
}

/// Looking for what earlier runs left behind (Clean up with no record from this session).
pub(crate) enum Discovery {
    Idle,
    Working,
    /// Nothing of NoFlash's was found.
    Nothing,
    Failed(AppError),
}

/// What an install left behind, kept so it can be undone: every partition with its boot entry.
#[derive(Clone)]
pub(crate) struct Leftovers {
    pub slots: Vec<InstalledSlot>,
    /// Index into `slots` of the entry `BootNext` points at.
    pub boot_next: usize,
}

pub(crate) struct App {
    services: Services,
    screen: Screen,

    theme_kind: theme::ThemeKind,

    // Source
    catalog: Loadable<Vec<DistroRelease>>,
    path_input: String,
    inspecting: bool,
    /// After the image is read: go on to the checks (otherwise stay and add it to the list).
    continue_after_inspect: bool,
    source_error: Option<AppError>,
    catalog_open: bool,
    open_groups: HashSet<usize>,
    open_tips: HashSet<&'static str>,
    /// Secure Boot state of this PC, once read.
    secure_boot: Option<SecureBootState>,
    /// What the catalog says about downloaded distributions, by ISO file name.
    chosen_secure_boot: std::collections::HashMap<String, (String, SecureBootSupport)>,
    guides_return: Screen,

    // Check: the images to install, 1..=MAX_SLOTS
    images: Vec<IsoImage>,
    checks: Option<Vec<checks::CheckItem>>,

    // Review
    plan: Loadable<InstallPlan>,
    confirmed: bool,
    /// Which image starts first at the next restart (index into `images`).
    boot_first: usize,

    // Progress / Done
    running: Option<Running>,
    done: Option<DoneState>,

    // Cleanup
    leftovers: Option<Leftovers>,
    cleanup: CleanupState,
    discovery: Discovery,
    cleanup_confirmed: bool,
    cleanup_return: Screen,
    /// Shown on the Done screen when changing the next boot target failed.
    boot_next_error: Option<AppError>,

    // Boot menu protection
    boot_menu: BootMenuState,
    restore: RestoreState,
    restore_confirmed: bool,

    // Administrator rights
    switch_real_open: bool,
    elevate_note: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) enum Message {
    CatalogLoaded(Result<Vec<DistroRelease>, AppError>),
    RetryCatalog,
    PathChanged(String),
    Browse,
    Browsed(Option<PathBuf>),
    /// Read the image in the path box and continue with the images chosen so far.
    UsePath,
    /// Read the image in the path box and add it to the list, staying on the Source screen.
    AddPath,
    RemoveImage(usize),
    /// Continue to the checks with the list as it is.
    ContinueWithImages,
    Inspected(Result<IsoImage, AppError>),
    /// Download a catalog entry and then do the given thing with it.
    Download(usize, DownloadThen),
    ChecksDone(Result<Vec<checks::CheckItem>, AppError>),
    RerunChecks,
    PlanLoaded(Result<InstallPlan, AppError>),
    ToggleConfirm(bool),
    /// Review: which image starts first.
    SetBootFirst(usize),
    /// Done: point BootNext at another installed entry.
    SetBootNext(usize),
    BootNextSet(Result<usize, AppError>),
    StartInstall,
    Job(JobEvent),
    CancelJob,
    Go(Screen),
    OpenCleanup,
    ToggleCleanupConfirm(bool),
    RunCleanup,
    /// Indexes of the slots removed, and the error that stopped the removal, if any.
    CleanupDone(Result<(Vec<usize>, Option<AppError>), AppError>),
    /// What a read-only search found: boot entries and partitions NoFlash made earlier.
    Discovered(Result<Vec<InstalledSlot>, AppError>),
    StartOver,
    ToggleCatalog,
    ToggleGroup(usize),
    ToggleTip(&'static str),
    BootMenuChecked(Result<Vec<MissingEntry>, AppError>),
    ToggleRestoreConfirm(bool),
    RunRestore,
    Restored(Result<Vec<MissingEntry>, AppError>),
    SetTheme(theme::ThemeKind),
    /// Restart with administrator rights; `real` also starts in real mode.
    Elevate { real: bool },
    ToggleSwitchReal(bool),
    Elevated(Result<crate::elevate::Outcome, AppError>),
    OpenGuides,
    SecureBootRead(Result<SecureBootState, AppError>),
}

impl App {
    fn new(services: Services) -> (Self, Task<Message>) {
        let saved_theme = theme::load_saved();
        theme::set(saved_theme);
        let app = Self {
            services,
            theme_kind: saved_theme,
            screen: Screen::Source,
            catalog: Loadable::Loading,
            path_input: String::new(),
            inspecting: false,
            continue_after_inspect: true,
            source_error: None,
            catalog_open: false,
            open_groups: HashSet::from([0]),
            open_tips: HashSet::from([screens::guides::FIRST_OPEN]),
            secure_boot: None,
            chosen_secure_boot: Default::default(),
            guides_return: Screen::Source,
            images: Vec::new(),
            checks: None,
            plan: Loadable::Loading,
            confirmed: false,
            boot_first: 0,
            running: None,
            done: None,
            leftovers: None,
            cleanup: CleanupState::Idle,
            discovery: Discovery::Idle,
            cleanup_confirmed: false,
            cleanup_return: Screen::Source,
            boot_next_error: None,
            boot_menu: BootMenuState::Checking,
            restore: RestoreState::Idle,
            restore_confirmed: false,
            switch_real_open: false,
            elevate_note: None,
        };
        let task = Task::batch([app.load_catalog(), app.check_boot_menu(), app.read_secure_boot()]);
        (app, task)
    }

    fn check_boot_menu(&self) -> Task<Message> {
        let s = self.services.clone();
        Task::perform(blocking(move || s.boot_guard.missing_entries()), Message::BootMenuChecked)
    }

    fn read_secure_boot(&self) -> Task<Message> {
        let s = self.services.clone();
        Task::perform(blocking(move || s.boot.secure_boot()), Message::SecureBootRead)
    }

    fn load_catalog(&self) -> Task<Message> {
        let s = self.services.clone();
        Task::perform(blocking(move || s.catalog.releases()), Message::CatalogLoaded)
    }

    fn run_checks(&mut self) -> Task<Message> {
        if self.images.is_empty() {
            return Task::none();
        }
        let images = self.images.clone();
        self.checks = None;
        let s = self.services.clone();
        Task::perform(blocking(move || Ok(checks::run(&s, &images))), Message::ChecksDone)
    }

    fn start_job(&mut self, job: Job, title: String) -> Task<Message> {
        let cancel = CancelToken::new();
        self.running = Some(Running {
            title,
            stages: job.stages(),
            cancel: cancel.clone(),
            last: None,
            cancelling: false,
            then: DownloadThen::Fill,
        });
        self.screen = Screen::Progress;
        let rx = worker::start(self.services.clone(), job, cancel);
        Task::run(rx, Message::Job)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::CatalogLoaded(result) => {
                self.catalog = match result {
                    // Windows images are never offered for download.
                    Ok(list) => Loadable::Ready(
                        list.into_iter().filter(|r| screens::source::is_offerable(r)).collect(),
                    ),
                    Err(e) => Loadable::Failed(e),
                };
            }
            Message::RetryCatalog => {
                self.catalog = Loadable::Loading;
                return self.load_catalog();
            }
            Message::PathChanged(p) => self.path_input = p,
            Message::Browse => {
                return Task::perform(
                    async {
                        rfd::AsyncFileDialog::new()
                            .set_title("Choose an ISO image")
                            .add_filter("ISO image", &["iso"])
                            .pick_file()
                            .await
                            .map(|f| f.path().to_path_buf())
                    },
                    Message::Browsed,
                );
            }
            Message::Browsed(Some(path)) => {
                self.path_input = path.display().to_string();
                return self.update(Message::UsePath);
            }
            Message::Browsed(None) => {}
            Message::UsePath => return self.read_path(true),
            Message::AddPath => return self.read_path(false),
            Message::RemoveImage(i) => {
                if i < self.images.len() {
                    self.images.remove(i);
                    self.source_error = None;
                }
            }
            Message::ContinueWithImages => {
                if !self.images.is_empty() {
                    self.screen = Screen::Check;
                    return self.run_checks();
                }
            }
            Message::Inspected(result) => {
                self.inspecting = false;
                match result {
                    Ok(iso) => return self.accept_iso(iso, self.continue_after_inspect),
                    Err(e) => self.source_error = Some(e),
                }
            }
            Message::Download(index, then) => {
                if let Loadable::Ready(list) = &self.catalog {
                    if let Some(release) = list.get(index).cloned() {
                        self.source_error = None;
                        self.chosen_secure_boot
                            .insert(release.iso_file_name.clone(), (release.name.clone(), release.secure_boot));
                        let title = format!("Downloading {} {}", release.name, release.version);
                        let task = self.start_job(Job::Download(release), title);
                        if let Some(r) = &mut self.running {
                            r.then = then;
                        }
                        return task;
                    }
                }
            }
            Message::ChecksDone(result) => match result {
                Ok(items) => self.checks = Some(items),
                Err(e) => {
                    self.checks = Some(vec![checks::CheckItem {
                        title: "System check",
                        status: checks::Status::Unknown,
                        detail: e.message,
                    }])
                }
            },
            Message::RerunChecks => return self.run_checks(),
            Message::PlanLoaded(result) => {
                self.plan = match result {
                    Ok(plan) => Loadable::Ready(plan),
                    Err(e) => Loadable::Failed(e),
                };
            }
            Message::ToggleConfirm(v) => self.confirmed = v,
            Message::SetBootFirst(i) => {
                if i < self.images.len() {
                    self.boot_first = i;
                }
            }
            Message::SetBootNext(i) => {
                if let Some(entry) = self.leftovers.as_ref().and_then(|l| l.slots.get(i)).and_then(|s| s.boot_entry.clone()) {
                    self.boot_next_error = None;
                    let s = self.services.clone();
                    return Task::perform(
                        blocking(move || s.boot.set_boot_next(&entry, s.mode).map(|()| i)),
                        Message::BootNextSet,
                    );
                }
            }
            Message::BootNextSet(result) => match result {
                Ok(i) => {
                    if let Some(l) = &mut self.leftovers {
                        l.boot_next = i;
                    }
                }
                Err(e) => self.boot_next_error = Some(e),
            },
            Message::StartInstall => {
                if let (true, Loadable::Ready(plan)) = (self.confirmed, &self.plan) {
                    let mut plan = plan.clone();
                    plan.boot_first = self.boot_first.min(plan.slots.len().saturating_sub(1));
                    let title = if plan.mode == ExecutionMode::DryRun {
                        "Dry run: nothing on your disk changes"
                    } else {
                        "Installing"
                    };
                    return self.start_job(Job::Install(Box::new(plan)), title.into());
                }
            }
            Message::Job(JobEvent::Progress(event)) => {
                if let Some(r) = &mut self.running {
                    r.last = Some(event);
                }
            }
            Message::Job(JobEvent::Finished(result)) => {
                let was_download = self.running.as_ref().is_some_and(|r| r.stages.len() == 3);
                let then = self.running.as_ref().map_or(DownloadThen::Fill, |r| r.then);
                self.running = None;
                match result {
                    Ok(JobOutput::Downloaded(iso)) if then == DownloadThen::Install => {
                        return self.accept_iso(iso, true);
                    }
                    Ok(JobOutput::Downloaded(iso)) if then == DownloadThen::Add => {
                        self.screen = Screen::Source;
                        return self.accept_iso(iso, false);
                    }
                    Ok(JobOutput::Downloaded(iso)) => {
                        // Plain download: back to the source picker with the verified file filled in.
                        self.path_input = iso.path.display().to_string();
                        self.screen = Screen::Source;
                    }
                    Ok(JobOutput::Installed(outcome)) => {
                        self.leftovers = Some(Leftovers { slots: outcome.slots, boot_next: outcome.boot_next });
                        self.boot_next_error = None;
                        self.done = Some(DoneState::Installed);
                        self.screen = Screen::Done;
                    }
                    Err(error) => {
                        if was_download {
                            self.source_error = Some(error);
                            self.screen = Screen::Source;
                        } else {
                            self.done = Some(DoneState::Failed { error, back: Screen::Review });
                            self.screen = Screen::Done;
                        }
                    }
                }
            }
            Message::CancelJob => {
                if let Some(r) = &mut self.running {
                    r.cancel.cancel();
                    r.cancelling = true;
                }
            }
            Message::Go(screen) => return self.go(screen),
            Message::OpenCleanup => {
                self.cleanup_return = if self.screen == Screen::Cleanup { self.cleanup_return } else { self.screen };
                self.cleanup = CleanupState::Idle;
                self.cleanup_confirmed = false;
                self.screen = Screen::Cleanup;
                if self.leftovers.is_none() {
                    // No record from this session (for example after a restart): look at the system.
                    self.discovery = Discovery::Working;
                    let s = self.services.clone();
                    return Task::batch([
                        self.check_boot_menu(),
                        Task::perform(
                            blocking(move || noflash_core::pipeline::discover_installed(&*s.boot, &*s.disk)),
                            Message::Discovered,
                        ),
                    ]);
                }
                return self.check_boot_menu();
            }
            Message::Discovered(result) => match result {
                Ok(slots) if slots.is_empty() => self.discovery = Discovery::Nothing,
                Ok(slots) => {
                    self.discovery = Discovery::Idle;
                    if self.leftovers.is_none() {
                        self.leftovers = Some(Leftovers { slots, boot_next: 0 });
                    }
                }
                Err(e) => self.discovery = Discovery::Failed(e),
            },
            Message::ToggleCleanupConfirm(v) => self.cleanup_confirmed = v,
            Message::RunCleanup => {
                if let (true, Some(l)) = (self.cleanup_confirmed, self.leftovers.clone()) {
                    self.cleanup = CleanupState::Working;
                    let s = self.services.clone();
                    return Task::perform(
                        blocking(move || {
                            // Each boot entry goes before its partition, the partition nearest the end
                            // of the disk first, so freed space always lies next to the system volume.
                            let r = noflash_core::pipeline::remove_installed(&*s.boot, &*s.disk, &l.slots, s.mode);
                            Ok((r.removed, r.error.map(AppError::from)))
                        }),
                        Message::CleanupDone,
                    );
                }
            }
            Message::CleanupDone(result) => {
                self.cleanup_confirmed = false;
                let (removed, error) = match result {
                    Ok(r) => r,
                    Err(e) => (Vec::new(), Some(e)),
                };
                if let Some(l) = &mut self.leftovers {
                    // Keep what is still there, so Clean up can be tried again.
                    let mut i = 0;
                    let kept: Vec<InstalledSlot> = l
                        .slots
                        .drain(..)
                        .filter(|_| {
                            i += 1;
                            !removed.contains(&(i - 1))
                        })
                        .collect();
                    l.boot_next = l.boot_next.min(kept.len().saturating_sub(1));
                    l.slots = kept;
                    if l.slots.is_empty() {
                        self.leftovers = None;
                    }
                }
                self.cleanup = CleanupState::Finished(match error {
                    None => Ok(()),
                    Some(e) => Err(e),
                });
            }
            Message::ToggleCatalog => self.catalog_open = !self.catalog_open,
            Message::ToggleGroup(i) => {
                if !self.open_groups.remove(&i) {
                    self.open_groups.insert(i);
                }
            }
            Message::ToggleTip(id) => {
                if !self.open_tips.remove(id) {
                    self.open_tips.insert(id);
                }
            }
            Message::BootMenuChecked(result) => {
                self.boot_menu = match result {
                    Ok(list) => BootMenuState::Checked(list),
                    Err(e) => BootMenuState::Failed(e),
                };
            }
            Message::ToggleRestoreConfirm(v) => self.restore_confirmed = v,
            Message::RunRestore => {
                if self.restore_confirmed && !matches!(self.restore, RestoreState::Working) {
                    self.restore = RestoreState::Working;
                    let s = self.services.clone();
                    return Task::perform(blocking(move || s.boot_guard.restore_missing(s.mode)), Message::Restored);
                }
            }
            Message::Restored(result) => {
                self.restore_confirmed = false;
                let ok = result.is_ok();
                self.restore = RestoreState::Finished(result);
                if ok {
                    return self.check_boot_menu();
                }
            }
            Message::ToggleSwitchReal(open) => self.switch_real_open = open,
            Message::Elevate { real } => {
                self.elevate_note = None;
                self.switch_real_open = false;
                // Stay in real mode when it is already on.
                let real = real || self.services.mode == ExecutionMode::Real;
                return Task::perform(
                    blocking(move || Ok(crate::elevate::relaunch_elevated(real))),
                    Message::Elevated,
                );
            }
            Message::Elevated(result) => match result {
                Ok(crate::elevate::Outcome::Started) => return iced::exit(),
                Ok(crate::elevate::Outcome::Cancelled) => {
                    self.elevate_note = Some(format!(
                        "No problem, nothing was changed. NoFlash stays open without {}.",
                        platform::RIGHTS
                    ));
                }
                Ok(crate::elevate::Outcome::Failed(e)) => {
                    self.elevate_note = Some(if platform::LINUX {
                        format!("NoFlash could not restart with root rights: {e}")
                    } else {
                        format!("Windows could not restart NoFlash as administrator: {e}")
                    });
                }
                Err(e) => self.elevate_note = Some(e.message),
            },
            Message::OpenGuides => {
                self.guides_return = if self.screen == Screen::Guides { self.guides_return } else { self.screen };
                self.screen = Screen::Guides;
                return self.read_secure_boot();
            }
            Message::SecureBootRead(result) => {
                self.secure_boot = Some(result.unwrap_or(SecureBootState::Unknown));
            }
            Message::SetTheme(kind) => {
                self.theme_kind = kind;
                theme::set(kind);
                theme::save(kind);
            }
            Message::StartOver => {
                self.images.clear();
                self.boot_first = 0;
                self.chosen_secure_boot.clear();
                self.checks = None;
                self.done = None;
                self.confirmed = false;
                self.plan = Loadable::Loading;
                self.source_error = None;
                self.screen = Screen::Source;
            }
        }
        Task::none()
    }

    /// Reads the image in the path box. With `then_continue` the checks follow;
    /// otherwise the image only joins the list.
    /// Downloaded images in the list whose distribution may need Secure Boot off.
    /// Any chosen image is Kali Linux (by its volume label or file name).
    pub(crate) fn has_kali(&self) -> bool {
        self.images.iter().any(|iso| {
            let label = iso.volume_label.as_deref().unwrap_or("").to_ascii_lowercase();
            let file = iso.path.file_name().and_then(|f| f.to_str()).unwrap_or("").to_ascii_lowercase();
            label.contains("kali") || file.contains("kali")
        })
    }

    pub(crate) fn secure_boot_risks(&self) -> Vec<&str> {
        self.images
            .iter()
            .filter_map(|iso| iso.path.file_name().and_then(|f| f.to_str()))
            .filter_map(|f| self.chosen_secure_boot.get(f))
            .filter(|(_, s)| matches!(s, SecureBootSupport::NeedsOff | SecureBootSupport::Unknown))
            .map(|(n, _)| n.as_str())
            .collect()
    }

    fn read_path(&mut self, then_continue: bool) -> Task<Message> {
        let path = self.path_input.trim().trim_matches('"').to_string();
        if path.is_empty() {
            self.source_error = Some(AppError::internal("Enter the path of an ISO file or use Browse."));
            return Task::none();
        }
        self.source_error = None;
        self.inspecting = true;
        self.continue_after_inspect = then_continue;
        let s = self.services.clone();
        Task::perform(blocking(move || s.iso.inspect(path.as_ref())), Message::Inspected)
    }

    /// Adds the image to the list (once) and, when asked, goes on to the checks.
    fn accept_iso(&mut self, iso: IsoImage, then_continue: bool) -> Task<Message> {
        if !self.images.iter().any(|i| i.path == iso.path) {
            if self.images.len() >= MAX_SLOTS {
                self.source_error =
                    Some(AppError::internal(format!("You can install at most {MAX_SLOTS} images at once. Remove one first.")));
                self.screen = Screen::Source;
                return Task::none();
            }
            self.images.push(iso);
        }
        self.source_error = None;
        self.path_input.clear();
        if then_continue {
            self.screen = Screen::Check;
            self.run_checks()
        } else {
            Task::none()
        }
    }

    fn go(&mut self, screen: Screen) -> Task<Message> {
        self.screen = screen;
        if screen == Screen::Review {
            self.confirmed = false;
            self.boot_first = 0;
            self.plan = Loadable::Loading;
            if !self.images.is_empty() {
                let images = self.images.clone();
                let s = self.services.clone();
                return Task::perform(blocking(move || s.disk.plan(&images, s.mode)), Message::PlanLoaded);
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        theme::set(self.theme_kind);
        let logo = container(text("N").size(20).font(theme::semibold()).color(theme::on_accent()))
            .center_x(36)
            .center_y(36)
            .style(theme::fill(theme::accent(), 10.0));
        let mut header = row![
            logo,
            text("NoFlash").size(theme::T_TITLE).font(theme::semibold()),
            Space::new().width(Fill)
        ]
        .spacing(theme::S3)
        .align_y(Center);
        if self.services.mode == ExecutionMode::DryRun {
            header = header.push(widgets::badge("Practice mode: nothing on your disk changes", theme::warn()));
        }
        let mut switcher = row![].spacing(theme::S1).align_y(Center);
        for kind in theme::ThemeKind::ALL {
            switcher = switcher.push(
                button(text(kind.name()).size(12))
                    .padding([4, 10])
                    .style(theme::pill(kind == self.theme_kind))
                    .on_press(Message::SetTheme(kind)),
            );
        }
        header = header.push(switcher);
        if self.screen != Screen::Progress && self.screen != Screen::Guides {
            header = header.push(button(text("Guides").size(14)).padding([6, 12]).style(theme::ghost).on_press(Message::OpenGuides));
        }
        if self.screen != Screen::Progress && self.screen != Screen::Cleanup {
            header = header.push(button(text("Clean up").size(14)).padding([6, 12]).style(theme::ghost).on_press(Message::OpenCleanup));
        }

        let body = match self.screen {
            Screen::Source => screens::source::view(self),
            Screen::Check => screens::check::view(self),
            Screen::Review => screens::review::view(self),
            Screen::Progress => screens::progress::view(self),
            Screen::Done => screens::done::view(self),
            Screen::Cleanup => screens::cleanup::view(self),
            Screen::Guides => screens::guides::view(self),
        };

        let page = column![
            header,
            container(widgets::step_indicator(self.screen.step())).center_x(Fill),
            scrollable(container(body).padding([0, 6])).height(Fill),
        ]
        .spacing(theme::S4 + 2.0)
        .padding(theme::S5);
        container(page).width(Fill).height(Fill).into()
    }
}
