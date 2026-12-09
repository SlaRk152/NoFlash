//! Colours, fonts, spacing and widget styles. Three themes: Dark, Light and Aurora.
//!
//! The active theme is a process-wide setting so plain `.color(theme::muted())` calls follow it.
//! `App::view` sets it from the app state at the start of every frame.

use std::sync::atomic::{AtomicU8, Ordering};

use iced::font::{Family, Weight};
use iced::theme::Palette;
use iced::widget::{button, container, progress_bar, text_input};
use iced::{Background, Border, Color, Font, Shadow, Theme, Vector};

// ---- Typography and spacing scales ----

pub const FONT_REGULAR: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular.ttf");
pub const FONT_SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold.ttf");

pub const DEFAULT_FONT: Font = Font::with_name("Inter");

pub fn semibold() -> Font {
    Font { family: Family::Name("Inter"), weight: Weight::Semibold, ..Font::DEFAULT }
}

pub const T_TITLE: f32 = 26.0;
pub const T_H1: f32 = 22.0;
pub const T_H2: f32 = 17.0;
pub const T_BODY: f32 = 15.0;
pub const T_SMALL: f32 = 13.0;

pub const S1: f32 = 4.0;
pub const S2: f32 = 8.0;
pub const S3: f32 = 12.0;
pub const S4: f32 = 16.0;
pub const S5: f32 = 24.0;

// ---- Themes ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeKind {
    Dark,
    Light,
    Aurora,
}

impl ThemeKind {
    pub const ALL: [ThemeKind; 3] = [ThemeKind::Dark, ThemeKind::Light, ThemeKind::Aurora];

    pub fn name(self) -> &'static str {
        match self {
            ThemeKind::Dark => "Dark",
            ThemeKind::Light => "Light",
            ThemeKind::Aurora => "Aurora",
        }
    }

    fn id(self) -> u8 {
        match self {
            ThemeKind::Dark => 0,
            ThemeKind::Light => 1,
            ThemeKind::Aurora => 2,
        }
    }

    fn from_id(id: u8) -> Self {
        match id {
            1 => ThemeKind::Light,
            2 => ThemeKind::Aurora,
            _ => ThemeKind::Dark,
        }
    }

    fn pal(self) -> Pal {
        match self {
            ThemeKind::Dark => DARK,
            ThemeKind::Light => LIGHT,
            ThemeKind::Aurora => AURORA,
        }
    }
}

#[derive(Clone, Copy)]
struct Pal {
    bg: Color,
    surface: Color,
    surface_hi: Color,
    header: Color,
    header_hover: Color,
    border: Color,
    text: Color,
    muted: Color,
    accent: Color,
    accent_hover: Color,
    accent_press: Color,
    accent_text: Color,
    good: Color,
    warn: Color,
    bad: Color,
    neutral: Color,
    shadow: f32,
}

const fn rgb(hex: u32) -> Color {
    Color::from_rgb8((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const DARK: Pal = Pal {
    bg: rgb(0x11141b),
    surface: rgb(0x1b2030),
    surface_hi: rgb(0x252c40),
    header: rgb(0x2a3350),
    header_hover: rgb(0x35406a),
    border: rgb(0x3a4562),
    text: rgb(0xeef1f8),
    muted: rgb(0xaab4c9),
    accent: rgb(0x4d7cf6),
    accent_hover: rgb(0x6590ff),
    accent_press: rgb(0x3a63d6),
    accent_text: rgb(0x93b2ff),
    good: rgb(0x3fcf8e),
    warn: rgb(0xf2b53d),
    bad: rgb(0xff7070),
    neutral: rgb(0x7b86a0),
    shadow: 0.45,
};

const LIGHT: Pal = Pal {
    bg: rgb(0xeef1f8),
    surface: rgb(0xffffff),
    surface_hi: rgb(0xf1f4fb),
    header: rgb(0xe3e9f8),
    header_hover: rgb(0xd3ddf4),
    border: rgb(0xcad2e4),
    text: rgb(0x172033),
    muted: rgb(0x525d77),
    accent: rgb(0x2f5fe0),
    accent_hover: rgb(0x4a77f0),
    accent_press: rgb(0x2249b8),
    accent_text: rgb(0x2249b8),
    good: rgb(0x0f7a4a),
    warn: rgb(0x935c00),
    bad: rgb(0xc02a2a),
    neutral: rgb(0x8c96ad),
    shadow: 0.12,
};

/// Deep violet with a teal highlight.
const AURORA: Pal = Pal {
    bg: rgb(0x120d26),
    surface: rgb(0x1d1738),
    surface_hi: rgb(0x2a2150),
    header: rgb(0x3a2c70),
    header_hover: rgb(0x4a3a8c),
    border: rgb(0x504092),
    text: rgb(0xf4f0ff),
    muted: rgb(0xc3b8ea),
    accent: rgb(0x8c52f2),
    accent_hover: rgb(0xa06cff),
    accent_press: rgb(0x7239d8),
    accent_text: rgb(0x32e0c4),
    good: rgb(0x32e0c4),
    warn: rgb(0xffc65c),
    bad: rgb(0xff7396),
    neutral: rgb(0x8479b4),
    shadow: 0.5,
};

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn set(kind: ThemeKind) {
    CURRENT.store(kind.id(), Ordering::Relaxed);
}

pub fn current() -> ThemeKind {
    ThemeKind::from_id(CURRENT.load(Ordering::Relaxed))
}

fn pal() -> Pal {
    current().pal()
}

pub fn ink() -> Color {
    pal().text
}
pub fn muted() -> Color {
    pal().muted
}
pub fn accent() -> Color {
    pal().accent
}
/// Accent colour for text and thin lines on the page background.
pub fn accent_text() -> Color {
    pal().accent_text
}
pub fn good() -> Color {
    pal().good
}
pub fn warn() -> Color {
    pal().warn
}
pub fn bad() -> Color {
    pal().bad
}
pub fn neutral() -> Color {
    pal().neutral
}
pub fn border() -> Color {
    pal().border
}
pub fn surface_hi() -> Color {
    pal().surface_hi
}
pub fn on_accent() -> Color {
    Color::WHITE
}

pub fn iced_theme(kind: ThemeKind) -> Theme {
    let p = kind.pal();
    Theme::custom(
        format!("NoFlash {}", kind.name()),
        Palette {
            background: p.bg,
            text: p.text,
            primary: p.accent,
            success: p.good,
            warning: p.warn,
            danger: p.bad,
        },
    )
}

// ---- Saved choice (best effort) ----

fn settings_path() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "linux")]
    {
        // $XDG_CONFIG_HOME/noflash, else ~/.config/noflash.
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))?;
        Some(base.join("noflash").join("theme.txt"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        std::env::var_os("APPDATA").map(|a| std::path::PathBuf::from(a).join("NoFlash").join("theme.txt"))
    }
}

pub fn load_saved() -> ThemeKind {
    let saved = settings_path().and_then(|p| std::fs::read_to_string(p).ok());
    match saved.as_deref().map(str::trim) {
        Some("Light") => ThemeKind::Light,
        Some("Aurora") => ThemeKind::Aurora,
        _ => ThemeKind::Dark,
    }
}

pub fn save(kind: ThemeKind) {
    if let Some(path) = settings_path() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, kind.name());
    }
}

// ---- Containers ----

fn soft_shadow(blur: f32, dy: f32) -> Shadow {
    Shadow { color: Color { a: pal().shadow, ..Color::BLACK }, offset: Vector::new(0.0, dy), blur_radius: blur }
}

pub fn card(_: &Theme) -> container::Style {
    let p = pal();
    container::Style {
        background: Some(Background::Color(p.surface)),
        border: Border { color: p.border, width: 1.0, radius: 16.0.into() },
        shadow: soft_shadow(18.0, 4.0),
        ..Default::default()
    }
}

pub fn inner_card(_: &Theme) -> container::Style {
    let p = pal();
    container::Style {
        background: Some(Background::Color(p.surface_hi)),
        border: Border { color: p.border, width: 1.0, radius: 12.0.into() },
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

/// A filled circle or pill with a coloured ring.
pub fn ring(color: Color, ring: Color, radius: f32) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(color)),
        border: Border { color: ring, width: 2.0, radius: radius.into() },
        ..Default::default()
    }
}

/// A tinted box with a coloured border (notices, badges).
pub fn tinted(color: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(Color { a: 0.16, ..color })),
        border: Border { color: Color { a: 0.75, ..color }, width: 1.0, radius: 12.0.into() },
        ..Default::default()
    }
}

// ---- Buttons ----

fn button_base(bg: Option<Color>, text: Color, border: Option<Color>, glow: bool) -> button::Style {
    button::Style {
        background: bg.map(Background::Color),
        text_color: text,
        border: Border { color: border.unwrap_or(Color::TRANSPARENT), width: if border.is_some() { 1.0 } else { 0.0 }, radius: 10.0.into() },
        shadow: if glow { soft_shadow(10.0, 2.0) } else { Shadow::default() },
        snap: true,
    }
}

fn disabled() -> button::Style {
    let p = pal();
    button_base(Some(p.surface_hi), Color { a: 0.55, ..p.muted }, Some(Color { a: 0.5, ..p.border }), false)
}

/// Strong accent button for the main action.
pub fn primary(_: &Theme, status: button::Status) -> button::Style {
    let p = pal();
    match status {
        button::Status::Active => button_base(Some(p.accent), Color::WHITE, None, true),
        button::Status::Hovered => button_base(Some(p.accent_hover), Color::WHITE, None, true),
        button::Status::Pressed => button_base(Some(p.accent_press), Color::WHITE, None, false),
        button::Status::Disabled => disabled(),
    }
}

/// Outlined button for secondary actions.
pub fn secondary(_: &Theme, status: button::Status) -> button::Style {
    let p = pal();
    match status {
        button::Status::Active => button_base(Some(p.surface_hi), p.text, Some(p.border), false),
        button::Status::Hovered => button_base(Some(p.header), p.text, Some(p.accent_text), false),
        button::Status::Pressed => button_base(Some(p.header_hover), p.text, Some(p.accent_text), false),
        button::Status::Disabled => disabled(),
    }
}

/// Red button for destructive actions.
pub fn danger(_: &Theme, status: button::Status) -> button::Style {
    let p = pal();
    let shade = |f: f32| Color { r: p.bad.r * f, g: p.bad.g * f, b: p.bad.b * f, a: 1.0 };
    // White text needs a dark enough red in every theme.
    let base = Color { r: p.bad.r * 0.72, g: p.bad.g * 0.72, b: p.bad.b * 0.72, a: 1.0 };
    match status {
        button::Status::Active => button_base(Some(base), Color::WHITE, None, true),
        button::Status::Hovered => button_base(Some(shade(0.92)), Color::WHITE, None, true),
        button::Status::Pressed => button_base(Some(shade(0.62)), Color::WHITE, None, false),
        button::Status::Disabled => disabled(),
    }
}

/// Text-only link-style button.
pub fn ghost(_: &Theme, status: button::Status) -> button::Style {
    let p = pal();
    match status {
        button::Status::Active => button_base(None, p.accent_text, None, false),
        button::Status::Hovered => button_base(Some(Color { a: 0.16, ..p.accent_text }), p.accent_text, None, false),
        button::Status::Pressed => button_base(Some(Color { a: 0.28, ..p.accent_text }), p.accent_text, None, false),
        button::Status::Disabled => button_base(None, Color { a: 0.5, ..p.muted }, None, false),
    }
}

/// Small pill for the theme switcher.
pub fn pill(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let p = pal();
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let mut s = if selected {
            button_base(Some(p.accent), Color::WHITE, None, false)
        } else if hovered {
            button_base(Some(p.header), p.text, Some(p.border), false)
        } else {
            button_base(None, p.muted, Some(p.border), false)
        };
        s.border.radius = 999.0.into();
        s
    }
}

/// Full-width accordion header. Open sections get an accent border.
pub fn accordion(open: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let p = pal();
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let bg = if hovered { p.header_hover } else { p.header };
        let line = if open || hovered { p.accent_text } else { p.border };
        let mut s = button_base(Some(bg), p.text, Some(line), false);
        s.border.radius = 12.0.into();
        s
    }
}

// ---- Inputs ----

pub fn input(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let p = pal();
    let mut s = text_input::default(theme, status);
    s.background = Background::Color(p.bg);
    s.value = p.text;
    s.placeholder = Color { a: 0.8, ..p.muted };
    s.selection = Color { a: 0.4, ..p.accent };
    let line = match status {
        text_input::Status::Focused { .. } => p.accent_text,
        text_input::Status::Hovered => p.muted,
        _ => p.border,
    };
    s.border = Border { color: line, width: 1.5, radius: 10.0.into() };
    s
}

pub fn progress(_: &Theme) -> progress_bar::Style {
    let p = pal();
    progress_bar::Style {
        background: Background::Color(p.surface_hi),
        bar: Background::Color(p.accent),
        border: Border { radius: 8.0.into(), ..Default::default() },
    }
}
