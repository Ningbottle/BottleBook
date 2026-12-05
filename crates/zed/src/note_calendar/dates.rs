use std::{sync::Arc, time::Duration};

use chrono::{DateTime, Datelike, Days, NaiveDate, TimeDelta, TimeZone};
use project::markdown_index::safe_vault_note_rel_path;
use util::rel_path::RelPath;

pub(super) const WEEKDAY_NAMES: [&str; 7] = ["一", "二", "三", "四", "五", "六", "日"];
const WEEKDAY_SHORT_LABELS: [&str; 7] = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];
const MIN_MIDNIGHT_DELAY: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CalendarDay {
    pub date: NaiveDate,
    pub in_month: bool,
}

pub(super) fn first_of_month(date: NaiveDate) -> NaiveDate {
    date - Days::new(u64::from(date.day0()))
}

pub(super) fn month_weeks(month: NaiveDate) -> impl Iterator<Item = [CalendarDay; 7]> {
    let first = first_of_month(month);
    let offset = u64::from(first.weekday().num_days_from_monday());
    let grid_start = first.checked_sub_days(Days::new(offset)).unwrap_or(first);
    (0usize..6)
        .map(move |week| {
            std::array::from_fn(|column| {
                let date = grid_start
                    .checked_add_days(Days::new((week * 7 + column) as u64))
                    .unwrap_or(grid_start);
                CalendarDay {
                    date,
                    in_month: (date.year(), date.month()) == (first.year(), first.month()),
                }
            })
        })
        .take_while(|week| week.iter().any(|day| day.in_month))
}

pub(super) fn weekday_name(weekday: chrono::Weekday) -> &'static str {
    WEEKDAY_NAMES[weekday.num_days_from_monday() as usize]
}

pub(super) fn weekday_short_label(weekday: chrono::Weekday) -> &'static str {
    WEEKDAY_SHORT_LABELS[weekday.num_days_from_monday() as usize]
}

pub(super) fn days_in_month(date: NaiveDate) -> u32 {
    let first = first_of_month(date);
    let next = if first.month() == 12 {
        NaiveDate::from_ymd_opt(first.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(first.year(), first.month() + 1, 1)
    };
    next.map_or(30, |next_first| (next_first - first).num_days() as u32)
}

pub(super) fn day_accessibility_label(date: NaiveDate) -> String {
    let base = format!(
        "{}年{}月{}日 星期{}",
        date.year(),
        date.month(),
        date.day(),
        weekday_name(date.weekday())
    );
    match super::lunar::solar_to_lunar(date) {
        Some(lunar) => format!("{base} · 农历{}", lunar.full_label()),
        None => base,
    }
}

pub(super) fn daily_date_from_path(path: &RelPath) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(path.file_stem()?, "%Y-%m-%d").ok()
}

pub(crate) fn daily_note_rel_path(folder: &str, date: NaiveDate) -> Option<Arc<RelPath>> {
    let dir = daily_note_dir(folder)?;
    safe_vault_note_rel_path(&dir, &date.format("%Y-%m-%d").to_string())
}

fn daily_note_dir(folder: &str) -> Option<Arc<RelPath>> {
    let folder = folder.trim();
    if folder.is_empty() {
        return Some(RelPath::empty_arc());
    }
    if folder.starts_with('/') || folder.contains('\\') {
        return None;
    }
    let mut segments = Vec::new();
    for segment in folder.split('/') {
        match segment {
            "" | "." => {}
            ".." | ".obsidian" | ".git" => return None,
            other => segments.push(other),
        }
    }
    if segments.is_empty() {
        return Some(RelPath::empty_arc());
    }
    RelPath::from_unix_str(&segments.join("/"))
        .ok()
        .map(|path| path.into_arc())
}

/// Delay until the next local midnight. Clamped to a minimum so a timer that
/// fires early (clock adjustment, scheduler latency) re-checks instead of
/// spinning, and a skipped DST midnight falls back to roughly a day later.
pub(super) fn next_midnight_delay<Tz: TimeZone>(now: DateTime<Tz>) -> Duration {
    let timezone = now.timezone();
    let next = now
        .date_naive()
        .succ_opt()
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .and_then(|midnight| midnight.and_local_timezone(timezone).earliest())
        .unwrap_or_else(|| now.clone() + TimeDelta::days(1));
    next.signed_duration_since(now)
        .to_std()
        .unwrap_or(MIN_MIDNIGHT_DELAY)
        .max(MIN_MIDNIGHT_DELAY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Utc};

    /// 月初归一只保留年月、日期置 1：day0/day()/month0 混用回归的护栏。
    #[test]
    fn first_of_month_keeps_month_and_sets_day_one() {
        for date in [
            NaiveDate::from_ymd_opt(2026, 11, 27).unwrap(),
            NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(),
            NaiveDate::from_ymd_opt(2026, 11, 30).unwrap(),
            NaiveDate::from_ymd_opt(2028, 2, 29).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        ] {
            let first = first_of_month(date);
            assert_eq!(first.month(), date.month(), "{date}");
            assert_eq!(first.year(), date.year(), "{date}");
            assert_eq!(first.day(), 1, "{date}");
        }
    }

    #[test]
    fn calendar_places_leap_day_and_six_week_months() {
        let leap_month = NaiveDate::from_ymd_opt(2028, 2, 1).expect("February 2028");
        let weeks = month_weeks(leap_month).collect::<Vec<_>>();
        assert_eq!(weeks.len(), 5);
        assert_eq!(
            weeks[0][0],
            CalendarDay {
                date: NaiveDate::from_ymd_opt(2028, 1, 31).expect("January spill"),
                in_month: false,
            }
        );
        assert_eq!(
            weeks[0][1],
            CalendarDay {
                date: leap_month,
                in_month: true,
            }
        );
        assert_eq!(
            weeks[4][1].date,
            NaiveDate::from_ymd_opt(2028, 2, 29).unwrap()
        );
        assert!(weeks[4][1].in_month);
        assert_eq!(
            weeks.iter().flatten().filter(|day| day.in_month).count(),
            29
        );
        assert_eq!(
            weeks[4][2].date,
            NaiveDate::from_ymd_opt(2028, 3, 1).unwrap()
        );
        assert!(!weeks[4][2].in_month);

        let long_month = NaiveDate::from_ymd_opt(2026, 3, 1).expect("March 2026");
        let weeks = month_weeks(long_month).collect::<Vec<_>>();
        assert_eq!(weeks.len(), 6);
        assert_eq!(weeks[0][6].date, long_month);
        assert!(weeks[0][6].in_month);
        assert_eq!(
            weeks[5][1].date,
            NaiveDate::from_ymd_opt(2026, 3, 31).unwrap()
        );
        assert!(weeks[5][1].in_month);
        assert!(!weeks[5][2].in_month);
        assert_eq!(
            weeks[5][2].date,
            NaiveDate::from_ymd_opt(2026, 4, 1).unwrap()
        );
        assert_eq!(
            weeks.iter().flatten().filter(|day| day.in_month).count(),
            31
        );
    }

    #[test]
    fn leap_day_formats_and_parses_as_daily_note() {
        let leap_day = NaiveDate::from_ymd_opt(2028, 2, 29).expect("leap day");
        let path = daily_note_rel_path("", leap_day).expect("root daily note");
        assert_eq!(path.as_unix_str(), "2028-02-29.md");
        assert_eq!(daily_date_from_path(&path), Some(leap_day));

        let nested = daily_note_rel_path("日记/2028", leap_day).expect("nested daily note");
        assert_eq!(nested.as_unix_str(), "日记/2028/2028-02-29.md");
        assert_eq!(daily_date_from_path(&nested), Some(leap_day));
        assert_eq!(
            daily_date_from_path(util::rel_path::rel_path("随笔/2028-02-29.md")),
            Some(leap_day)
        );
        assert_eq!(
            daily_date_from_path(util::rel_path::rel_path("2028-02-30.md")),
            None
        );
        assert_eq!(
            daily_date_from_path(util::rel_path::rel_path("会议记录.md")),
            None
        );
    }

    #[test]
    fn daily_note_folder_rejects_unsafe_segments() {
        let date = NaiveDate::from_ymd_opt(2026, 11, 27).expect("date");
        for folder in [
            "../逃逸",
            "日记/../../越界",
            "/绝对路径",
            "C:\\windows",
            ".obsidian",
            "日记/.git",
            ".git/日记",
            "a/../../../b",
        ] {
            assert!(
                daily_note_rel_path(folder, date).is_none(),
                "folder {folder:?} must be rejected"
            );
        }
        assert_eq!(
            daily_note_rel_path("  日记/  ", date)
                .expect("trimmed folder")
                .as_unix_str(),
            "日记/2026-11-27.md"
        );
        assert_eq!(
            daily_note_rel_path("./", date)
                .expect("root alias")
                .as_unix_str(),
            "2026-11-27.md"
        );
        assert!(
            daily_note_rel_path("日记/../其他", date).is_none(),
            "parent segments are rejected outright, not normalized into another folder"
        );
    }

    #[test]
    fn midnight_delay_targets_next_local_midnight() {
        let before = Utc
            .with_ymd_and_hms(2026, 11, 27, 23, 59, 30)
            .single()
            .expect("valid UTC time");
        assert_eq!(next_midnight_delay(before), Duration::from_secs(30));

        let midnight = Utc
            .with_ymd_and_hms(2026, 11, 27, 0, 0, 0)
            .single()
            .expect("valid UTC time");
        assert_eq!(next_midnight_delay(midnight), Duration::from_secs(86_400));

        let offset = FixedOffset::east_opt(8 * 3600).expect("UTC+8");
        let local = offset
            .with_ymd_and_hms(2026, 11, 28, 0, 0, 0)
            .single()
            .expect("valid local time");
        assert_eq!(next_midnight_delay(local), Duration::from_secs(86_400));

        let leap = Utc
            .with_ymd_and_hms(2028, 2, 28, 12, 0, 0)
            .single()
            .expect("valid UTC time");
        assert_eq!(next_midnight_delay(leap), Duration::from_secs(12 * 3600));
    }

    #[test]
    fn iso_week_numbers_follow_thursday_rule() {
        let jan_first = NaiveDate::from_ymd_opt(2027, 1, 1).expect("Friday");
        assert_eq!(jan_first.iso_week().week(), 53);
        let monday = NaiveDate::from_ymd_opt(2027, 1, 4).expect("Monday");
        assert_eq!(monday.iso_week().week(), 1);
        let weeks = month_weeks(monday).collect::<Vec<_>>();
        // 网格首格是承接 1 月的上一周周一（2026-12-28，属 2026-W53），次周周一才是 2027-W01。
        assert_eq!(weeks[0][0].date.iso_week().week(), 53);
        assert_eq!(weeks[1][0].date.iso_week().week(), 1);
    }

    #[test]
    fn days_in_month_and_labels_cover_leap_years_and_lunar() {
        assert_eq!(
            days_in_month(NaiveDate::from_ymd_opt(2026, 11, 28).unwrap()),
            30
        );
        assert_eq!(
            days_in_month(NaiveDate::from_ymd_opt(2026, 12, 15).unwrap()),
            31
        );
        assert_eq!(
            days_in_month(NaiveDate::from_ymd_opt(2026, 2, 1).unwrap()),
            28
        );
        assert_eq!(
            days_in_month(NaiveDate::from_ymd_opt(2028, 2, 10).unwrap()),
            29
        );
        assert_eq!(
            days_in_month(NaiveDate::from_ymd_opt(2000, 2, 1).unwrap()),
            29
        );
        assert_eq!(
            days_in_month(NaiveDate::from_ymd_opt(2100, 2, 1).unwrap()),
            28
        );

        let saturday = NaiveDate::from_ymd_opt(2026, 11, 28).unwrap();
        assert_eq!(weekday_short_label(saturday.weekday()), "周六");
        assert_eq!(
            day_accessibility_label(saturday),
            "2026年11月28日 星期六 · 农历十月二十"
        );
    }
}
