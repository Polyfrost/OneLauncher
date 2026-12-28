use std::sync::LazyLock;
use std::time::Instant;

use freya::prelude::*;

use crate::i18n::{t, tf};
use crate::theme;
use crate::theme::{rounded, text_size};

pub fn border_all(width: f32) -> Border {
    Border::new()
        .fill(theme::colors::component_border())
        .width(BorderWidth {
            top: width,
            right: width,
            bottom: width,
            left: width,
        })
}

pub fn border_all_color(width: f32, color: Color) -> Border {
    Border::new().fill(color).width(BorderWidth {
        top: width,
        right: width,
        bottom: width,
        left: width,
    })
}

/// A tinted strip of explanation under a row; `accent` washes the background
pub fn note(message: String, accent: Color) -> Element {
    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .spacing(10.)
        .padding(Gaps::new_symmetric(12., 14.))
        .corner_radius(rounded(10.))
        .background(accent.with_a(30))
        .child(
            label()
                .text(message)
                .font_size(text_size(12.))
                .max_lines(5)
                .width(Size::flex(1.0))
                .color(theme::colors::fg_primary()),
        )
        .into_element()
}

/// A captioned, read-only path in a boxed field
pub fn path_block(caption: &'static str, path: &std::path::Path) -> Element {
    rect()
        .vertical()
        .width(Size::fill())
        .spacing(4.)
        .child(
            label()
                .text(caption)
                .font_size(text_size(11.))
                .color(theme::colors::fg_secondary()),
        )
        .child(
            rect()
                .width(Size::fill())
                .padding(Gaps::new_all(10.))
                .corner_radius(rounded(8.))
                .background(theme::colors::component_bg())
                .border(border_all_color(1., theme::colors::component_border()))
                .child(
                    label()
                        .text(path.display().to_string())
                        .font_size(text_size(12.))
                        .max_lines(3)
                        .width(Size::fill())
                        .color(theme::colors::fg_primary()),
                ),
        )
        .into_element()
}

pub fn fmt_date(ts: chrono::DateTime<chrono::Utc>) -> String {
    fmt_date_in(ts, &chrono::Local)
}

fn fmt_date_in<Tz>(ts: chrono::DateTime<chrono::Utc>, zone: &Tz) -> String
where
    Tz: chrono::TimeZone,
    Tz::Offset: std::fmt::Display,
{
    ts.with_timezone(zone).format("%Y-%m-%d %H:%M").to_string()
}

pub fn fmt_local_datetime(ts: chrono::DateTime<chrono::FixedOffset>) -> String {
    static LOCALE: LazyLock<chrono::Locale> = LazyLock::new(|| {
        sys_locale::get_locale()
            .and_then(|code| chrono::Locale::try_from(code.replace('-', "_").as_str()).ok())
            .unwrap_or(chrono::Locale::en_US)
    });

    ts.with_timezone(&chrono::Local)
        .format_localized("%x %X", *LOCALE)
        .to_string()
}

/// Shortest band is a minute nothing re-renders on a timer so a seconds counter
/// would freeze at whatever it read when the row was drawn
pub fn relative_time(created_at: Instant) -> String {
    relative_label(created_at.elapsed().as_secs())
}

fn relative_label(secs: u64) -> String {
    match secs {
        0..=59 => t("oneclient.ui.relative_time.just_now").to_string(),
        60..=3599 => tf("oneclient.ui.relative_time.minutes", &[&(secs / 60)]),
        3600..=86_399 => tf("oneclient.ui.relative_time.hours", &[&(secs / 3600)]),
        _ => tf("oneclient.ui.relative_time.days", &[&(secs / 86_400)]),
    }
}

pub fn relative_since(at: chrono::DateTime<chrono::Utc>) -> String {
    // An `Instant` can't reach back past the last boot so this never goes through one
    let elapsed = (chrono::Utc::now() - at).to_std().unwrap_or_default();
    relative_label(elapsed.as_secs())
}

/// Midnights between the two so yesterday evening is a day ago by the next morning
fn calendar_days_between<Tz: chrono::TimeZone>(
    then: chrono::DateTime<chrono::Utc>,
    now: &chrono::DateTime<Tz>,
) -> i64 {
    let then = then.with_timezone(&now.timezone()).date_naive();
    (now.date_naive() - then).num_days()
}

pub fn last_played_label(ts: Option<chrono::DateTime<chrono::Utc>>) -> String {
    let Some(ts) = ts else {
        return t("oneclient.ui.last_played.never").to_string();
    };
    match calendar_days_between(ts, &chrono::Local::now()) {
        ..=0 => t("oneclient.ui.last_played.today").to_string(),
        1 => t("oneclient.ui.last_played.yesterday").to_string(),
        d @ 2..=6 => tf("oneclient.ui.last_played.days", &[&d]),
        d @ 7..=13 => tf("oneclient.ui.last_played.weeks.one", &[&(d / 7)]),
        d @ 14..=29 => tf("oneclient.ui.last_played.weeks.other", &[&(d / 7)]),
        d @ 30..=59 => tf("oneclient.ui.last_played.months.one", &[&(d / 30)]),
        d => tf("oneclient.ui.last_played.months.other", &[&(d / 30)]),
    }
}

/// Gap the clamped menu keeps from the window edges
pub const EDGE_MARGIN: f32 = 8.;

pub fn clamp_to_window(x: f32, y: f32, width: f32, height: f32) -> (f32, f32) {
    let window = window_logical_size();
    let clamp = |pos: f32, len: f32, limit: f32| {
        pos.clamp(EDGE_MARGIN, (limit - len - EDGE_MARGIN).max(EDGE_MARGIN))
    };

    (
        clamp(x, width, window.width),
        clamp(y, height, window.height),
    )
}

/// Returns the `Rect` not an `Element` so callers can inset or round it
pub fn divider() -> Rect {
    rect()
        .width(Size::fill())
        .height(Size::px(1.))
        .background(theme::colors::component_border())
}

pub fn centered_note(text: &str) -> Element {
    rect()
        .width(Size::fill())
        .height(Size::px(240.))
        .center()
        .child(
            label()
                .text(text.to_string())
                .font_size(text_size(14.))
                .color(theme::colors::fg_secondary()),
        )
        .into_element()
}

pub fn grid_columns_for_width(width: f32, max_col: f32, gap: f32) -> usize {
    if width <= 0. {
        return 1;
    }

    (((width + gap) / (max_col + gap)).ceil() as usize).max(1)
}

pub fn columns_for(width: f32, min_cell: f32, max: usize, gap: f32) -> usize {
    let max = max.max(1);
    if width <= 0. {
        return max;
    }

    (((width + gap) / (min_cell + gap)).floor() as usize).clamp(1, max)
}

pub fn fixed_grid(cards: Vec<Element>, columns: usize, card_height: f32, gap: f32) -> Element {
    let columns = columns.max(1);
    let mut root = rect().vertical().width(Size::fill()).spacing(gap);

    for (index, chunk) in cards.chunks(columns).enumerate() {
        let mut row = rect()
            .key(index)
            .horizontal()
            .width(Size::fill())
            .height(Size::px(card_height))
            .content(Content::Flex)
            .spacing(gap);

        for card in chunk {
            row = row.child(
                rect()
                    .width(Size::flex(1.0))
                    .height(Size::fill())
                    .child(card.clone()),
            );
        }
        for _ in chunk.len()..columns {
            row = row.child(rect().width(Size::flex(1.0)).height(Size::fill()));
        }

        root = root.child(row.into_element());
    }

    root.into_element()
}

/// Short final rows are padded with empty flex cells so tiles keep the column width
pub fn flow_grid(items: Vec<Element>, cols: usize, mut width: State<f32>, gap: f32) -> Element {
    let cols = cols.max(1);

    let mut root = rect().vertical().width(Size::fill()).spacing(gap);
    let mut iter = items.into_iter();
    let mut remaining = true;
    while remaining {
        let mut row = rect()
            .horizontal()
            .width(Size::fill())
            .spacing(gap)
            .content(Content::Flex);
        let mut filled = 0;
        for _ in 0..cols {
            if let Some(item) = iter.next() {
                row = row.child(item);
                filled += 1;
            } else {
                row = row.child(rect().width(Size::flex(1.0)));
            }
        }
        if filled == 0 {
            break;
        }
        remaining = filled == cols;
        root = root.child(row.into_element());
    }

    root.on_sized(move |event: Event<SizedEventData>| {
        let w = event.data().area.width();
        if (w - *width.peek()).abs() > 0.5 {
            *width.write() = w;
        }
    })
    .into_element()
}

pub fn entrance_motion_layer(
    slide_x: f32,
    slide_y: f32,
    opacity: f32,
    child: impl IntoElement,
) -> impl IntoElement {
    rect()
        .width(Size::fill())
        .height(Size::fill())
        .overflow(Overflow::Clip)
        .child(
            rect()
                .width(Size::fill())
                .height(Size::fill())
                .position(Position::new_absolute().top(slide_y).left(slide_x))
                .opacity(opacity)
                .child(child),
        )
        .into_element()
}

pub trait ImageFallbackExt: Sized {
    fn fallback(self, placeholder: impl IntoElement) -> Self;
}

impl ImageFallbackExt for ImageViewer {
    fn fallback(self, placeholder: impl IntoElement) -> Self {
        let placeholder = placeholder.into_element();
        self.error_renderer(move |_: String| placeholder.clone())
    }
}

pub fn window_logical_size() -> Size2D {
    *Platform::get().current_window().root_size.peek()
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Duration, FixedOffset, Utc};

    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    #[test]
    fn yesterday_evening_is_a_day_ago_the_next_morning() {
        let zone = FixedOffset::west_opt(3 * 3600).unwrap();
        let morning = at("2026-07-16T12:00:00Z").with_timezone(&zone);

        // 22:00 the evening before and 00:30 the same day, both in that zone
        assert_eq!(
            calendar_days_between(at("2026-07-16T01:00:00Z"), &morning),
            1
        );
        assert_eq!(
            calendar_days_between(at("2026-07-16T03:30:00Z"), &morning),
            0
        );
    }

    #[test]
    fn dates_are_shown_in_the_given_zone() {
        let zone = FixedOffset::west_opt(3 * 3600).unwrap();
        assert_eq!(
            fmt_date_in(at("2026-07-16T01:00:00Z"), &zone),
            "2026-07-15 22:00"
        );
    }

    #[test]
    fn an_age_longer_than_the_uptime_is_still_counted() {
        let label = relative_since(Utc::now() - Duration::days(4000));
        assert_eq!(label, relative_label(4000 * 86_400));
        assert_ne!(label, relative_label(0));
    }
}
