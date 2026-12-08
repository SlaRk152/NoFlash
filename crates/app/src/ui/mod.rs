//! The iced user interface. English only.
//! Owner: UI agent. Touch only files under `crates/app/src/ui/`.

mod checks;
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
use noflash_core::boot::{BootEntry, MissingEntry, SecureBootState};
use noflash_core::disk::{InstallPlan, PreparedPartition};
use noflash_core::distro::{DistroRelease, SecureBootSupport};
use noflash_core::iso::IsoImage;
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
            size: iced::Size::new(980.0, 720.0),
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
    /// For a download: continue straight to the checks once the image is verified.
    pub then_install: bool,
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

/// What an install left behind, kept so it can be undone.
#[derive(Clone)]
pub(crate) struct Leftovers {
    pub partition: PreparedPartition,
    pub entry: BootEntry,
}

pub(crate) struct App {
    services: Services,
    screen: Screen,

    theme_kind: theme::ThemeKind,

    // Source
    catalog: Loadable<Vec<DistroRelease>>,
    path_input: String,
    inspecting: bool,
    source_error: Option<AppError>,
    catalog_open: bool,
    open_groups: HashSet<usize>,
    open_tips: HashSet<&'static str>,
    /// Secure Boot state of this PC, once read.
    secure_boot: Option<SecureBootState>,
    /// What the catalog says about the downloaded distribution (None for an own ISO).
    chosen_secure_boot: Option<(String, SecureBootSupport)>,
    guides_return: Screen,

    // Check
    iso: Option<IsoImage>,
    checks: Option<Vec<checks::CheckItem>>,

    // Review
    plan: Loadable<InstallPlan>,
    confirmed: bool,

    // Progress / Done
    running: Option<Running>,
    done: Option<DoneState>,

    // Cleanup
    leftovers: Option<Leftovers>,
    cleanup: CleanupState,
    cleanup_confirmed: bool,
    cleanup_return: Screen,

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
    UsePath,
    Inspected(Result<IsoImage, AppError>),
    /// Download a catalog entry; the flag continues to the checks when it succeeds.
    Download(usize, bool),
    ChecksDone(Result<Vec<checks::CheckItem>, AppError>),
    RerunChecks,
    PlanLoaded(Result<InstallPlan, AppError>),
    ToggleConfirm(bool),
    StartInstall,
    Job(JobEvent),
    CancelJob,
    Go(Screen),
    OpenCleanup,
    ToggleCleanupConfirm(bool),
    RunCleanup,
    CleanupDone(Result<(), AppError>),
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
            source_error: None,
            catalog_open: false,
            open_groups: HashSet::from([0]),
            open_tips: HashSet::from([screens::guides::FIRST_OPEN]),
            secure_boot: None,
            chosen_secure_boot: None,
            guides_return: Screen::Source,
            iso: None,
            checks: None,
            plan: Loadable::Loading,
            confirmed: false,
            running: None,
            done: None,
            leftovers: None,
            cleanup: CleanupState::Idle,
            cleanup_confirmed: false,
            cleanup_return: Screen::Source,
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
        let Some(iso) = self.iso.clone() else { return Task::none() };
        self.checks = None;
        let s = self.services.clone();
        Task::perform(blocking(move || Ok(checks::run(&s, &iso))), Message::ChecksDone)
    }

    fn start_job(&mut self, job: Job, title: String) -> Task<Message> {
        let cancel = CancelToken::new();
        self.running = Some(Running {
            title,
            stages: job.stages(),
            cancel: cancel.clone(),
            last: None,
            cancelling: false,
            then_install: false,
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
            Message::UsePath => {
                let path = self.path_input.trim().trim_matches('"').to_string();
                if path.is_empty() {
                    self.source_error = Some(AppError::internal("Enter the path of an ISO file or use Browse."));
                    return Task::none();
                }
                self.source_error = None;
                self.chosen_secure_boot = None;
                self.inspecting = true;
                let s = self.services.clone();
                return Task::perform(blocking(move || s.iso.inspect(path.as_ref())), Message::Inspected);
            }
            Message::Inspected(result) => {
                self.inspecting = false;
                match result {
                    Ok(iso) => return self.accept_iso(iso),
                    Err(e) => self.source_error = Some(e),
                }
            }
            Message::Download(index, then_install) => {
                if let Loadable::Ready(list) = &self.catalog {
                    if let Some(release) = list.get(index).cloned() {
                        self.source_error = None;
                        self.chosen_secure_boot = Some((release.name.clone(), release.secure_boot));
                        let title = format!("Downloading {} {}", release.name, release.version);
                        let task = self.start_job(Job::Download(release), title);
                        if let Some(r) = &mut self.running {
                            r.then_install = then_install;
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
            Message::StartInstall => {
                if let (true, Loadable::Ready(plan)) = (self.confirmed, &self.plan) {
                    let plan = plan.clone();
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
                let then_install = self.running.as_ref().is_some_and(|r| r.then_install);
                self.running = None;
                match result {
                    Ok(JobOutput::Downloaded(iso)) if then_install => return self.accept_iso(iso),
                    Ok(JobOutput::Downloaded(iso)) => {
                        // Plain download: back to the source picker with the verified file filled in.
                        self.path_input = iso.path.display().to_string();
                        self.screen = Screen::Source;
                    }
                    Ok(JobOutput::Installed(outcome)) => {
                        self.leftovers =
                            Some(Leftovers { partition: outcome.partition, entry: outcome.boot_entry });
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
                return self.check_boot_menu();
            }
            Message::ToggleCleanupConfirm(v) => self.cleanup_confirmed = v,
            Message::RunCleanup => {
                if let (true, Some(l)) = (self.cleanup_confirmed, self.leftovers.clone()) {
                    self.cleanup = CleanupState::Working;
                    let s = self.services.clone();
                    return Task::perform(
                        blocking(move || {
                            // The boot entry goes first so the firmware never points at a missing partition.
                            s.boot.remove_entry(&l.entry, s.mode)?;
                            s.disk.remove(&l.partition, s.mode)
                        }),
                        Message::CleanupDone,
                    );
                }
            }
            Message::CleanupDone(result) => {
                if result.is_ok() {
                    self.leftovers = None;
                }
                self.cleanup_confirmed = false;
                self.cleanup = CleanupState::Finished(result);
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
                    self.elevate_note = Some(
                        "No problem, nothing was changed. NoFlash stays open without administrator rights.".into(),
                    );
                }
                Ok(crate::elevate::Outcome::Failed(e)) => {
                    self.elevate_note = Some(format!("Windows could not restart NoFlash as administrator: {e}"));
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
                self.iso = None;
                self.chosen_secure_boot = None;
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

    fn accept_iso(&mut self, iso: IsoImage) -> Task<Message> {
        self.iso = Some(iso);
        self.screen = Screen::Check;
        self.run_checks()
    }

    fn go(&mut self, screen: Screen) -> Task<Message> {
        self.screen = screen;
        if screen == Screen::Review {
            self.confirmed = false;
            self.plan = Loadable::Loading;
            if let Some(iso) = self.iso.clone() {
                let s = self.services.clone();
                return Task::perform(blocking(move || s.disk.plan(&iso, s.mode)), Message::PlanLoaded);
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
