//! Screen 3: before and after, and the confirmation.

use iced::widget::{button, checkbox, column, radio, row, text, Space};
use iced::{Element, Fill};
use noflash_core::boot::SecureBootState;
use noflash_core::disk::{InstallPlan, PartitionStyle};
use noflash_core::ExecutionMode;

use crate::ui::util::{file_name, format_bytes};
use crate::ui::widgets::{self, Segment};
use crate::ui::{platform, theme, App, Loadable, Message, Screen};

pub fn view(app: &App) -> Element<'_, Message> {
    let back = button("Back").style(theme::secondary).padding([8, 16]).on_press(Message::Go(Screen::Check));
    match &app.plan {
        Loadable::Loading => column![
            widgets::card(column![
                widgets::heading("Review", "Preparing the plan..."),
            ]),
            row![back],
        ]
        .spacing(16)
        .into(),
        Loadable::Failed(e) => column![
            widgets::notice::<Message>(
                if e.not_available { "The plan is not available yet" } else { "NoFlash could not make a plan" },
                if e.not_available {
                    format!("{} Nothing was changed. This part of NoFlash is still under construction.", e.message)
                } else {
                    e.message.clone()
                },
                if e.not_available { theme::warn() } else { theme::bad() },
            ),
            row![back],
        ]
        .spacing(16)
        .into(),
        Loadable::Ready(plan) => plan_view(app, plan, back.into()),
    }
}

fn plan_view<'a>(app: &'a App, plan: &'a InstallPlan, back: Element<'a, Message>) -> Element<'a, Message> {
    let v = &plan.source_volume;
    let drive = platform::volume_name(v.drive_letter);
    let used = v.size_bytes.saturating_sub(v.free_bytes);
    let total = plan.total_bytes();
    // On Linux the new partitions may come from unallocated space: the root volume stays as it is.
    let shrinks = platform::plan_shrinks_volume(v);
    let new = if shrinks { total.min(v.free_bytes) } else { 0 };
    let many = plan.slots.len() > 1;
    let dry = plan.mode == ExecutionMode::DryRun;

    let before = widgets::partition_bar(
        "Before",
        &[
            Segment { label: format!("{drive} used"), bytes: used, color: theme::accent() },
            Segment { label: format!("{drive} free"), bytes: v.free_bytes, color: theme::neutral() },
        ],
    );
    let mut after_segments = vec![
        Segment { label: format!("{drive} used"), bytes: used, color: theme::accent() },
        Segment { label: format!("{drive} free"), bytes: v.free_bytes - new, color: theme::neutral() },
    ];
    for slot in &plan.slots {
        after_segments.push(Segment {
            label: format!("{} (new)", slot.label),
            bytes: slot.partition_bytes,
            color: theme::good(),
        });
        if let Some(data) = &slot.data {
            after_segments.push(Segment { label: format!("{} (new, NTFS)", data.label), bytes: data.bytes, color: theme::good() });
        }
    }
    let after = widgets::partition_bar("After", &after_segments);

    let style = match plan.partition_style {
        PartitionStyle::Gpt => "GPT",
        PartitionStyle::Mbr => "MBR",
    };
    let mut changes = vec![if !shrinks {
        format!("Keep {drive} as it is. The new partitions use {} of unallocated disk space.", format_bytes(total))
    } else if platform::LINUX {
        format!(
            "Shrink the root filesystem ({}) and its partition by {}, from {} to {}.",
            v.filesystem.as_deref().unwrap_or("btrfs"),
            format_bytes(total),
            format_bytes(v.size_bytes),
            format_bytes(v.size_bytes.saturating_sub(total))
        )
    } else {
        format!(
            "Shrink {drive} by {}, from {} to {}.",
            format_bytes(total),
            format_bytes(v.size_bytes),
            format_bytes(v.size_bytes.saturating_sub(total))
        )
    }];
    let place = platform::disk_phrase(v.disk_number, style);
    for slot in &plan.slots {
        let iso_name = file_name(&slot.iso.path);
        if many {
            changes.push(format!(
                "Create a new {} FAT32 partition named {} {place} and copy the contents of {iso_name} onto it.",
                format_bytes(slot.partition_bytes),
                slot.label
            ));
        } else {
            changes.push(format!(
                "Create a new {} FAT32 partition named {} {place}.",
                format_bytes(slot.partition_bytes),
                slot.label
            ));
            changes.push(format!("Copy the contents of {iso_name} onto that partition."));
        }
        if let Some(data) = &slot.data {
            changes.push(format!(
                "Also create an NTFS partition of {} named {} {place}, next to {}, for files larger than FAT32 allows (4 GiB or more) in {iso_name}. The boot files stay on the FAT32 partition.",
                format_bytes(data.bytes),
                data.label,
                slot.label
            ));
        }
    }
    if plan.suspend_bitlocker {
        changes.push("Suspend BitLocker on the system drive for one restart. It turns back on automatically.".to_string());
    }
    if many {
        let first = plan.slots.get(app.boot_first).map(|s| s.name.as_str()).unwrap_or_default();
        changes.push(format!(
            "Add one UEFI boot entry per image (\"NoFlash: <name>\") without changing the boot order, and tell the firmware to start \"{first}\" at the next restart only."
        ));
    } else {
        changes.push("Add a one-time UEFI boot entry and tell the firmware to use it for the next restart only.".to_string());
    }
    let mut change_list = column![text("Exactly what will change").size(16).font(theme::semibold())].spacing(6);
    for (i, c) in changes.into_iter().enumerate() {
        change_list = change_list.push(text(format!("{}.  {c}", i + 1)).size(14));
    }

    let mut page = column![
        widgets::card(
            column![
                widgets::heading("Review the plan", "Check this carefully. Nothing happens until you press the button below."),
                before,
                after,
            ]
            .spacing(16)
        ),
        widgets::card(change_list),
        start_first(app, plan),
        widgets::card(
            column![
                text("What stays the same").size(16).font(theme::semibold()),
                text(match (many, platform::LINUX) {
                    (true, false) => "The next restart starts the image you chose, once. After that, the computer starts Windows as usual: Windows stays the default and your files are not touched. The other images stay in the firmware boot menu, so you can pick them there or change the choice on the next screen. You can undo everything with Clean up.",
                    (false, false) => "The next restart starts the installer once. After that, the computer starts Windows as usual: Windows stays the default and your files are not touched. You can undo everything with Clean up.",
                    (true, true) => "The next restart starts the image you chose, once. After that, the computer starts your current system as usual: it stays the default and your files are not touched. The other images stay in the firmware boot menu, so you can pick them there or change the choice on the next screen. You can undo everything with Clean up.",
                    (false, true) => "The next restart starts the installer once. After that, the computer starts your current system as usual: it stays the default and your files are not touched. You can undo everything with Clean up.",
                })
                .size(14),
            ]
            .spacing(6)
        ),
        widgets::notice::<Message>(
            "Good to know before you start",
            "Adding a boot entry can make some firmware reorder or drop other boot entries. This has happened on real PCs: an existing Linux entry (Omarchy with Limine) disappeared after an install.\n\nNoFlash saves your boot menu before it changes anything and can restore dropped entries from Clean up. If other Linux systems are installed, please make a backup first.\n\nSome distributions (Arch, Omarchy) may also need Secure Boot turned off in the firmware settings.",
            theme::warn(),
        ),
        super::tips::review_tips(app),
    ]
    .spacing(16);

    let risky = app.secure_boot_risks();
    if app.secure_boot == Some(SecureBootState::On) && !risky.is_empty() {
        let name = risky.join(", ");
        page = page.push(widgets::notice::<Message>(
            "Secure Boot is on",
            format!("{name} may not start with Secure Boot on. Turn it off in the firmware settings first (see Guides), or the installer may be refused."),
            theme::warn(),
        ));
    }

    if cfg!(windows) && app.has_kali() {
        page = page.push(widgets::notice::<Message>(
            "Kali Linux and Windows Security",
            "Windows Security (Defender) treats some of Kali's security tools as malware and blocks them while NoFlash copies the image, so the install stops with an error. Before you start, turn off Real-time protection in Windows Security > Virus & threat protection > Manage settings. Turn it back on after the install. Windows also turns it back on by itself after a while.",
            theme::warn(),
        ));
    }

    if dry {
        page = page.push(widgets::notice::<Message>(
            "Dry run",
            "Nothing on your disk will change. NoFlash will only walk through the steps.",
            theme::warn(),
        ));
    }

    let start_label = if dry { "Start dry run" } else { "Start install" };
    page.push(checkbox(app.confirmed).label("I have reviewed the plan and want to continue.").on_toggle(Message::ToggleConfirm))
        .push(
            row![
                back,
                Space::new().width(Fill),
                button(start_label).style(theme::primary).padding([10, 26]).on_press_maybe(app.confirmed.then_some(Message::StartInstall)),
            ]
            .spacing(10),
        )
        .into()
}

/// "Start first": which image the computer starts at the next restart. Only with several images.
fn start_first<'a>(app: &'a App, plan: &'a InstallPlan) -> Element<'a, Message> {
    if plan.slots.len() < 2 {
        return Space::new().into();
    }
    let mut choices = column![
        text("Start first").size(16).font(theme::semibold()),
        text("Every image gets its own boot entry. Choose the one the next restart starts; you can change this later.")
            .size(13)
            .color(theme::muted()),
    ]
    .spacing(8);
    for (i, slot) in plan.slots.iter().enumerate() {
        choices = choices.push(radio(
            format!("{}  ({}, {})", slot.name, slot.label, format_bytes(slot.partition_bytes)),
            i,
            Some(app.boot_first),
            Message::SetBootFirst,
        ));
    }
    widgets::card(choices)
}
