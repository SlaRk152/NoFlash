//! Boot menu protection: shows entries the firmware dropped and offers to restore them.

use iced::widget::{button, checkbox, column, row, text};
use iced::Element;
use noflash_core::boot::MissingEntry;
use noflash_core::ExecutionMode;

use crate::ui::{theme, widgets, App, BootMenuState, Message, RestoreState};

fn missing(app: &App) -> Option<&[MissingEntry]> {
    match &app.boot_menu {
        BootMenuState::Checked(list) if !list.is_empty() => Some(list),
        _ => None,
    }
}

fn entry_lines<'a>(list: &[MissingEntry]) -> iced::widget::Column<'a, Message> {
    let mut col = column![].spacing(2);
    for e in list {
        col = col.push(text(format!("  -  {} (Boot{:04X})", e.description, e.id)).size(14));
    }
    col
}

/// A short heads-up on the first screen when entries are missing.
pub fn banner(app: &App) -> Option<Element<'_, Message>> {
    let list = missing(app)?;
    let names: Vec<&str> = list.iter().map(|e| e.description.as_str()).collect();
    Some(
        column![
            widgets::notice::<Message>(
                "Some boot menu entries are missing",
                format!(
                    "NoFlash saved your boot menu earlier and these are gone now: {}. You can put them back in Clean up.",
                    names.join(", ")
                ),
                theme::warn(),
            ),
            row![button("Review and restore").style(theme::secondary).padding([8, 16]).on_press(Message::OpenCleanup)],
        ]
        .spacing(8)
        .into(),
    )
}

/// The restore card on the Clean up screen.
pub fn card(app: &App) -> Element<'_, Message> {
    let dry = app.services.mode == ExecutionMode::DryRun;
    let mut col = column![widgets::heading(
        "Boot menu",
        "NoFlash saves your firmware boot menu before it adds an entry, and can put back entries the firmware dropped."
    )]
    .spacing(12);

    if let RestoreState::Finished(result) = &app.restore {
        col = col.push(match result {
            Ok(list) if list.is_empty() => {
                widgets::notice::<Message>("Nothing to restore", "All saved entries are present.", theme::good())
            }
            Ok(list) => {
                let names: Vec<String> = list.iter().map(|e| e.description.clone()).collect();
                widgets::notice::<Message>(
                    if dry { "Dry run: would restore" } else { "Boot entries restored" },
                    names.join(", "),
                    theme::good(),
                )
            }
            Err(e) => widgets::notice::<Message>(
                if e.not_available { "Not available yet" } else { "Restoring failed" },
                e.message.clone(),
                if e.not_available { theme::warn() } else { theme::bad() },
            ),
        });
    }

    match &app.boot_menu {
        BootMenuState::Checking => col = col.push(text("Checking the boot menu...").color(theme::muted())),
        BootMenuState::Failed(e) => {
            col = col.push(widgets::notice::<Message>("Could not check the boot menu", e.message.clone(), theme::warn()));
        }
        BootMenuState::Checked(list) if list.is_empty() => {
            col = col.push(text("No saved boot entries are missing. Nothing to restore.").size(14).color(theme::muted()));
        }
        BootMenuState::Checked(list) => {
            let working = matches!(app.restore, RestoreState::Working);
            col = col
                .push(text("These saved entries are no longer in the firmware boot menu:").size(14))
                .push(entry_lines(list))
                .push(
                    checkbox(app.restore_confirmed)
                        .label("Write these entries back to the firmware boot menu.")
                        .on_toggle(Message::ToggleRestoreConfirm),
                )
                .push(
                    button(if working { "Restoring..." } else { "Restore boot entries" })
                        .on_press_maybe((app.restore_confirmed && !working).then_some(Message::RunRestore)),
                );
        }
    }
    widgets::card(col)
}
