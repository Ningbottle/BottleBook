use chrono::NaiveDate;

const LUNAR_BASE_YEAR: i32 = 1900;

/// Bit-packed lunar year descriptors for 1900..=2100 (verified against macOS `NSCalendarIdentifierChinese`):
/// - bits 0..=3: leap month number (0 if none, 1..=12 otherwise)
/// - bits 4..=15: regular months 1..=12 (bit `16 - m` set => 30 days, clear => 29 days)
/// - bit 16: leap month length (set => 30 days, clear => 29 days)
const LUNAR_YEAR_DATA: [u32; 201] = [
    0x04bd8, 0x04ae0, 0x0a570, 0x054d5, 0x0d260, 0x0d950, 0x16554, 0x056a0, 0x09ad0, 0x055d2,
    0x04ae0, 0x0a5b6, 0x0a4d0, 0x0d250, 0x1d295, 0x0b550, 0x056a0, 0x0ada2, 0x095b0, 0x14977,
    0x049b0, 0x0a4b0, 0x0b4b5, 0x06a50, 0x06d40, 0x1ab54, 0x02b60, 0x09570, 0x052f2, 0x04970,
    0x06566, 0x0d4a0, 0x0ea50, 0x16a95, 0x05ad0, 0x02b60, 0x186e3, 0x092e0, 0x1c8d7, 0x0c950,
    0x0d4a0, 0x1d8a6, 0x0b550, 0x056a0, 0x1a5b4, 0x025d0, 0x092d0, 0x0d2b2, 0x0a950, 0x0b557,
    0x06ca0, 0x0b550, 0x15355, 0x04da0, 0x0a5b0, 0x14573, 0x052b0, 0x0a9a8, 0x0e950, 0x06aa0,
    0x0aea6, 0x0ab50, 0x04b60, 0x0aae4, 0x0a570, 0x05260, 0x0f263, 0x0d950, 0x05b57, 0x056a0,
    0x096d0, 0x04dd5, 0x04ad0, 0x0a4d0, 0x0d4d4, 0x0d250, 0x0d558, 0x0b540, 0x0b6a0, 0x195a6,
    0x095b0, 0x049b0, 0x0a974, 0x0a4b0, 0x0b27a, 0x06a50, 0x06d40, 0x0af46, 0x0ab60, 0x09570,
    0x04af5, 0x04970, 0x064b0, 0x074a3, 0x0ea50, 0x06b58, 0x05ac0, 0x0ab60, 0x096d5, 0x092e0,
    0x0c960, 0x0d954, 0x0d4a0, 0x0da50, 0x07552, 0x056a0, 0x0abb7, 0x025d0, 0x092d0, 0x0cab5,
    0x0a950, 0x0b4a0, 0x0baa4, 0x0ad50, 0x055d9, 0x04ba0, 0x0a5b0, 0x15176, 0x052b0, 0x0a930,
    0x07954, 0x06aa0, 0x0ad50, 0x05b52, 0x04b60, 0x0a6e6, 0x0a4e0, 0x0d260, 0x0ea65, 0x0d530,
    0x05aa0, 0x076a3, 0x096d0, 0x04afb, 0x04ad0, 0x0a4d0, 0x1d0b6, 0x0d250, 0x0d520, 0x0dd45,
    0x0b5a0, 0x056d0, 0x055b2, 0x049b0, 0x0a577, 0x0a4b0, 0x0aa50, 0x1b255, 0x06d20, 0x0ada0,
    0x14b63, 0x09370, 0x049f8, 0x04970, 0x064b0, 0x168a6, 0x0ea50, 0x06b20, 0x1a6c4, 0x0aae0,
    0x092e0, 0x0d2e3, 0x0c960, 0x0d557, 0x0d4a0, 0x0da50, 0x05d55, 0x056a0, 0x0a6d0, 0x055d4,
    0x052d0, 0x0a9b8, 0x0a950, 0x0b4a0, 0x0b6a6, 0x0ad50, 0x055a0, 0x0aba4, 0x0a5b0, 0x052b0,
    0x0b273, 0x06930, 0x07337, 0x06aa0, 0x0ad50, 0x14b55, 0x04b60, 0x0a570, 0x054e4, 0x0d160,
    0x0e968, 0x0d520, 0x0daa0, 0x16aa6, 0x056d0, 0x04ae0, 0x0a9d4, 0x0a4d0, 0x0d150, 0x0f252,
    0x0d520,
];

const LUNAR_MONTH_NAMES: [&str; 12] = [
    "正月", "二月", "三月", "四月", "五月", "六月", "七月", "八月", "九月", "十月", "冬月", "腊月",
];

const LUNAR_DAY_NAMES: [&str; 30] = [
    "初一", "初二", "初三", "初四", "初五", "初六", "初七", "初八", "初九", "初十", "十一", "十二",
    "十三", "十四", "十五", "十六", "十七", "十八", "十九", "二十", "廿一", "廿二", "廿三", "廿四",
    "廿五", "廿六", "廿七", "廿八", "廿九", "三十",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LunarDate {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub is_leap: bool,
}

impl LunarDate {
    pub(super) fn month_label(self) -> String {
        let name = LUNAR_MONTH_NAMES
            .get(usize::from(self.month.saturating_sub(1)))
            .copied()
            .unwrap_or("正月");
        if self.is_leap {
            format!("闰{name}")
        } else {
            name.to_owned()
        }
    }

    pub(super) fn day_label(self) -> &'static str {
        LUNAR_DAY_NAMES
            .get(usize::from(self.day.saturating_sub(1)))
            .copied()
            .unwrap_or("初一")
    }

    pub(super) fn full_label(self) -> String {
        format!("{}{}", self.month_label(), self.day_label())
    }

    pub(super) fn short_label(self) -> String {
        if self.day == 1 {
            self.month_label()
        } else {
            self.day_label().to_owned()
        }
    }

    pub(super) fn vertical_chars(self) -> Vec<char> {
        self.full_label().chars().collect()
    }
}

pub(super) fn solar_to_lunar(date: NaiveDate) -> Option<LunarDate> {
    let base = NaiveDate::from_ymd_opt(1900, 1, 31)?;
    let offset = date.signed_duration_since(base).num_days();
    if offset < 0 {
        return None;
    }
    let mut remaining = offset as u32;
    for (idx, &code) in LUNAR_YEAR_DATA.iter().enumerate() {
        let days_in_year = year_days(code);
        if remaining < days_in_year {
            return decode_year(LUNAR_BASE_YEAR + idx as i32, code, remaining);
        }
        remaining -= days_in_year;
    }
    None
}

fn decode_year(year: i32, code: u32, mut remaining: u32) -> Option<LunarDate> {
    let leap = leap_month(code);
    for month in 1..=12u8 {
        let days = month_days(code, month);
        if remaining < days {
            return Some(LunarDate {
                year,
                month,
                day: (remaining + 1) as u8,
                is_leap: false,
            });
        }
        remaining -= days;
        if month == leap {
            let leap_days = leap_month_days(code);
            if remaining < leap_days {
                return Some(LunarDate {
                    year,
                    month,
                    day: (remaining + 1) as u8,
                    is_leap: true,
                });
            }
            remaining -= leap_days;
        }
    }
    None
}

fn leap_month(code: u32) -> u8 {
    (code & 0xf) as u8
}

fn leap_month_days(code: u32) -> u32 {
    if (code & 0x10000) != 0 { 30 } else { 29 }
}

fn month_days(code: u32, month: u8) -> u32 {
    if (code & (1 << (16 - month))) != 0 {
        30
    } else {
        29
    }
}

fn year_days(code: u32) -> u32 {
    let regular: u32 = (1..=12u8).map(|month| month_days(code, month)).sum();
    if leap_month(code) != 0 {
        regular + leap_month_days(code)
    } else {
        regular
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ymd(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).expect("valid date")
    }

    #[test]
    fn converts_known_solar_dates_and_formats_labels() {
        let nov_28 = solar_to_lunar(ymd(2026, 11, 28)).expect("2026-11-28");
        assert_eq!(
            nov_28,
            LunarDate {
                year: 2026,
                month: 10,
                day: 20,
                is_leap: false,
            }
        );
        assert_eq!(nov_28.full_label(), "十月二十");
        assert_eq!(nov_28.short_label(), "二十");
        assert_eq!(nov_28.vertical_chars(), vec!['十', '月', '二', '十']);

        let nov_29 = solar_to_lunar(ymd(2026, 11, 29)).expect("2026-11-29");
        assert_eq!(nov_29.full_label(), "十月廿一");
        assert_eq!(nov_29.short_label(), "廿一");

        let nov_30 = solar_to_lunar(ymd(2026, 11, 30)).expect("2026-11-30");
        assert_eq!(nov_30.full_label(), "十月廿二");
        assert_eq!(nov_30.short_label(), "廿二");

        let cny_2026 = solar_to_lunar(ymd(2026, 2, 17)).expect("2026-02-17");
        assert_eq!(cny_2026.full_label(), "正月初一");
        assert_eq!(cny_2026.short_label(), "正月");
    }

    #[test]
    fn handles_leap_months_leap_days_and_boundaries() {
        let leap_start = solar_to_lunar(ymd(2025, 7, 25)).expect("2025-07-25");
        assert_eq!(
            leap_start,
            LunarDate {
                year: 2025,
                month: 6,
                day: 1,
                is_leap: true,
            }
        );
        assert_eq!(leap_start.full_label(), "闰六月初一");
        assert_eq!(leap_start.short_label(), "闰六月");
        assert_eq!(
            leap_start.vertical_chars(),
            vec!['闰', '六', '月', '初', '一']
        );

        let leap_end = solar_to_lunar(ymd(2025, 8, 22)).expect("2025-08-22");
        assert_eq!(leap_end.full_label(), "闰六月廿九");

        let next_month = solar_to_lunar(ymd(2025, 8, 23)).expect("2025-08-23");
        assert_eq!(next_month.full_label(), "七月初一");

        let solar_leap_day = solar_to_lunar(ymd(2028, 2, 29)).expect("2028-02-29");
        assert_eq!(solar_leap_day.full_label(), "二月初五");

        let base = solar_to_lunar(ymd(1900, 1, 31)).expect("1900-01-31");
        assert_eq!(base.full_label(), "正月初一");

        let late = solar_to_lunar(ymd(2099, 12, 31)).expect("2099-12-31");
        assert_eq!(late.full_label(), "冬月二十");

        assert!(solar_to_lunar(ymd(1899, 12, 31)).is_none());
        assert!(solar_to_lunar(ymd(2101, 1, 29)).is_none());
    }
}
