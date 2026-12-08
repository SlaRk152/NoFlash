//! The downloadable distributions: one collapsible panel, with a collapsible section per category.

use iced::widget::{button, column, container, row, text, Space};
use iced::{Center, Element, Fill};
use noflash_core::disk::MAX_SLOTS;
use noflash_core::distro::{DistroRelease, SecureBootSupport};

use crate::ui::util::format_bytes;
use crate::ui::{theme, widgets, App, DownloadThen, Loadable, Message};

struct Category {
    title: &'static str,
    blurb: &'static str,
    /// Lower-case fragments of the distribution id that put it in this category.
    keys: &'static [&'static str],
}

/// The last category takes everything that matches no other.
const CATEGORIES: [Category; 5] = [
    Category {
        title: "Popular & beginner-friendly",
        blurb: "Easy to install and use; a good first choice.",
        keys: &["ubuntu", "mint", "zorin", "elementary", "pop"],
    },
    Category {
        title: "Arch-based",
        blurb: "Rolling releases with the newest software. Some may need Secure Boot off.",
        keys: &["arch", "omarchy", "cachyos", "endeavour", "manjaro"],
    },
    Category { title: "Gaming", blurb: "Ready for games out of the box.", keys: &["bazzite", "nobara", "garuda"] },
    Category {
        title: "True Linux user",
        blurb: "NixOS: the whole system described in one config file. For those who want full control.",
        keys: &["nixos"],
    },
    Category { title: "Other", blurb: "Everything else.", keys: &[] },
];

/// Index into [`CATEGORIES`] for a release id. Specific names win over generic ones ("arch").
fn category_of(id: &str) -> usize {
    let id = id.to_lowercase();
    let hit = |c: usize| CATEGORIES[c].keys.iter().any(|k| id.contains(k));
    // Narrow lists first, so the specific category wins: True Linux user, Gaming, Arch-based, Popular.
    [3, 2, 1, 0].into_iter().find(|&c| hit(c)).unwrap_or(CATEGORIES.len() - 1)
}

pub fn view(app: &App) -> Element<'_, Message> {
    let (meta, subtitle) = match &app.catalog {
        Loadable::Loading => ("loading...".to_string(), "Official images, checked before use."),
        Loadable::Failed(_) => ("unavailable".to_string(), "Official images, checked before use."),
        Loadable::Ready(list) => (format!("{} available", list.len()), "Official images, checked before use."),
    };
    let mut panel = column![widgets::accordion_header(
        "Or download a Linux distribution",
        Some(subtitle),
        meta,
        app.catalog_open,
        Message::ToggleCatalog,
    )]
    .spacing(12);

    if app.catalog_open {
        panel = panel.push(body(app));
    }
    widgets::card(panel)
}

fn body(app: &App) -> Element<'_, Message> {
    match &app.catalog {
        Loadable::Loading => text("Loading the list...").color(theme::muted()).into(),
        Loadable::Failed(e) => column![
            widgets::notice::<Message>(
                if e.not_available { "The list is not available yet" } else { "Could not load the list" },
                e.message.clone(),
                if e.not_available { theme::warn() } else { theme::bad() },
            ),
            button("Try again").style(theme::secondary).padding([8, 16]).on_press(Message::RetryCatalog),
        ]
        .spacing(10)
        .into(),
        Loadable::Ready(releases) if releases.is_empty() => {
            text("No distributions are listed yet. Use your own ISO above.").color(theme::muted()).into()
        }
        Loadable::Ready(releases) => {
            let mut groups = column![].spacing(10);
            for (c, cat) in CATEGORIES.iter().enumerate() {
                let members: Vec<(usize, &DistroRelease)> =
                    releases.iter().enumerate().filter(|(_, r)| category_of(&r.id) == c).collect();
                if members.is_empty() {
                    continue;
                }
                let open = app.open_groups.contains(&c);
                let mut section = column![widgets::accordion_header(
                    cat.title,
                    Some(cat.blurb),
                    members.len().to_string(),
                    open,
                    Message::ToggleGroup(c),
                )]
                .spacing(8);
                if open {
                    for (i, r) in members {
                        section = section.push(release_row(app, i, r));
                    }
                }
                groups = groups.push(section);
            }
            groups.into()
        }
    }
}

fn release_row<'a>(app: &App, index: usize, r: &'a DistroRelease) -> Element<'a, Message> {
    let size = r.size_bytes.map(format_bytes).unwrap_or_else(|| "size unknown".into());
    container(
        row![
            column![
                text(format!("{}  {}", r.name, r.version)).size(15).font(theme::semibold()),
                text(&r.summary).size(13).color(theme::muted()),
            ]
            .spacing(2)
            .width(Fill),
            match r.secure_boot {
                SecureBootSupport::Works => widgets::badge("Secure Boot ok", theme::good()),
                SecureBootSupport::NeedsOff => widgets::badge("Secure Boot off", theme::warn()),
                SecureBootSupport::Unknown => widgets::badge("Secure Boot: maybe off", theme::muted()),
            },
            text(size).size(13).color(theme::muted()),
            Space::new().width(6),
            button(text("Download").size(14))
                .style(theme::secondary)
                .padding([6, 16])
                .on_press_maybe((!app.inspecting).then_some(Message::Download(index, DownloadThen::Fill))),
            button(text("Download & add").size(14))
                .style(theme::secondary)
                .padding([6, 16])
                .on_press_maybe(
                    (!app.inspecting && app.images.len() < MAX_SLOTS).then_some(Message::Download(index, DownloadThen::Add)),
                ),
            button(text("Download & install").size(14))
                .style(theme::primary)
                .padding([6, 16])
                .on_press_maybe((!app.inspecting).then_some(Message::Download(index, DownloadThen::Install))),
        ]
        .spacing(10)
        .align_y(Center),
    )
    .padding([8, 12])
    .style(theme::inner_card)
    .into()
}
