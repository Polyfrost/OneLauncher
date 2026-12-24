use freya::{
    animation::{AnimNum, Ease, use_animation},
    prelude::*,
};
use oneclient_events::Level;

use crate::{
    components::{
        Button, ButtonVariant, Icon, IconType, OverlayPopup, ScrollArea, popup_surface,
        progress_track, use_popup_intro,
    },
    hooks::{use_dispatch, use_link_confirm, use_notifications_snapshot},
    i18n::{t, tf},
    notifications::{InboxEntry, NotificationActionKind},
    theme::{colors, rounded, text_size},
    transfer::TransferStats,
    ui::{divider, relative_time},
    utils::{format_durations, format_size},
};

#[derive(PartialEq)]
pub struct NotificationCenter;

/// Below the navbar plus the cluster header, so opening the center never
/// covers the header's Launch button
const PANEL_TOP_PX: f32 = crate::theme::NAVBAR_HEIGHT_PX
    + crate::layout::BAR_SPACING
    + crate::layout::HEADER_HEIGHT
    + 8.;

impl Component for NotificationCenter {
    fn render(&self) -> impl IntoElement {
        let open = use_notifications_snapshot().center_open;
        let dispatch = use_dispatch();

        if !open {
            return rect().into_element();
        }

        OverlayPopup::new()
            .position(Position::new_global().top(PANEL_TOP_PX).right(40.))
            .on_close(move |()| dispatch.close_notification_center())
            .child(NotificationPanel)
            .into_element()
    }
}

#[derive(PartialEq)]
struct NotificationPanel;

impl Component for NotificationPanel {
    fn render(&self) -> impl IntoElement {
        let inbox = use_notifications_snapshot().inbox;

        let progress = use_popup_intro();

        let mut rows: Vec<Element> = Vec::new();
        // Toast-only notices are ephemeral: never surface them in the center
        let visible: Vec<InboxEntry> = inbox
            .into_iter()
            .filter(|entry| !entry.toast_only)
            .collect();
        if visible.is_empty() {
            rows.push(
                label()
                    .text(t("oneclient.components.notifications.empty"))
                    .font_size(text_size(13.))
                    .color(colors::fg_secondary())
                    .into_element(),
            );
        } else {
            let last = visible.len() - 1;
            for (i, entry) in visible.into_iter().enumerate() {
                let id = entry.id;
                rows.push(NotifEntryRow::new(entry, i != last).key(id).into_element());
            }
        }

        let content = ScrollArea::new()
            .width(Size::fill())
            .height(Size::flex(1.0))
            .spacing(8.)
            .scrollbar_gutter(true)
            .children(rows);

        popup_surface(progress)
            .content(Content::Flex)
            .width(Size::px(368.))
            .height(Size::px(480.))
            .padding(Gaps::new_all(12.))
            .spacing(8.)
            .child(
                label()
                    .text(t("oneclient.components.notifications.title"))
                    .font_size(text_size(18.))
                    .font_weight(FontWeight::MEDIUM)
                    .a11y_role(AccessibilityRole::TitleBar),
            )
            .child(divider())
            .child(content)
            .child(divider())
            .child(Footer)
    }
}

#[derive(PartialEq)]
struct NotifEntryRow {
    entry: InboxEntry,
    show_divider: bool,
    key: DiffKey,
}

impl KeyExt for NotifEntryRow {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl NotifEntryRow {
    fn new(entry: InboxEntry, show_divider: bool) -> Self {
        Self {
            entry,
            show_divider,
            key: DiffKey::None,
        }
    }
}

impl Component for NotifEntryRow {
    fn render(&self) -> impl IntoElement {
        let entry = self.entry.clone();
        let id = entry.id;
        let dispatch = use_dispatch();
        let confirm_link = use_link_confirm();
        let enter_dispatch = dispatch.clone();
        let body_dispatch = dispatch.clone();
        let click_dismissable = entry.click_dismissable();
        let has_actions = !entry.actions.is_empty();

        let mut hovered = use_state(|| false);
        let expanded = use_state(|| false);

        let content = rect()
            .horizontal()
            .width(Size::fill())
            .spacing(13.)
            .cross_align(Alignment::Start)
            .padding(Gaps::new_all(8.))
            .corner_radius(rounded(8.))
            .maybe(*hovered.read() && !has_actions, |el| {
                el.background(colors::ghost_overlay_hover())
            })
            .on_pointer_enter(move |_| {
                hovered.set(true);
                enter_dispatch.mark_notification_read(id);
            })
            .on_pointer_leave(move |_| hovered.set(false))
            .maybe(click_dismissable, |el| {
                el.on_press(move |_| dispatch.dismiss_notification(id))
            })
            .child(
                rect()
                    .width(Size::px(32.))
                    .height(Size::px(32.))
                    .corner_radius(rounded(6.))
                    .center()
                    .child(
                        Icon::new(icon_for(&entry))
                            .size(24.)
                            .color(level_color(&entry.level)),
                    ),
            )
            .child(row_body(&entry, body_dispatch, confirm_link));

        rect()
            .vertical()
            .width(Size::fill())
            .spacing(8.)
            .child(content)
            .maybe(!entry.tasks.is_empty(), |el| {
                el.child(tasks_section(&entry, expanded))
            })
            .maybe(self.show_divider, |el| el.child(divider()))
    }
}

const TASK_LIMIT: usize = 12;

fn tasks_section(entry: &InboxEntry, mut expanded: State<bool>) -> impl IntoElement {
    let is_expanded = *expanded.read();
    let count = entry.tasks.len();

    let mut section = rect()
        .vertical()
        .width(Size::fill())
        .spacing(6.)
        .margin(Gaps::new(2., 0., 0., 44.))
        .child(
            rect()
                .horizontal()
                .cross_align(Alignment::Center)
                .spacing(6.)
                .cursor(CursorIcon::Pointer)
                .on_press(move |_| {
                    let now = !*expanded.peek();
                    expanded.set(now);
                })
                .child(ChevronToggle {
                    expanded: is_expanded,
                })
                .child(
                    label()
                        .text(if is_expanded {
                            t("oneclient.components.notifications.hide_tasks").to_string()
                        } else {
                            tf("oneclient.components.notifications.show_tasks", &[&count])
                        })
                        .font_size(text_size(11.))
                        .color(colors::fg_secondary()),
                ),
        );

    if is_expanded {
        let mut list = rect().vertical().width(Size::fill()).spacing(4.);
        for task in entry.tasks.iter().take(TASK_LIMIT) {
            list = list.child(task_row(task));
        }
        if count > TASK_LIMIT {
            list = list.child(
                label()
                    .text(tf(
                        "oneclient.components.notifications.more",
                        &[&(count - TASK_LIMIT)],
                    ))
                    .font_size(text_size(10.))
                    .color(colors::fg_secondary()),
            );
        }
        section = section.child(list);
    }

    section.into_element()
}

fn task_row(task: &crate::notifications::TaskView) -> impl IntoElement {
    let percent = ((task.current as f32 / task.total.max(1) as f32) * 100.0).round() as u64;
    rect()
        .horizontal()
        .width(Size::fill())
        .cross_align(Alignment::Center)
        .spacing(8.)
        .content(Content::Flex)
        .child(phase_badge(task.phase))
        .child(
            label()
                .text(task.label.clone())
                .font_size(text_size(11.))
                .max_lines(1)
                .width(Size::flex(1.0))
                .color(colors::fg_primary()),
        )
        .maybe(task.total_count > 1, |el| {
            el.child(
                label()
                    .text(format!("{}/{}", task.done_count, task.total_count))
                    .font_size(text_size(10.))
                    .color(colors::fg_secondary()),
            )
        })
        .child(
            label()
                .text(format!("{percent}%"))
                .font_size(text_size(10.))
                .color(colors::fg_secondary()),
        )
        .into_element()
}

#[derive(PartialEq)]
pub struct ChevronToggle {
    pub expanded: bool,
}

impl Component for ChevronToggle {
    fn render(&self) -> impl IntoElement {
        let expanded = self.expanded;
        let anim = use_animation(|_| AnimNum::new(0., 90.).time(160).ease(Ease::Out));

        use_side_effect_with_deps(&expanded, move |&expanded| {
            let mut anim = anim;
            if expanded {
                anim.start();
            } else {
                anim.reverse();
            }
        });

        let deg = anim.get().value();
        rect().rotate(deg).child(
            Icon::new(IconType::ChevronRight)
                .size(14.)
                .color(colors::fg_secondary()),
        )
    }
}

fn phase_badge(phase: &str) -> impl IntoElement {
    let color = match phase {
        "Verifying" => colors::code_warn(),
        "Extracting" => colors::success(),
        "Installing" => colors::brand(),
        _ => colors::brand(),
    };
    rect()
        .center()
        .padding(Gaps::new_symmetric(1., 7.))
        .corner_radius(rounded(999.))
        .background(color.with_a(40))
        .child(
            label()
                .text(phase.to_string())
                .font_size(text_size(9.))
                .font_weight(FontWeight::MEDIUM)
                .color(color),
        )
        .into_element()
}

fn row_body(
    entry: &InboxEntry,
    dispatch: crate::Actions,
    confirm_link: State<Option<String>>,
) -> impl IntoElement {
    rect()
        .vertical()
        .width(Size::flex(1.0))
        .spacing(2.)
        .child(
            rect()
                .horizontal()
                .width(Size::fill())
                .content(Content::Flex)
                .cross_align(Alignment::Start)
                .child(
                    label()
                        .text(entry.title.clone())
                        .font_size(text_size(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .color(level_color(&entry.level))
                        .width(Size::flex(1.0)),
                )
                .child(
                    rect()
                        .horizontal()
                        .cross_align(Alignment::Center)
                        .spacing(6.)
                        .child(
                            label()
                                .text(relative_time(entry.created_at))
                                .font_size(text_size(10.))
                                .color(colors::fg_secondary()),
                        )
                        .maybe(!entry.read, |el| {
                            el.child(
                                rect()
                                    .width(Size::px(6.))
                                    .height(Size::px(6.))
                                    .corner_radius(rounded(3.))
                                    .background(colors::brand()),
                            )
                        }),
                ),
        )
        .child(
            label()
                .text(entry.body.clone())
                .font_size(text_size(12.))
                .color(colors::fg_secondary()),
        )
        .child(row_extra(entry, dispatch, confirm_link))
}

fn row_extra(
    entry: &InboxEntry,
    dispatch: crate::Actions,
    confirm_link: State<Option<String>>,
) -> impl IntoElement {
    if let Some((current, total)) = entry.progress.filter(|_| entry.is_loading) {
        let frac = (current as f32 / total.max(1) as f32).clamp(0.0, 1.0);
        let percent = (frac * 100.0).round() as u64;

        return rect()
            .vertical()
            .width(Size::fill())
            .spacing(5.)
            .margin(Gaps::new(8., 0., 0., 0.))
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .content(Content::Flex)
                    .cross_align(Alignment::Center)
                    .spacing(8.)
                    .child(rect().width(Size::flex(1.0)).child(progress_track(
                        frac * 100.0,
                        6.,
                        colors::brand(),
                        colors::component_bg(),
                    )))
                    .child(
                        label()
                            .text(format!("{percent}%"))
                            .font_size(text_size(10.))
                            .color(colors::fg_secondary()),
                    ),
            )
            .maybe_child(entry.transfer.map(transfer_footer))
            .into_element();
    }

    if !entry.actions.is_empty() {
        let id = entry.id;
        let dismiss_dispatch = dispatch.clone();

        let mut row = rect()
            .horizontal()
            .width(Size::fill())
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .spacing(8.)
            .margin(Gaps::new(8., 0., 0., 0.))
            .child(
                Button::new()
                    .small()
                    .secondary()
                    .width(Size::flex(1.0))
                    .text(t("oneclient.common.dismiss"))
                    .on_press(move |_| dismiss_dispatch.dismiss_notification(id)),
            );

        for (i, action) in entry.actions.iter().enumerate() {
            let action_dispatch = dispatch.clone();
            let kind = action.kind.clone();
            row = row.child(
                Button::new()
                    .small()
                    .width(Size::flex(1.0))
                    .text(action.label.clone())
                    .variant(if i == 0 {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    })
                    .on_press(move |_| run_action(&action_dispatch, confirm_link, &kind)),
            );
        }

        return row.into_element();
    }

    rect().into_element()
}

fn transfer_footer(stats: TransferStats) -> Element {
    let speed = format!("{}/s", format_size(stats.speed_bps as u64));
    let eta = stats.eta_secs.map(|secs| {
        tf(
            "oneclient.components.notifications.time_left",
            &[&format_durations(secs as i64)],
        )
    });

    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .main_align(Alignment::SpaceBetween)
        .child(
            label()
                .text(speed)
                .font_size(text_size(10.))
                .color(colors::fg_secondary()),
        )
        .maybe_child(eta.map(|eta| {
            label()
                .text(eta)
                .font_size(text_size(10.))
                .color(colors::fg_secondary())
                .into_element()
        }))
        .into_element()
}

pub(crate) fn run_action(
    dispatch: &crate::Actions,
    mut confirm_link: State<Option<String>>,
    kind: &NotificationActionKind,
) {
    match kind {
        NotificationActionKind::OpenClusterUpdate(summaries) => {
            dispatch.open_cluster_update(summaries.clone());
        }
        NotificationActionKind::OpenUrl(url) if url == crate::constants::RELEASES_URL => {
            crate::platform::open_url(url);
        }
        NotificationActionKind::OpenUrl(url) => confirm_link.set(Some(url.clone())),
        NotificationActionKind::OpenChat(group_id) => {
            dispatch.close_notification_center();
            dispatch.show_chat(*group_id);
        }
    }
}

#[derive(PartialEq)]
struct Footer;

impl Component for Footer {
    fn render(&self) -> impl IntoElement {
        let dispatch = use_dispatch();
        let is_empty = !use_notifications_snapshot()
            .inbox
            .iter()
            .any(|e| e.dismissable());

        rect()
            .horizontal()
            .width(Size::fill())
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .child(
                Button::new()
                    .ghost()
                    .small()
                    .disabled(is_empty)
                    .on_press(move |_| dispatch.clear_notification_inbox())
                    .child(Icon::new(IconType::Trash01).size(16.).color(if is_empty {
                        colors::fg_primary_disabled()
                    } else {
                        colors::fg_primary()
                    }))
                    .text(t("oneclient.components.notifications.clear_all")),
            )
    }
}

fn icon_for(entry: &InboxEntry) -> IconType {
    if let Some(icon) = entry.icon {
        return icon;
    }
    if entry.is_loading && entry.progress.is_some() {
        return IconType::DownloadCloud02;
    }
    match entry.level {
        Level::Error => IconType::AlertTriangle,
        Level::Info => IconType::InfoCircle,
    }
}

fn level_color(level: &Level) -> Color {
    match level {
        Level::Info => colors::fg_primary(),
        Level::Error => colors::danger(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_opens_below_the_cluster_launch_button() {
        assert!(
            PANEL_TOP_PX
                >= crate::theme::NAVBAR_HEIGHT_PX + crate::layout::BAR_SPACING
                    + crate::layout::HEADER_HEIGHT,
            "the notification center must drop under the cluster header, \
             whose right side holds the Launch button"
        );
    }
}
