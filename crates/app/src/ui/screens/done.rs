//! Screen 5: result.

use iced::widget::{button, column, row, text};
use iced::Element;
use noflash_core::ExecutionMode;

use crate::ui::{theme, widgets, App, DoneState, Message};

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
                    "Restart your computer to start the installer. It will start once; after that, Windows is the default again. Save your work first.",
                )
            };
            column![
                widgets::card(column![text(title).size(24).font(theme::semibold()).color(theme::good()), text(body).size(15)].spacing(10)),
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
