//! Screen 1: choose an ISO file or a Linux distribution to download.

use iced::widget::{button, column, row, text_input};
use iced::{Center, Element, Fill};
use noflash_core::distro::{Arch, DistroRelease};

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
