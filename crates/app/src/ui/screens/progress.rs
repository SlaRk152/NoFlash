//! Screen 4: progress of a download or an install.

use iced::widget::{button, column, container, progress_bar, row, text, Space};
use iced::{Center, Element, Fill};
use noflash_core::progress::Stage;

use crate::ui::util::format_bytes;
use crate::ui::worker::stage_label;
use crate::ui::{theme, widgets, App, Message};

pub fn view(app: &App) -> Element<'_, Message> {
    let Some(r) = &app.running else {
        return text("Nothing is running.").into();
    };
    let current = r.last.as_ref().map(|e| e.stage);
    let current_idx = current.and_then(|c| r.stages.iter().position(|s| *s == c)).unwrap_or(0);

    let mut stages = column![].spacing(10);
    for (i, stage) in r.stages.iter().enumerate() {
        let (color, label_color) = if current == Some(Stage::Done) || i < current_idx {
            (theme::good(), theme::muted())
        } else if i == current_idx {
            (theme::accent(), theme::ink())
        } else {
            (theme::border(), theme::muted())
        };
        stages = stages.push(
            row![
                container(Space::new()).width(10).height(10).style(theme::fill(color, 5.0)),
                text(stage_label(*stage)).size(15).color(label_color),
            ]
            .spacing(12)
            .align_y(Center),
        );
    }

    let mut bar = column![].spacing(6);
    if let Some(e) = &r.last {
        match e.total {
            Some(total) if total > 0 => {
                bar = bar
                    .push(progress_bar(0.0..=1.0, (e.done as f32 / total as f32).clamp(0.0, 1.0)).girth(10).style(theme::progress))
                    .push(
                        text(format!(
                            "{} of {}  ({:.0}%)",
                            format_bytes(e.done),
                            format_bytes(total),
                            e.done as f64 / total as f64 * 100.0
                        ))
                        .size(13)
                        .color(theme::muted()),
                    );
            }
            _ => {
                bar = bar.push(text("Working...").size(13).color(theme::muted()));
            }
        }
        if let Some(m) = &e.message {
            bar = bar.push(text(m).size(13).color(theme::muted()));
        }
    } else {
        bar = bar.push(text("Starting...").size(13).color(theme::muted()));
    }

    let cancel_label = if r.cancelling { "Cancelling..." } else { "Cancel" };
    column![
        widgets::card(
            column![
                text(&r.title).size(theme::T_H1).font(theme::semibold()),
                stages,
                bar,
                row![
                    Space::new().width(Fill),
                    button(cancel_label)
                        .style(theme::danger).padding([8, 18])
                        .on_press_maybe((!r.cancelling).then_some(Message::CancelJob)),
                ],
            ]
            .spacing(20)
        ),
        text("Please keep this window open. Cancelling stops at the next safe point and undoes what was started.")
            .size(13)
            .color(theme::muted()),
    ]
    .spacing(14)
    .into()
}
