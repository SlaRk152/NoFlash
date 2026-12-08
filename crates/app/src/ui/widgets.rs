//! Reusable building blocks: step indicator, cards, badges, partition bar.

use iced::widget::{column, container, row, text, Space};
use iced::{Center, Color, Element, Fill, FillPortion, Length};

use super::theme;

pub const STEPS: [&str; 5] = ["Source", "Check", "Review", "Install", "Done"];

pub fn step_indicator<'a, M: 'a>(current: usize) -> Element<'a, M> {
    let mut r = row![].align_y(Center).spacing(8);
    for (i, name) in STEPS.iter().enumerate() {
        let color = if i < current {
            theme::GOOD
        } else if i == current {
            theme::ACCENT
        } else {
            theme::NEUTRAL
        };
        let label_color = if i <= current { Color::WHITE } else { theme::MUTED };
        let dot = container(text((i + 1).to_string()).size(13).color(Color::WHITE))
            .center_x(26)
            .center_y(26)
            .style(theme::fill(color, 13.0));
        r = r.push(dot).push(text(*name).size(14).color(label_color));
        if i + 1 < STEPS.len() {
            let line = if i < current { theme::GOOD } else { theme::BORDER };
            r = r.push(container(Space::new()).width(36).height(2).style(theme::fill(line, 1.0)));
        }
    }
    r.into()
}

pub fn card<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    container(content).padding(22).width(Fill).style(theme::card).into()
}

pub fn heading<'a, M: 'a>(title: &'a str, subtitle: &'a str) -> Element<'a, M> {
    column![text(title).size(24), text(subtitle).size(14).color(theme::MUTED)].spacing(4).into()
}

pub fn badge<'a, M: 'a>(label: impl text::IntoFragment<'a>, color: Color) -> Element<'a, M> {
    container(text(label).size(13).color(color)).padding([4, 10]).style(theme::tinted(color)).into()
}

/// A coloured notice box with a bold title and a body.
pub fn notice<'a, M: 'a>(title: &'a str, body: impl text::IntoFragment<'a>, color: Color) -> Element<'a, M> {
    container(column![text(title).size(15).color(color), text(body).size(14)].spacing(4))
        .padding(14)
        .width(Fill)
        .style(theme::tinted(color))
        .into()
}

pub struct Segment {
    pub label: String,
    pub bytes: u64,
    pub color: Color,
}

/// A horizontal bar split in proportion to the segment sizes, with a legend below.
pub fn partition_bar<'a, M: 'a>(title: &'a str, segments: &[Segment]) -> Element<'a, M> {
    let total: u64 = segments.iter().map(|s| s.bytes).sum::<u64>().max(1);
    let mut bar = row![].spacing(2).height(34);
    let mut legend = row![].spacing(18);
    for s in segments {
        if s.bytes == 0 {
            continue;
        }
        let portion = ((s.bytes as u128 * 1000) / total as u128).clamp(8, 1000) as u16;
        bar = bar.push(
            container(Space::new()).width(FillPortion(portion)).height(Fill).style(theme::fill(s.color, 6.0)),
        );
        legend = legend.push(
            row![
                container(Space::new()).width(10).height(10).style(theme::fill(s.color, 5.0)),
                text(format!("{}  {}", s.label, super::util::format_bytes(s.bytes))).size(13).color(theme::MUTED)
            ]
            .spacing(6)
            .align_y(Center),
        );
    }
    column![text(title).size(15), bar.width(Length::Fill), legend].spacing(8).into()
}

/// A full-width clickable header of a collapsible section. `meta` is shown on the right.
pub fn accordion_header<'a, M: Clone + 'a>(
    title: impl text::IntoFragment<'a>,
    subtitle: Option<&'a str>,
    meta: String,
    open: bool,
    on_press: M,
) -> Element<'a, M> {
    let mut titles = column![text(title).size(17)].spacing(2).width(Fill);
    if let Some(sub) = subtitle {
        titles = titles.push(text(sub).size(13).color(theme::MUTED));
    }
    let content = row![
        text(if open { "-" } else { "+" }).size(20).color(theme::ACCENT).width(18),
        titles,
        text(meta).size(13).color(theme::MUTED),
    ]
    .spacing(10)
    .align_y(Center);
    iced::widget::button(content)
        .width(Fill)
        .padding([10, 14])
        .style(iced::widget::button::secondary)
        .on_press(on_press)
        .into()
}
