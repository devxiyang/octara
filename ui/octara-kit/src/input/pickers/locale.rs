//! Locale data for the Kit calendar, clock, and color picker.

use super::{ClockTime, Date, TimeFormat, Weekday};

/// The order used to speak dates and show date-picker values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateOrder {
    MonthDayYear,
    DayMonthYear,
    YearMonthDay,
}

/// Calendar and clock conventions plus labels for picker controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PickerLocale {
    pub date_order: DateOrder,
    /// Month names in January-to-December order.
    pub months: [&'static str; 12],
    /// Weekday headings in Monday-to-Sunday order.
    pub weekdays: [&'static str; 7],
    pub first_weekday: Weekday,
    pub year_suffix: &'static str,
    pub day_suffix: &'static str,
    pub time_format: TimeFormat,
    pub time_separator: &'static str,
    pub am: &'static str,
    pub pm: &'static str,
    pub period_before_time: bool,
    pub right_to_left: bool,
    pub previous_month: &'static str,
    pub next_month: &'static str,
    pub hour: &'static str,
    pub minute: &'static str,
    pub increment_hour: &'static str,
    pub decrement_hour: &'static str,
    pub increment_minute: &'static str,
    pub decrement_minute: &'static str,
    pub period: &'static str,
    pub hexadecimal: &'static str,
    /// Red, green, blue, and alpha control labels.
    pub channels: [&'static str; 4],
}

impl PickerLocale {
    pub const fn en_us() -> Self {
        Self {
            date_order: DateOrder::MonthDayYear,
            months: [
                "January",
                "February",
                "March",
                "April",
                "May",
                "June",
                "July",
                "August",
                "September",
                "October",
                "November",
                "December",
            ],
            weekdays: ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
            first_weekday: Weekday::Sunday,
            year_suffix: "",
            day_suffix: "",
            time_format: TimeFormat::TwelveHour,
            time_separator: ":",
            am: "AM",
            pm: "PM",
            period_before_time: false,
            right_to_left: false,
            previous_month: "Previous month",
            next_month: "Next month",
            hour: "Hour",
            minute: "Minute",
            increment_hour: "Next hour",
            decrement_hour: "Previous hour",
            increment_minute: "Next minute",
            decrement_minute: "Previous minute",
            period: "Day period",
            hexadecimal: "Hex color",
            channels: ["Red", "Green", "Blue", "Alpha"],
        }
    }

    pub const fn en_gb() -> Self {
        Self {
            date_order: DateOrder::DayMonthYear,
            first_weekday: Weekday::Monday,
            time_format: TimeFormat::TwentyFourHour,
            ..Self::en_us()
        }
    }

    pub const fn zh_cn() -> Self {
        Self {
            date_order: DateOrder::YearMonthDay,
            months: ["1月", "2月", "3月", "4月", "5月", "6月", "7月", "8月", "9月", "10月", "11月", "12月"],
            weekdays: ["一", "二", "三", "四", "五", "六", "日"],
            first_weekday: Weekday::Monday,
            year_suffix: "年",
            day_suffix: "日",
            time_format: TimeFormat::TwentyFourHour,
            am: "上午",
            pm: "下午",
            period_before_time: true,
            previous_month: "上个月",
            next_month: "下个月",
            hour: "小时",
            minute: "分钟",
            increment_hour: "下一小时",
            decrement_hour: "上一小时",
            increment_minute: "下一分钟",
            decrement_minute: "上一分钟",
            period: "上下午",
            hexadecimal: "十六进制颜色",
            channels: ["红色", "绿色", "蓝色", "透明度"],
            ..Self::en_us()
        }
    }

    pub fn format_date(self, date: Date) -> String {
        let year = date.year();
        let month = self.months[usize::from(date.month() - 1)];
        let day = date.day();
        match self.date_order {
            DateOrder::MonthDayYear => format!("{month} {day}, {year}"),
            DateOrder::DayMonthYear => format!("{day} {month} {year}"),
            DateOrder::YearMonthDay => format!("{year}{}{month}{day}{}", self.year_suffix, self.day_suffix),
        }
    }

    pub fn format_month(self, date: Date) -> String {
        let year = date.year();
        let month = self.months[usize::from(date.month() - 1)];
        if self.date_order == DateOrder::YearMonthDay { format!("{year}{}{month}", self.year_suffix) } else { format!("{month} {year}") }
    }

    pub fn format_time(self, time: ClockTime) -> String {
        let separator = self.time_separator;
        let minute = time.minute();
        match self.time_format {
            TimeFormat::TwelveHour => {
                let hour = time.hour_12();
                let period = self.format_period(time);
                if self.period_before_time {
                    format!("{period} {hour}{separator}{minute:02}")
                } else {
                    format!("{hour}{separator}{minute:02} {period}")
                }
            }
            TimeFormat::TwentyFourHour => format!("{:02}{separator}{minute:02}", time.hour()),
        }
    }

    pub fn format_period(self, time: ClockTime) -> &'static str {
        if time.is_pm() { self.pm } else { self.am }
    }
}

impl Default for PickerLocale {
    fn default() -> Self {
        Self::en_us()
    }
}
