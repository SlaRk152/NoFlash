//! Screen 2: system check.

use iced::widget::{button, column, container, row, text, Space};
use iced::{Center, Color, Element, Fill};

use crate::ui::checks::{can_continue, Status};
use crate::ui::{theme, widgets, App, Message, Screen};

fn style_of(status: Status) -> (&'static str, Color) {
    match status {
        Status::Pass => ("Pass", theme::GOOD),
        Status::Warn => ("Warning", theme::WARN),
        Status::Fail => ("Blocked", theme::BAD),
        Status::Unknown => ("Unknown", theme::NEUTRAL),
        Status::NotAvailable => ("Not available yet", theme::NEUTRAL),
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
            list = list.push(text("Checking...").color(theme::MUTED));
            false
        }
        Some(items) => {
            for item in items {
                let (label, color) = style_of(item.status);
                list = list.push(
                    container(
                        row![
                            container(Space::new()).width(8).height(8).style(theme::fill(color, 4.0)),
                            column![text(item.title).size(16), text(&item.detail).size(14).color(theme::MUTED)]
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
    if let Some(iso) = &app.iso {
        page = page.push(
            text(format!("Image: {}", iso.path.display())).size(13).color(theme::MUTED),
        );
    }
    if blocked {
        page = page.push(widgets::notice::<Message>(
            "Something blocks the install",
            "Fix the items marked Blocked, then run the check again, or go back and choose another image.",
            theme::BAD,
        ));
    }
    page.push(
        row![
            button("Back").style(button::secondary).on_press(Message::Go(Screen::Source)),
            button("Check again").style(button::secondary).on_press_maybe(ready.then_some(Message::RerunChecks)),
            Space::new().width(Fill),
            button("Continue").padding([8, 22]).on_press_maybe((ready && !blocked).then_some(Message::Go(Screen::Review))),
        ]
        .spacing(10),
    )
    .into()
}
