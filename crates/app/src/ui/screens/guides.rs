//! The Guides page: Secure Boot, how to turn it off, tips, and what NoFlash does to the PC.

use iced::widget::{button, column, container, row, text};
use iced::{Element, Fill};
use noflash_core::boot::SecureBootState;

use super::tips::{self, TipGroup};
use crate::ui::{platform, theme, widgets, App, Message};

/// Id of the section that is open when the page is first shown.
pub const FIRST_OPEN: &str = "g-secure";

fn section<'a>(
    app: &App,
    id: &'static str,
    title: &'a str,
    subtitle: &'a str,
    body: impl FnOnce() -> Element<'a, Message>,
) -> Element<'a, Message> {
    let open = app.open_tips.contains(id);
    let mut col = column![widgets::accordion_header(title, Some(subtitle), String::new(), open, Message::ToggleTip(id))]
        .spacing(10);
    if open {
        col = col.push(container(body()).padding([12, 14]).width(Fill).style(theme::inner_card));
    }
    widgets::card(col)
}

fn para<'a>(s: &'a str) -> Element<'a, Message> {
    text(s).size(14).into()
}

fn heading<'a>(s: &'a str) -> Element<'a, Message> {
    text(s).size(15).font(theme::semibold()).into()
}

fn bullets<'a>(lines: &[&'a str]) -> Element<'a, Message> {
    let mut col = column![].spacing(4);
    for l in lines {
        col = col.push(text(format!("-  {l}")).size(14));
    }
    col.into()
}

fn status(app: &App) -> Element<'_, Message> {
    match app.secure_boot {
        None => text("Checking Secure Boot on this PC...").size(14).color(theme::muted()).into(),
        Some(SecureBootState::On) => widgets::notice::<Message>(
            "Secure Boot is ON on this PC",
            "Most mainstream distributions start fine. Arch-based systems, NixOS and a few others need it turned off.",
            theme::warn(),
        ),
        Some(SecureBootState::Off) => widgets::notice::<Message>(
            "Secure Boot is OFF on this PC",
            "Any installer in the list can start.",
            theme::good(),
        ),
        Some(SecureBootState::Unknown) => widgets::notice::<Message>(
            "Secure Boot state unknown",
            "NoFlash could not read it. Look in your firmware settings, or just try an installer.",
            theme::muted(),
        ),
    }
}

fn secure_boot_body(app: &App) -> Element<'_, Message> {
    column![
        status(app),
        heading("What is it?"),
        para(platform::pick(
            "Secure Boot is a firmware feature. It only lets the computer start programs that carry a trusted signature. It keeps malware out of the early start-up. Windows is happy with it either way.",
            "Secure Boot is a firmware feature. It only lets the computer start programs that carry a trusted signature. It keeps malware out of the early start-up. Most mainstream distributions are happy with it either way.",
        )),
        heading("Usually starts with Secure Boot on"),
        para("Ubuntu and its flavours (Kubuntu, ...), Linux Mint, Zorin, elementary OS, Fedora, openSUSE, Debian, Bazzite. These use a signed loader (shim). Bazzite asks you to enroll its key once while installing (the password is shown on its screen)."),
        heading("Usually needs Secure Boot off"),
        para("Arch Linux and Arch-based systems (CachyOS, EndeavourOS, Manjaro, Omarchy, Garuda), Pop!_OS, Nobara, NixOS, Void and most small or new distributions."),
        heading("Not sure?"),
        para("Kali is marked \"may need Secure Boot off\". If the installer does not start, or you see a security violation message, turn Secure Boot off and try again. The catalog shows a small badge on every distribution."),
        para("Some distributions that start fine can still ask for extra steps after installing (for example NVIDIA drivers on Secure Boot). That is a Linux topic, not NoFlash."),
    ]
    .spacing(8)
    .into()
}

fn turn_off_body<'a>() -> Element<'a, Message> {
    let from_system: Element<'a, Message> = if platform::LINUX {
        column![
            heading("From Linux"),
            bullets(&[
                "Save your work first.",
                "Run \"systemctl reboot --firmware-setup\" in a terminal.",
                "The computer restarts straight into the firmware settings.",
            ]),
        ]
        .spacing(8)
        .into()
    } else {
        column![
            heading("From Windows"),
            bullets(&[
                "Open Settings > System > Recovery.",
                "Next to Advanced startup choose Restart now. Save your work first.",
                "Pick Troubleshoot > Advanced options > UEFI Firmware Settings > Restart.",
            ]),
        ]
        .spacing(8)
        .into()
    };
    column![
        from_system,
        heading("Or with a key at power-on"),
        para("Restart and tap the firmware key as soon as the logo appears. Common keys: F2 (Acer, ASUS, Samsung, Lenovo), Del (most desktop boards, MSI, Gigabyte), F10 (HP), F12 (Dell, Lenovo boot menu), Esc (HP, ASUS menu)."),
        heading("In the firmware"),
        bullets(&[
            "Look for Security, Boot or Authentication, then Secure Boot.",
            "Set it to Disabled (some firmware wants \"Other OS\" or a key reset). Save and exit, often F10.",
            "If the option is greyed out, set an administrator or supervisor password first.",
        ]),
        heading("Afterwards"),
        para(platform::pick(
            "You can turn Secure Boot back on whenever you like. Windows starts fine with it on. Your files are not touched.",
            "You can turn Secure Boot back on whenever you like. Most mainstream distributions start fine with it on. Your files are not touched.",
        )),
    ]
    .spacing(8)
    .into()
}

fn tips_body<'a>() -> Element<'a, Message> {
    let groups: [&'static TipGroup; 5] = [&tips::START, &tips::REVIEW, &tips::NEXT, &tips::SPACE, &tips::WINDOWS];
    let mut col = column![].spacing(10);
    for g in groups {
        let mut lines = column![text(g.title).size(15).font(theme::semibold())].spacing(4);
        for l in g.lines {
            lines = lines.push(text(format!("-  {l}")).size(14));
        }
        col = col.push(lines);
    }
    col.into()
}

fn what_body<'a>() -> Element<'a, Message> {
    column![
        para("NoFlash changes as little as it can. When you press Start, it:"),
        bullets(&[
            platform::pick(
                "Shrinks C: a little to make room.",
                "Uses unallocated space on the disk, or shrinks a btrfs root filesystem a little, to make room.",
            ),
            "Creates a small FAT32 partition named NOFLASH and copies the installer onto it. Images with a file of 4 GiB or more (Kubuntu, Nobara) also get a second NTFS partition named NOFLASH-DATA for those files, because FAT32 cannot hold them (Windows only for now).",
            "Adds a one-time UEFI boot entry for the next restart only.",
        ]),
        para(platform::pick(
            "It saves your boot menu first and can restore entries the firmware dropped. Windows stays the default and your files are not touched.",
            "It saves your boot menu first and can restore entries the firmware dropped. Your current system stays the default and your files are not touched.",
        )),
    ]
    .spacing(8)
    .into()
}

fn remove_body<'a>() -> Element<'a, Message> {
    column![
        para("Done with the installer? Give the space back:"),
        bullets(&[
            "Open Clean up. It removes the boot entry and the NOFLASH partition.",
            platform::pick(
                "Then extend C: in Disk Management (right-click C: > Extend Volume).",
                "If NoFlash shrank your btrfs root, Clean up grows it back by itself.",
            ),
        ]),
        row![button("Open Clean up").style(theme::secondary).padding([8, 16]).on_press(Message::OpenCleanup)],
    ]
    .spacing(8)
    .into()
}

pub fn view(app: &App) -> Element<'_, Message> {
    let back = button("Back").style(theme::secondary).padding([8, 16]).on_press(Message::Go(app.guides_return));
    column![
        widgets::card(widgets::heading("Guides", "Short answers to the questions that come up most.")),
        section(app, "g-secure", "Secure Boot", "What it is and which distributions need it off", || secure_boot_body(app)),
        section(app, "g-off", "How to turn Secure Boot off", "A few steps in your firmware settings", turn_off_body),
        section(app, "g-tips", "Tips", "Before you start, the restart, and if something goes wrong", tips_body),
        section(app, "g-what", "What NoFlash does to your PC", "Nothing hidden", what_body),
        section(app, "g-remove", "How to remove the NoFlash partition", "Clean up in two clicks", remove_body),
        row![back],
    ]
    .spacing(16)
    .into()
}

