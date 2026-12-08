//! Screen 6: remove the boot entry and the NoFlash partition.

use iced::widget::{button, checkbox, column, row, text};
use iced::Element;
use noflash_core::ExecutionMode;

use crate::ui::util::format_bytes;
use crate::ui::{theme, widgets, App, CleanupState, Message};

pub fn view(app: &App) -> Element<'_, Message> {
    let back = button("Back").style(theme::secondary).padding([8, 16]).on_press(Message::Go(app.cleanup_return));
    let dry = app.services.mode == ExecutionMode::DryRun;

    let mut page = column![].spacing(16);
    match (&app.leftovers, &app.cleanup) {
        (_, CleanupState::Finished(Ok(()))) => {
            page = page.push(widgets::notice::<Message>(
                "Cleaned up",
                if dry {
                    "Dry run: nothing was really removed because nothing was really created."
                } else {
                    "The one-time boot entry and the NOFLASH partition were removed. You can extend C: again in Disk Management."
                },
                theme::good(),
            ));
            page = page.push(row![back]);
        }
        (None, state) => {
            if let CleanupState::Finished(Err(e)) = state {
                page = page.push(widgets::notice::<Message>("Clean up failed", e.message.clone(), theme::bad()));
            }
            page = page.push(widgets::card(
                column![
                    widgets::heading("Clean up", "Remove what NoFlash added."),
                    text("NoFlash has no record of an install from this session, so there is nothing it can safely remove from here. If an earlier run left a NOFLASH partition, delete it in Windows Disk Management and remove the boot entry in your firmware settings.").size(14),
                ]
                .spacing(12),
            ));
            page = page.push(row![back]);
        }
        (Some(l), state) => {
            let working = matches!(state, CleanupState::Working);
            if let CleanupState::Finished(Err(e)) = state {
                page = page.push(widgets::notice::<Message>(
                    if e.not_available { "Not available yet" } else { "Clean up failed" },
                    e.message.clone(),
                    if e.not_available { theme::warn() } else { theme::bad() },
                ));
            }
            page = page.push(widgets::card(
                column![
                    widgets::heading("Clean up", "This removes what NoFlash added. Windows and your files are not touched."),
                    text(format!("1.  Remove the boot entry \"{}\" (Boot{:04X}).", l.entry.description, l.entry.id)).size(14),
                    text(format!(
                        "2.  Delete partition {} on disk {} ({}, {}) and give the space back.",
                        l.partition.partition_number,
                        l.partition.disk_number,
                        l.partition.label,
                        format_bytes(l.partition.size_bytes)
                    ))
                    .size(14),
                    checkbox(app.cleanup_confirmed)
                        .label("I understand the NOFLASH partition and everything on it will be deleted.")
                        .on_toggle(Message::ToggleCleanupConfirm),
                ]
                .spacing(10),
            ));
            page = page.push(
                row![
                    back,
                    button(if working { "Removing..." } else { "Remove" })
                        .style(theme::danger).padding([8, 18])
                        .on_press_maybe((app.cleanup_confirmed && !working).then_some(Message::RunCleanup)),
                ]
                .spacing(10),
            );
        }
    }
    column![super::boot_menu::card(app), page].spacing(16).into()
}
