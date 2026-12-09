//! Screen 5: result.

use iced::widget::{button, column, radio, row, text, Space};
use iced::Element;

use crate::ui::util::format_bytes;
use noflash_core::ExecutionMode;

use crate::ui::{platform, theme, widgets, App, DoneState, Message};

pub fn view(app: &App) -> Element<'_, Message> {
    let dry = app.services.mode == ExecutionMode::DryRun;
    match &app.done {
        Some(DoneState::Installed) => {
            let (title, body) = if dry {
                (
                    "Dry run finished",
                    "Every step ran in dry-run mode, so nothing on your disk or in your firmware changed. Restarting will not start an installer.",
                )
            } else {
                (
                    "Ready to install",
                    if platform::LINUX {
                        "Restart your computer to start the installer. It will start once; after that, your current system is the default again. Save your work first."
                    } else {
                        "Restart your computer to start the installer. It will start once; after that, Windows is the default again. Save your work first."
                    },
                )
            };
            column![
                widgets::card(column![text(title).size(24).font(theme::semibold()).color(theme::good()), text(body).size(15)].spacing(10)),
                boot_choice(app),
                row![
                    button("Start over").style(theme::secondary).padding([8, 16]).on_press(Message::StartOver),
                    button("Undo and clean up").style(theme::secondary).padding([8, 16]).on_press(Message::OpenCleanup),
                ]
                .spacing(10),
                super::tips::done_tips(app),
            ]
            .spacing(16)
            .into()
        }
        Some(DoneState::Failed { error, back }) => {
            let color = if error.cancelled || error.not_available { theme::warn() } else { theme::bad() };
            let title = if error.cancelled {
                "Cancelled"
            } else if error.not_available {
                "Not available yet"
            } else {
                "The install did not finish"
            };
            column![
                widgets::notice::<Message>(title, error.message.clone(), color),
                text("NoFlash undoes what it started when a step fails.").size(13).color(theme::muted()),
                row![
                    button("Back to the plan").on_press(Message::Go(*back)),
                    button("Start over").style(theme::secondary).padding([8, 16]).on_press(Message::StartOver),
                    button("Clean up").style(theme::secondary).padding([8, 16]).on_press(Message::OpenCleanup),
                ]
                .spacing(10),
            ]
            .spacing(16)
            .into()
        }
        None => button("Start over").on_press(Message::StartOver).into(),
    }
}

/// With several installed images: which one the next restart starts. Choosing another
/// one changes `BootNext` right away; nothing else is touched.
fn boot_choice(app: &App) -> Element<'_, Message> {
    let Some(l) = app.leftovers.as_ref().filter(|l| l.slots.len() > 1) else {
        return Space::new().into();
    };
    let mut choices = column![
        text("Boot into this next").size(16).font(theme::semibold()),
        text("The computer starts the chosen one at the next restart only. Change it here any time before restarting.")
            .size(13)
            .color(theme::muted()),
    ]
    .spacing(8);
    for (i, slot) in l.slots.iter().enumerate() {
        let (Some(partition), Some(entry)) = (&slot.partition, &slot.boot_entry) else { continue };
        choices = choices.push(radio(
            format!(
                "{}  (partition {} {}, {}, Boot{:04X})",
                slot.name,
                partition.partition_number,
                partition.label,
                format_bytes(partition.size_bytes),
                entry.id
            ),
            i,
            Some(l.boot_next),
            Message::SetBootNext,
        ));
    }
    if let Some(e) = &app.boot_next_error {
        choices = choices.push(widgets::notice::<Message>("Could not change the next boot", e.message.clone(), theme::bad()));
    }
    widgets::card(choices)
}
