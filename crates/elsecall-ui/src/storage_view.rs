//! The workspace volume and independent estimates for the largest directories.
use crate::{app::AppState, fleet_source::MemberRow, theme};
use elsecall_contract::storage::{Category, Report};
use elsecall_fleet::fleet::CopiesDisk;
use rune::{Color, El, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Cell, ControlSize, Dialog, Kit};

pub(crate) fn disk(member: &MemberRow) -> Option<&CopiesDisk> {
    member.copies.as_ref()?.disk.as_ref().filter(|d| {
        d.total_bytes
            .is_some_and(|t| t > 0 && t >= d.available_bytes)
    })
}
fn bytes(n: u64) -> String {
    match n {
        0 => "0 GB".into(),
        1..1_000_000 => "<1 MB".into(),
        1_000_000..1_000_000_000 => format!("{} MB", n / 1_000_000),
        1_000_000_000..1_000_000_000_000 => format!("{:.0} GB", n as f64 / 1e9),
        _ => format!("{:.2} TB", n as f64 / 1e12),
    }
}
fn bar(ratio: f32, height: f32, color: Color, kit: &Kit) -> El {
    row()
        .w_full()
        .h(height)
        .radius(height / 2.)
        .fill(kit.c.layer_02)
        .child(
            el().w_frac(ratio.clamp(0., 1.))
                .h_full()
                .radius(height / 2.)
                .fill(color),
        )
}
fn capacity(d: &CopiesDisk, height: f32, kit: &Kit) -> El {
    bar(
        1. - d.available_bytes as f32 / d.total_bytes.unwrap() as f32,
        height,
        if d.pressure {
            kit.c.warning.icon
        } else {
            kit.c.info.icon
        },
        kit,
    )
}
pub(crate) fn cell(member: &MemberRow, kit: &Kit) -> Cell {
    let Some(d) = disk(member) else {
        return Cell::text("—").muted();
    };
    let name = member.name.clone();
    let label = format!("{} free", bytes(d.available_bytes));
    let button = Button::new(format!("{label} ›"))
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Mini)
        .on_press(move |state: &mut AppState| state.storage_member = Some(name.clone()))
        .build(kit)
        .key(format!("storage:{}", member.name))
        .label(format!("Storage for {} · {label}", member.name));
    Cell::el(
        col()
            .w_full()
            .center_y()
            .gap(2.)
            .child(button)
            .child(capacity(d, 3., kit)),
    )
}
fn label(category: Category) -> &'static str {
    use Category::*;
    match category {
        Worktrees => "Worktrees",
        Developer => "Developer folder",
        ToolCaches => "Tool caches",
        AppCaches => "App caches",
        Simulators => "Simulators",
        Xcode => "Xcode",
        WorkspaceCopies => "Elsecall copies",
        Applications => "Applications",
        Other => "Other",
    }
}
fn note(s: impl Into<String>, kit: &Kit) -> El {
    text(s.into())
        .font(theme::scale().small)
        .color(kit.c.text_muted)
        .wrap()
}
fn details(scan: &Report, kit: &Kit) -> El {
    let schedule = if scan.every_hours == 24 {
        format!("Daily at {:02}:00", scan.hour)
    } else {
        format!("Every {} h from {:02}:00", scan.every_hours, scan.hour)
    };
    let last = scan
        .scanned_at
        .map(|at| format!("Last scan {} UTC", at.to_string()[..16].replace('T', " ")))
        .unwrap_or_else(|| "No completed scan".to_owned());
    let state = if scan.running {
        " · Queued or scanning"
    } else if scan.failed {
        " · Last attempt failed"
    } else {
        ""
    };
    let mut list = col()
        .w_full()
        .gap(9.)
        .child(note(format!("{schedule} local time · {last}{state}"), kit));
    if let Some(first) = scan.categories.first().filter(|c| c.bytes > 0) {
        list = list.child(
            text("Largest categories")
                .font(theme::scale().h5)
                .color(kit.c.text_base),
        );
        for (c, color) in scan.categories.iter().take(3).filter(|c| c.bytes > 0).zip([
            kit.c.info.icon,
            kit.c.success.icon,
            kit.c.warning.icon,
        ]) {
            let mut growth = String::new();
            if let Some(delta) = c.delta_7d_bytes {
                let sign = if delta < 0 {
                    "−"
                } else if delta > 0 {
                    "+"
                } else {
                    ""
                };
                growth = format!("{sign}{} in 7 days", bytes(delta.unsigned_abs()));
            }
            if c.days_compared > 0 {
                if !growth.is_empty() {
                    growth.push_str(" · ")
                }
                growth.push_str(&format!(
                    "Grew on {}/{} days",
                    c.days_growing, c.days_compared
                ));
            }
            let name = format!(
                "{}{}",
                label(c.category),
                if c.partial { " (partial)" } else { "" }
            );
            list = list.child(
                col()
                    .w_full()
                    .gap(4.)
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(12.)
                            .child(
                                text(name)
                                    .grow(1.)
                                    .font(theme::scale().small)
                                    .color(kit.c.text_base),
                            )
                            .child(note(growth, kit))
                            .child(
                                text(bytes(c.bytes))
                                    .font(theme::scale().mono)
                                    .color(kit.c.text_base),
                            ),
                    )
                    .child(bar(c.bytes as f32 / first.bytes as f32, 5., color, kit)),
            );
        }
        list = list.child(note(
            "Bars compare estimates. Shared APFS blocks can count more than once.",
            kit,
        ));
    } else if scan.scanned_at.is_some() {
        list = list.child(note("No measured categories on this volume.", kit));
    }
    list.child(
        text("elsecall storage scan    ·    elsecall storage schedule --help")
            .font(theme::scale().mono)
            .color(kit.c.text_muted),
    )
}
pub(crate) fn overlay(state: &AppState, kit: &Kit, layers: &mut Vec<El>) {
    let Some(member) = state
        .storage_member
        .as_ref()
        .and_then(|name| state.rows().iter().find(|m| &m.name == name))
    else {
        return;
    };
    let Some(d) = disk(member) else { return };
    let total = d.total_bytes.unwrap();
    let used = total - d.available_bytes;
    let summary = format!(
        "{} used ({:.0}%)  ·  {} free  ·  {} capacity",
        bytes(used),
        100. * used as f64 / total as f64,
        bytes(d.available_bytes),
        bytes(total)
    );
    let mut body = col()
        .w_full()
        .gap(9.)
        .padding(10.)
        .key("storage-details")
        .focusable(true)
        .focus_return(format!("storage:{}", member.name))
        .child(capacity(d, 12., kit))
        .child(note(
            format!(
                "{}Pressure threshold · {} free",
                if d.pressure { "Low space · " } else { "" },
                bytes(d.threshold_bytes)
            ),
            kit,
        ));
    if let Some(scan) = member.copies.as_ref().and_then(|c| c.storage.as_ref()) {
        body = body.child(details(scan, kit));
    }
    Dialog::new("disk-storage", format!("Storage · {}", member.name))
        .description(if state.stale() {
            format!("{summary} · Last available snapshot")
        } else {
            summary
        })
        .width(580.)
        .fit()
        .open(true)
        .on_close(|s: &mut AppState| s.storage_member = None)
        .child(body)
        .build(kit, layers);
}
