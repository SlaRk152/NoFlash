//! Reusable building blocks: step indicator, cards, badges, partition bar.

use iced::widget::{column, container, row, text, Space};
use iced::{Center, Color, Element, Fill, FillPortion, Length};

use super::theme;

pub const STEPS: [&str; 5] = ["Source", "Check", "Review", "Install", "Done"];

pub fn step_indicator<'a, M: 'a>(current: usize) -> Element<'a, M> {
    let mut r = row![].align_y(Center).spacing(theme::S2);
    for (i, name) in STEPS.iter().enumerate() {
        let done = i < current;
        let active = i == current;
        let (fill, ring, glyph_color) = if done {
            (theme::good(), theme::good(), Color::WHITE)
        } else if active {
            (theme::accent(), Color { a: 0.4, ..theme::accent_text() }, Color::WHITE)
        } else {
            (theme::surface_hi(), theme::border(), theme::muted())
        };
        let glyph = if done { "\u{2713}".to_string() } else { (i + 1).to_string() };
        let dot = container(text(glyph).size(13).font(theme::semibold()).color(glyph_color))
            .center_x(28)
            .center_y(28)
            .style(theme::ring(fill, ring, 14.0));
        let label = text(*name).size(14).color(if active || done { theme::ink() } else { theme::muted() });
        r = r.push(dot).push(if active { label.font(theme::semibold()) } else { label });
        if i + 1 < STEPS.len() {
            let line = if done { theme::good() } else { theme::border() };
            r = r.push(container(Space::new()).width(34).height(2).style(theme::fill(line, 1.0)));
        }
    }
    r.into()
}

pub fn card<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    container(content).padding(22).width(Fill).style(theme::card).into()
}

pub fn heading<'a, M: 'a>(title: &'a str, subtitle: &'a str) -> Element<'a, M> {
    column![
        text(title).size(theme::T_H1).font(theme::semibold()),
        text(subtitle).size(14).color(theme::muted())
    ]
    .spacing(theme::S1)
    .into()
}

pub fn badge<'a, M: 'a>(label: impl text::IntoFragment<'a>, color: Color) -> Element<'a, M> {
    container(text(label).size(13).font(theme::semibold()).color(color))
        .padding([4, 12])
        .style(theme::tinted(color))
        .into()
}

/// A coloured notice box with a bold title and a body.
pub fn notice<'a, M: 'a>(title: &'a str, body: impl text::IntoFragment<'a>, color: Color) -> Element<'a, M> {
    container(
        column![
            text(title).size(theme::T_BODY).font(theme::semibold()).color(color),
            text(body).size(14).color(theme::ink())
        ]
        .spacing(theme::S1),
    )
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
            container(Space::new()).width(FillPortion(portion)).height(Fill).style(theme::fill(s.color, 7.0)),
        );
        legend = legend.push(
            row![
                container(Space::new()).width(10).height(10).style(theme::fill(s.color, 5.0)),
                text(format!("{}  {}", s.label, super::util::format_bytes(s.bytes))).size(13).color(theme::muted())
            ]
            .spacing(6)
            .align_y(Center),
        );
    }
    column![text(title).size(theme::T_BODY).font(theme::semibold()), bar.width(Length::Fill), legend]
        .spacing(theme::S2)
        .into()
}

/// A full-width clickable header of a collapsible section. `meta` is shown on the right.
pub fn accordion_header<'a, M: Clone + 'a>(
    title: impl text::IntoFragment<'a>,
    subtitle: Option<&'a str>,
    meta: String,
    open: bool,
    on_press: M,
) -> Element<'a, M> {
    let mut titles = column![text(title).size(theme::T_H2).font(theme::semibold()).color(theme::ink())]
        .spacing(2)
        .width(Fill);
    if let Some(sub) = subtitle {
        titles = titles.push(text(sub).size(theme::T_SMALL).color(theme::muted()));
    }
    let chevron = container(
        text(if open { "\u{25BE}" } else { "\u{25B8}" }).size(14).font(theme::semibold()).color(Color::WHITE),
    )
    .center_x(26)
    .center_y(26)
    .style(theme::fill(theme::accent(), 13.0));
    let count = container(text(meta).size(12).font(theme::semibold()).color(theme::ink()))
        .padding([3, 10])
        .style(theme::tinted(theme::accent_text()));
    let content = row![chevron, titles, count].spacing(theme::S3).align_y(Center);
    iced::widget::button(content)
        .width(Fill)
        .padding([11, 14])
        .style(theme::accordion(open))
        .on_press(on_press)
        .into()
}
