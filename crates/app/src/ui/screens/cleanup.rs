//! Screen 6: remove the boot entry and the NoFlash partition.

use iced::widget::{button, checkbox, column, row, text};
use iced::Element;
use noflash_core::ExecutionMode;

use crate::ui::util::format_bytes;
use crate::ui::{platform, theme, widgets, App, CleanupState, Discovery, Message};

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
                        "The NoFlash boot entries and partitions were removed and the space went back to C:.",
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
            let mut card = column![widgets::heading("Clean up", "Remove what NoFlash added.")].spacing(12);
            match &app.discovery {
                Discovery::Working | Discovery::Idle => {
                    card = card.push(text("Looking for boot entries and partitions that NoFlash made earlier...").size(14).color(theme::muted()));
                }
                Discovery::Nothing => {
                    card = card.push(
                        text("NoFlash found no boot entries or partitions of its own on this computer, so there is nothing to remove.").size(14),
                    );
                }
                Discovery::Failed(e) => {
                    card = card.push(widgets::notice::<Message>("Could not look for earlier installs", e.message.clone(), theme::warn()));
                    card = card.push(text(platform::pick(
                        "Reading the firmware boot entries needs administrator rights. Restart NoFlash as administrator and open Clean up again.",
                        "Reading and removing partitions needs root rights. Restart NoFlash with root rights and open Clean up again.",
                    )).size(14));
                    card = card.push(
                        button(platform::RESTART_ELEVATED).style(theme::primary).padding([8, 18]).on_press(Message::Elevate { real: false }),
                    );
                }
            }
            page = page.push(widgets::card(card));
            page = page.push(
                row![back, button("Look again").style(theme::secondary).padding([8, 16]).on_press(Message::OpenCleanup)].spacing(10),
            );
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
    // The same order `remove_installed` uses: slots without a partition first, then the lowest offset first.
    let mut order: Vec<_> = l.slots.iter().collect();
    order.sort_by_key(|s| s.partition.iter().chain(&s.data_partition).map(|p| (p.disk_number, p.offset_bytes)).min());
    let mut list = column![].spacing(6);
    let mut n = 1;
    for slot in order {
        if let Some(entry) = &slot.boot_entry {
            list = list.push(text(format!("{n}.  Remove the boot entry \"{}\" (Boot{:04X}).", entry.description, entry.id)).size(14));
            n += 1;
        }
        // The data partition (NTFS, for files of 4 GiB or more) lies below the FAT32 one: it goes first.
        let mut parts: Vec<&noflash_core::disk::PreparedPartition> = slot.data_partition.iter().chain(&slot.partition).collect();
        parts.sort_by_key(|p| p.offset_bytes);
        for p in &parts {
            let on_disk = if platform::LINUX { String::new() } else { format!(" on disk {}", p.disk_number) };
            list = list.push(
                text(format!(
                    "{n}.  Delete partition {}{on_disk} ({}, {}) and give the space back.",
                    p.partition_number,
                    p.label,
                    format_bytes(p.size_bytes)
                ))
                .size(14),
            );
            n += 1;
        }
        if slot.partition.is_none() {
            list = list.push(text(format!("      (the partition of \"{}\" no longer exists)", slot.name)).size(13).color(theme::muted()));
        }
    }
    list.into()
}
