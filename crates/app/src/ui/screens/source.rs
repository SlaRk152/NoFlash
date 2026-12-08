//! Screen 1: choose an ISO file or a Linux distribution to download.

use iced::widget::{button, column, row, text, text_input, Space};
use iced::{Center, Element, Fill};
use noflash_core::distro::{Arch, DistroRelease};

use crate::ui::util::format_bytes;
use crate::ui::{theme, widgets, App, Loadable, Message};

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
        .padding(10);
    if !app.inspecting {
        input = input.on_submit(Message::UsePath);
    }
    let own = widgets::card(
        column![
            widgets::heading("Use your own ISO image", "Pick a file you already have. Linux images work best; Windows images are accepted but only as input."),
            row![
                input.width(Fill),
                button("Browse...").style(button::secondary).padding([10, 16]).on_press_maybe((!app.inspecting).then_some(Message::Browse)),
                button(if app.inspecting { "Reading..." } else { "Use this ISO" })
                    .padding([10, 16])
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
            if err.not_available { theme::WARN } else { theme::BAD },
        ));
    }

    let mut list = column![widgets::heading(
        "Or download a Linux distribution",
        "Images come from the official sites and are checked before use."
    )]
    .spacing(12);

    match &app.catalog {
        Loadable::Loading => list = list.push(text("Loading the list...").color(theme::MUTED)),
        Loadable::Failed(e) => {
            list = list.push(widgets::notice::<Message>(
                if e.not_available { "The list is not available yet" } else { "Could not load the list" },
                e.message.clone(),
                if e.not_available { theme::WARN } else { theme::BAD },
            ));
            list = list.push(button("Try again").style(button::secondary).on_press(Message::RetryCatalog));
        }
        Loadable::Ready(releases) if releases.is_empty() => {
            list = list.push(text("No distributions are listed yet. Use your own ISO above.").color(theme::MUTED));
        }
        Loadable::Ready(releases) => {
            for (i, r) in releases.iter().enumerate() {
                let size = r.size_bytes.map(format_bytes).unwrap_or_else(|| "size unknown".into());
                list = list.push(
                    iced::widget::container(
                        row![
                            column![
                                text(format!("{}  {}", r.name, r.version)).size(17),
                                text(&r.summary).size(14).color(theme::MUTED),
                                text(size).size(13).color(theme::MUTED),
                            ]
                            .spacing(3)
                            .width(Fill),
                            Space::new().width(10),
                            button("Download").padding([8, 18]).on_press_maybe((!app.inspecting).then_some(Message::Download(i))),
                        ]
                        .align_y(Center),
                    )
                    .padding(14)
                    .style(theme::inner_card),
                );
            }
        }
    }
    page.push(widgets::card(list)).into()
}
