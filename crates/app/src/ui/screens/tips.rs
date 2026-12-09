//! Short expandable tips shown inside the install flow. The same text is collected on the
//! Guides page (see `guides.rs`), so it lives here once, as constants.

use iced::widget::{button, column, container, row, text};
use iced::Element;

use crate::ui::{platform, theme, App, Message};

pub struct TipGroup {
    pub id: &'static str,
    pub title: &'static str,
    pub lines: &'static [&'static str],
}

const START_WINDOWS: &[&str] = &[
    "Windows must run in UEFI mode on a GPT disk. NoFlash checks this on the next screen.",
    "If BitLocker is on for C:, NoFlash suspends it for one restart so Windows does not ask for the recovery key. It turns back on automatically. Keep your recovery key at hand anyway.",
    "Keep at least 10 GiB free on C:. Plug in a charger if this is a laptop.",
    "Arch-based systems (Arch, Omarchy, CachyOS, ...) may need Secure Boot turned off in the firmware settings.",
];

const START_LINUX: &[&str] = &[
    "Linux must run in UEFI mode on a GPT disk. NoFlash checks this on the next screen.",
    "NoFlash needs room for the installer: unallocated space on the same disk, or a btrfs root filesystem it can shrink while it runs. Other filesystems (ext4, xfs, encrypted or LVM) cannot be shrunk while Linux runs from them.",
    "Keep at least 10 GiB free on /. Plug in a charger if this is a laptop.",
    "Arch-based systems (Arch, Omarchy, CachyOS, ...) may need Secure Boot turned off in the firmware settings.",
];

pub const START: TipGroup = TipGroup { id: "start", title: "Before you start", lines: platform::pick(START_WINDOWS, START_LINUX) };

pub const REVIEW: TipGroup = TipGroup {
    id: "review",
    title: "Tips for the restart",
    lines: &[
        "After you press Start, save your work. The restart happens when you choose it.",
        "If a distribution refuses to start with Secure Boot on, turn Secure Boot off in the firmware settings and try again.",
        "Back up important files, and the boot menu of any other Linux system, before you continue.",
    ],
};

pub const NEXT: TipGroup = TipGroup {
    id: "next",
    title: "What happens at the next restart",
    lines: &[
        "The computer starts the installer once. Install Linux onto its own disk or partition, not onto the NOFLASH one.",
        platform::pick(
            "After that, Windows is the default again. If the installer is skipped, simply restart again.",
            "After that, your current system is the default again. If the installer is skipped, simply restart again.",
        ),
    ],
};

const SPACE_WINDOWS: &[&str] = &[
    "Open Clean up in NoFlash. It removes the boot entry and the NOFLASH partition.",
    "Then extend C: in Windows Disk Management (right-click C: > Extend Volume).",
];

const SPACE_LINUX: &[&str] = &[
    "Open Clean up in NoFlash. It removes the boot entry and the NOFLASH partition.",
    "If NoFlash shrank your btrfs root, Clean up grows it back by itself. Otherwise the space is simply unallocated again.",
];

pub const SPACE: TipGroup = TipGroup { id: "space", title: "Getting the space back afterwards", lines: platform::pick(SPACE_WINDOWS, SPACE_LINUX) };

const BACK_WINDOWS: &[&str] = &[
    "Check that Secure Boot is off if the distribution needs that.",
    "Open the one-time boot menu at power-on (often F12, F11, Esc or F8) and pick the NoFlash entry.",
    "Some firmware ignores one-time boot requests. Run NoFlash as administrator and try again.",
];

const BACK_LINUX: &[&str] = &[
    "Check that Secure Boot is off if the distribution needs that.",
    "Open the one-time boot menu at power-on (often F12, F11, Esc or F8) and pick the NoFlash entry.",
    "Some firmware ignores one-time boot requests. Run NoFlash with root rights and try again.",
];

/// "The PC went straight back into the old system" (the id stays "windows").
pub const WINDOWS: TipGroup = TipGroup {
    id: "windows",
    title: platform::pick("The PC went straight into Windows?", "The PC went straight back into Linux?"),
    lines: platform::pick(BACK_WINDOWS, BACK_LINUX),
};

/// A small "Tips" block: a link-style header that expands to a few short lines.
fn tip<'a>(app: &App, g: &'static TipGroup) -> Element<'a, Message> {
    let open = app.open_tips.contains(g.id);
    let header = button(
        row![
            text("?").size(14).color(theme::accent_text()),
            text(g.title).size(14).color(theme::accent_text()),
            text(if open { "hide" } else { "show" }).size(12).color(theme::muted()),
        ]
        .spacing(8),
    )
    .style(theme::ghost)
    .padding([4, 6])
    .on_press(Message::ToggleTip(g.id));
    let mut col = column![header].spacing(6);
    if open {
        let mut body = column![].spacing(4);
        for l in g.lines {
            body = body.push(text(format!("-  {l}")).size(13));
        }
        col = col.push(container(body).padding([8, 12]).style(theme::inner_card));
    }
    col.into()
}

pub fn before_you_start(app: &App) -> Element<'_, Message> {
    tip(app, &START)
}

pub fn review_tips(app: &App) -> Element<'_, Message> {
    tip(app, &REVIEW)
}

pub fn done_tips(app: &App) -> Element<'_, Message> {
    column![tip(app, &NEXT), tip(app, &SPACE), tip(app, &WINDOWS)].spacing(4).into()
}
