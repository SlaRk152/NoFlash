//! Screen 6: remove the boot entry and the NoFlash partition.

use iced::widget::{button, checkbox, column, row, text};
use iced::Element;
use noflash_core::ExecutionMode;

use crate::ui::util::format_bytes;
use crate::ui::{platform, theme, widgets, App, CleanupState, Message};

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
                    platform::pick(
                        "The NoFlash boot entries and partitions were removed. You can extend C: again in Disk Management.",
                        "The NoFlash boot entries and partitions were removed. A btrfs root that NoFlash shrank was grown back.",
                    )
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
                    text(platform::pick(
                        "NoFlash has no record of an install from this session, so there is nothing it can safely remove from here. If an earlier run left a NOFLASH partition, delete it in Windows Disk Management and remove the boot entry in your firmware settings.",
                        "NoFlash has no record of an install from this session, so there is nothing it can safely remove from here. If an earlier run left a NOFLASH partition, delete it with a partition tool (for example GParted) and remove the boot entry with efibootmgr or in your firmware settings.",
                    )).size(14),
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
                    widgets::heading(
                        "Clean up",
                        platform::pick(
                            "This removes what NoFlash added. Windows and your files are not touched.",
                            "This removes what NoFlash added. Your system and your files are not touched.",
                        ),
                    ),
                    removal_list(l),
                    checkbox(app.cleanup_confirmed)
                        .label("I understand the NoFlash partitions and everything on them will be deleted.")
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

/// Every boot entry and partition NoFlash made, in the order they are removed:
/// the partition nearest the end of the disk first, each entry before its partition.
fn removal_list(l: &crate::ui::Leftovers) -> Element<'_, Message> {
    let mut order: Vec<_> = l.slots.iter().collect();
    order.sort_by_key(|s| (s.partition.disk_number, std::cmp::Reverse(s.partition.offset_bytes)));
    let mut list = column![].spacing(6);
    let mut n = 1;
    for slot in order {
        list = list.push(
            text(format!("{n}.  Remove the boot entry \"{}\" (Boot{:04X}).", slot.boot_entry.description, slot.boot_entry.id)).size(14),
        );
        list = list.push(
            text(format!(
                "{}.  Delete partition {} on disk {} ({}, {}) and give the space back.",
                n + 1,
                slot.partition.partition_number,
                slot.partition.disk_number,
                slot.partition.label,
                format_bytes(slot.partition.size_bytes)
            ))
            .size(14),
        );
        n += 2;
    }
    list.into()
}
