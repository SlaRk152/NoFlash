//! Colours and widget styles.

use iced::widget::container;
use iced::theme::Palette;
use iced::{Background, Border, Color, Theme};

pub const SURFACE: Color = Color::from_rgb8(0x1c, 0x21, 0x2b);
pub const SURFACE_HI: Color = Color::from_rgb8(0x26, 0x2c, 0x38);
pub const BORDER: Color = Color::from_rgb8(0x33, 0x3b, 0x4a);
pub const MUTED: Color = Color::from_rgb8(0x9a, 0xa4, 0xb5);
pub const ACCENT: Color = Color::from_rgb8(0x5b, 0x8d, 0xef);
pub const GOOD: Color = Color::from_rgb8(0x3f, 0xb9, 0x7a);
pub const WARN: Color = Color::from_rgb8(0xe0, 0xa3, 0x3a);
pub const BAD: Color = Color::from_rgb8(0xe0, 0x5a, 0x5a);
pub const NEUTRAL: Color = Color::from_rgb8(0x6b, 0x74, 0x85);

pub fn app_theme() -> Theme {
    Theme::custom(
        "NoFlash",
        Palette {
            background: Color::from_rgb8(0x13, 0x16, 0x1d),
            text: Color::from_rgb8(0xe6, 0xea, 0xf2),
            primary: ACCENT,
            success: GOOD,
            warning: WARN,
            danger: BAD,
        },
    )
}

pub fn card(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(SURFACE)),
        border: Border { color: BORDER, width: 1.0, radius: 14.0.into() },
        ..Default::default()
    }
}

pub fn inner_card(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(SURFACE_HI)),
        border: Border { color: BORDER, width: 1.0, radius: 10.0.into() },
        ..Default::default()
    }
}

/// A rounded filled box of one colour (badges, dots, bar segments).
pub fn fill(color: Color, radius: f32) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(color)),
        border: Border { radius: radius.into(), ..Default::default() },
        ..Default::default()
    }
}

/// A tinted box with a coloured border (notices, badges).
pub fn tinted(color: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(Color { a: 0.14, ..color })),
        border: Border { color: Color { a: 0.7, ..color }, width: 1.0, radius: 10.0.into() },
        ..Default::default()
    }
}
