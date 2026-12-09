//! Screen 2: system check.

use iced::widget::{button, column, container, row, text, Space};
use iced::{Center, Color, Element, Fill};

use noflash_core::ExecutionMode;

use crate::ui::checks::{can_continue, needs_admin, Status};
use crate::ui::{platform, theme, widgets, App, Message, Screen};

fn style_of(status: Status) -> (&'static str, Color) {
    match status {
        Status::Pass => ("Pass", theme::good()),
        Status::Warn => ("Warning", theme::warn()),
        Status::Fail => ("Blocked", theme::bad()),
        Status::Unknown => ("Unknown", theme::neutral()),
        Status::NotAvailable => ("Not available yet", theme::neutral()),
    }
}

pub fn view(app: &App) -> Element<'_, Message> {
    let mut list = column![widgets::heading(
        "Checking your computer",
        "NoFlash looks at your system before it plans anything. Nothing is changed."
    )]
    .spacing(12);

    let ready = match &app.checks {
        None => {
            list = list.push(text("Checking...").color(theme::muted()));
            false
        }
        Some(items) => {
            for item in items {
                let (label, color) = style_of(item.status);
                list = list.push(
                    container(
                        row![
                            container(Space::new()).width(8).height(8).style(theme::fill(color, 4.0)),
                            column![text(item.title).size(16).font(theme::semibold()), text(&item.detail).size(14).color(theme::muted())]
                                .spacing(3)
                                .width(Fill),
                            widgets::badge(label, color),
                        ]
                        .spacing(14)
                        .align_y(Center),
                    )
                    .padding(14)
                    .style(theme::inner_card),
                );
            }
            true
        }
    };

    let blocked = app.checks.as_ref().is_some_and(|c| !can_continue(c));
    let mut page = column![widgets::card(list)].spacing(16);
    for iso in &app.images {
        page = page.push(text(format!("Image: {}", iso.path.display())).size(13).color(theme::muted()));
    }
    if blocked {
        page = page.push(widgets::notice::<Message>(
            "Something blocks the install",
            "Fix the items marked Blocked, then run the check again, or go back and choose another image.",
            theme::bad(),
        ));
    }
    if let Some(note) = &app.elevate_note {
        page = page.push(widgets::notice::<Message>(platform::ADMIN_TITLE, note.as_str(), theme::warn()));
    }
    let needs_admin = app.checks.as_ref().is_some_and(|c| needs_admin(c));
    if needs_admin {
        page = page.push(
            button(platform::RESTART_ELEVATED)
                .style(theme::primary)
                .padding([8, 18])
                .on_press(Message::Elevate { real: false }),
        );
    }
    if app.services.mode == ExecutionMode::DryRun {
        let mut practice = column![
            text("Practice mode: nothing on your disk changes").size(14).font(theme::semibold()),
        ]
        .spacing(10);
        if app.switch_real_open {
            practice = practice.push(widgets::notice::<Message>(
                "Switch to real mode?",
                platform::pick(
                    "Real mode will shrink your C: drive and write a new boot entry. NoFlash asks for administrator rights and restarts. Back up your files first.",
                    "Real mode will create new partitions on your disk (from unallocated space, or by shrinking a btrfs root filesystem) and write a new boot entry. NoFlash asks for root rights and restarts. Back up your files first.",
                ),
                theme::bad(),
            ));
            practice = practice.push(
                row![
                    button("Cancel").style(theme::secondary).padding([8, 16]).on_press(Message::ToggleSwitchReal(false)),
                    button("Restart in real mode").style(theme::danger).padding([8, 16]).on_press(Message::Elevate { real: true }),
                ]
                .spacing(10),
            );
        } else {
            practice = practice.push(
                button("Switch to real mode")
                    .style(theme::secondary)
                    .padding([8, 16])
                    .on_press(Message::ToggleSwitchReal(true)),
            );
        }
        page = page.push(widgets::card(practice));
    }
    page.push(
        row![
            button("Back").style(theme::secondary).padding([8, 16]).on_press(Message::Go(Screen::Source)),
            button("Check again").style(theme::secondary).padding([8, 16]).on_press_maybe(ready.then_some(Message::RerunChecks)),
            Space::new().width(Fill),
            button("Continue").padding([8, 22]).on_press_maybe((ready && !blocked).then_some(Message::Go(Screen::Review))),
        ]
        .spacing(10),
    )
    .into()
}
