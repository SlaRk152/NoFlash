//! Screen 1: choose an ISO file or a Linux distribution to download.

use iced::widget::{button, column, container, row, text, text_input, Space};
use iced::{Center, Element, Fill};
use noflash_core::disk::MAX_SLOTS;
use noflash_core::distro::{Arch, DistroRelease};

use crate::ui::util::{file_name, format_bytes};
use crate::ui::{theme, widgets, App, Message};

/// Never offer Windows downloads; only the host architecture is useful.
pub fn is_offerable(r: &DistroRelease) -> bool {
    let name = format!("{} {}", r.id, r.name).to_lowercase();
    let arch_ok = match r.arch {
        Arch::X86_64 => std::env::consts::ARCH == "x86_64",
        Arch::Aarch64 => std::env::consts::ARCH == "aarch64",
    };
    arch_ok && !name.contains("windows")
}

pub fn view(app: &App) -> Element<'_, Message> {
    let can_use = !app.inspecting && !app.path_input.trim().is_empty();
    let mut input = text_input("C:\\Users\\you\\Downloads\\linux.iso", &app.path_input)
        .on_input(Message::PathChanged)
        .style(theme::input)
        .padding(10);
    if !app.inspecting {
        input = input.on_submit(Message::UsePath);
    }
    let own = widgets::card(
        column![
            widgets::heading("Use your own ISO image", "Pick a file you already have. Linux images work best; Windows images are accepted but only as input."),
            row![
                input.width(Fill),
                button("Browse...").style(theme::secondary).padding([8, 16]).padding([10, 16]).on_press_maybe((!app.inspecting).then_some(Message::Browse)),
                button("Add to list")
                    .style(theme::secondary)
                    .padding([10, 16])
                    .on_press_maybe((can_use && app.images.len() < MAX_SLOTS).then_some(Message::AddPath)),
                button(if app.inspecting { "Reading..." } else { "Use this ISO" })
                    .style(theme::primary)
                    .padding([10, 18])
                    .on_press_maybe(can_use.then_some(Message::UsePath)),
            ]
            .spacing(10)
            .align_y(Center),
        ]
        .spacing(14),
    );

    let mut page = column![own].spacing(16);
    if !app.images.is_empty() {
        page = page.push(image_list(app));
    }
    if let Some(err) = &app.source_error {
        page = page.push(widgets::notice::<Message>(
            if err.not_available { "Not available yet" } else { "That did not work" },
            err.message.clone(),
            if err.not_available { theme::warn() } else { theme::bad() },
        ));
    }

    let mut page = page;
    if let Some(banner) = super::boot_menu::banner(app) {
        page = page.push(banner);
    }
    page.push(super::catalog::view(app))
        .push(super::tips::before_you_start(app))
        .into()
}

/// "Images to install": one row per image, each with a remove button. One image is the
/// usual case; up to [`MAX_SLOTS`] each get their own partition and boot entry.
fn image_list(app: &App) -> Element<'_, Message> {
    let mut rows = column![].spacing(8);
    for (i, iso) in app.images.iter().enumerate() {
        rows = rows.push(
            container(
                row![
                    column![
                        text(file_name(&iso.path)).size(15).font(theme::semibold()),
                        text(format_bytes(iso.size_bytes)).size(13).color(theme::muted()),
                    ]
                    .spacing(2)
                    .width(Fill),
                    button(text("Remove").size(14)).style(theme::secondary).padding([6, 16]).on_press(Message::RemoveImage(i)),
                ]
                .spacing(10)
                .align_y(Center),
            )
            .padding([8, 12])
            .style(theme::inner_card),
        );
    }
    let hint = if app.images.len() == 1 {
        format!("You can add up to {MAX_SLOTS} images. Each one gets its own partition and boot entry.")
    } else {
        format!(
            "{} of {MAX_SLOTS} images. Each gets its own partition and boot entry; you choose which starts first.",
            app.images.len()
        )
    };
    widgets::card(
        column![
            widgets::heading("Images to install", "The images NoFlash puts on your computer."),
            rows,
            text(hint).size(13).color(theme::muted()),
            row![
                Space::new().width(Fill),
                button("Continue")
                    .style(theme::primary)
                    .padding([10, 22])
                    .on_press_maybe((!app.inspecting).then_some(Message::ContinueWithImages)),
            ],
        ]
        .spacing(12),
    )
}
