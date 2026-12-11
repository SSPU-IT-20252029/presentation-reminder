use chrono::{Datelike, Duration, NaiveDate, Weekday};

use crate::domain::dates;

/// Nationwide Czech public holidays ("státní svátky").
pub fn is_public_holiday(date: NaiveDate) -> bool {
    let day = (date.month(), date.day());
    let fixed = matches!(
        day,
        (1, 1)
            | (5, 1)
            | (5, 8)
            | (7, 5)
            | (7, 6)
            | (9, 28)
            | (10, 28)
            | (11, 17)
            | (12, 24)
            | (12, 25)
            | (12, 26)
    );
    if fixed {
        return true;
    }

    let easter = easter_sunday(date.year());
    date == easter - Duration::days(2) || date == easter + Duration::days(1)
}

/// Nationwide Czech school holidays ("školní prázdniny") that apply to every
/// school. Regional spring holidays ("jarní prázdniny") depend on the school's
/// district, so they have to be added per schedule as custom holidays.
pub fn is_school_holiday(date: NaiveDate) -> bool {
    let month = date.month();
    let day = date.day();

    // Hlavní prázdniny.
    if month == 7 || month == 8 {
        return true;
    }

    // Vánoční prázdniny.
    if (month == 12 && day >= 22) || (month == 1 && day <= 3) {
        let school_year = if month == 12 {
            date.year()
        } else {
            date.year() - 1
        };
        let (start, end) = christmas_holidays(school_year);
        if date >= start && date <= end {
            return true;
        }
    }

    // Podzimní prázdniny: two days attached to the 28 October public holiday.
    if month == 10 && autumn_holidays(date.year()).contains(&day) {
        return true;
    }

    // Jednodenní pololetní prázdniny: the Friday between 29 January and
    // 4 February.
    if ((month == 1 && day >= 29) || (month == 2 && day <= 4))
        && date == midyear_holiday(date.year())
    {
        return true;
    }

    // Velikonoční prázdniny: Thursday before Good Friday through Easter
    // Monday.
    let easter = easter_sunday(date.year());
    date >= easter - Duration::days(3) && date <= easter + Duration::days(1)
}

/// Whether school is open on `date`, ignoring custom per-schedule holidays.
pub fn is_school_open(date: NaiveDate) -> bool {
    !is_public_holiday(date) && !is_school_holiday(date)
}

/// Whether school is open on `date`, also honouring custom closed dates such
/// as the district's spring holidays.
pub fn is_school_open_with(date: NaiveDate, custom: &[NaiveDate]) -> bool {
    is_school_open(date) && !custom.contains(&date)
}

/// First occurrence of `weekday` on or after `date` when school is open.
pub fn next_school_day_on_or_after(
    weekday: u32,
    date: NaiveDate,
    custom: &[NaiveDate],
) -> NaiveDate {
    if !(1..=7).contains(&weekday) {
        return date;
    }

    let mut candidate = dates::next_on_or_after(weekday, date);
    // Ten years is far beyond any realistic holiday streak and keeps the loop
    // bounded even if every date was added as a custom holiday.
    for _ in 0..520 {
        if is_school_open_with(candidate, custom) {
            return candidate;
        }
        candidate = dates::add_weeks(candidate, 1);
    }
    candidate
}

/// First occurrence of `weekday` strictly after `date` when school is open.
pub fn next_school_day_after(weekday: u32, date: NaiveDate, custom: &[NaiveDate]) -> NaiveDate {
    next_school_day_on_or_after(weekday, date + Duration::days(1), custom)
}

fn christmas_holidays(year: i32) -> (NaiveDate, NaiveDate) {
    let dec23 = NaiveDate::from_ymd_opt(year, 12, 23).expect("valid date");
    let start = if dec23.weekday() == Weekday::Tue {
        dec23 - Duration::days(1)
    } else {
        dec23
    };

    let jan2 = NaiveDate::from_ymd_opt(year + 1, 1, 2).expect("valid date");
    let jan3 = NaiveDate::from_ymd_opt(year + 1, 1, 3).expect("valid date");
    let end = if jan3.weekday() == Weekday::Fri {
        jan3
    } else {
        jan2
    };

    (start, end)
}

/// The two autumn holiday days, based on the weekday of 28 October.
fn autumn_holidays(year: i32) -> [u32; 2] {
    let oct28 = NaiveDate::from_ymd_opt(year, 10, 28).expect("valid date");
    match oct28.weekday() {
        Weekday::Mon | Weekday::Wed => [29, 30],
        Weekday::Tue | Weekday::Thu => [27, 29],
        Weekday::Fri | Weekday::Sat => [26, 27],
        Weekday::Sun => [29, 30],
    }
}

fn midyear_holiday(year: i32) -> NaiveDate {
    let mut date = NaiveDate::from_ymd_opt(year, 1, 29).expect("valid date");
    while date.weekday() != Weekday::Fri {
        date += Duration::days(1);
    }
    date
}

/// Gregorian Easter Sunday (Anonymous Gregorian algorithm).
fn easter_sunday(year: i32) -> NaiveDate {
    let a = year % 19;
    let b = year / 100;
    let c = year % 100;
    let d = b / 4;
    let e = b % 4;
    let f = (b + 8) / 25;
    let g = (b - f + 1) / 3;
    let h = (19 * a + b - d - g + 15) % 30;
    let i = c / 4;
    let k = c % 4;
    let l = (32 + 2 * e + 2 * i - h - k) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let month = (h + l - 7 * m + 114) / 31;
    let day = ((h + l - 7 * m + 114) % 31) + 1;

    NaiveDate::from_ymd_opt(year, month as u32, day as u32).expect("valid Easter date")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn fixed_public_holidays_are_closed() {
        for (month, day) in [
            (1, 1),
            (5, 1),
            (5, 8),
            (7, 5),
            (7, 6),
            (9, 28),
            (10, 28),
            (11, 17),
            (12, 24),
            (12, 25),
            (12, 26),
        ] {
            assert!(is_public_holiday(date(2027, month, day)));
            assert!(!is_school_open(date(2027, month, day)));
        }
    }

    #[test]
    fn easter_holidays_are_closed() {
        let easter = easter_sunday(2027);
        assert_eq!(easter, date(2027, 3, 28));

        assert!(is_public_holiday(date(2027, 3, 26)));
        assert!(is_public_holiday(date(2027, 3, 29)));
        assert!(is_school_holiday(date(2027, 3, 25)));
        assert!(!is_school_open(date(2027, 3, 25)));
    }

    #[test]
    fn summer_christmas_and_autumn_are_closed() {
        assert!(is_school_holiday(date(2026, 7, 1)));
        assert!(is_school_holiday(date(2026, 8, 31)));
        assert!(is_school_holiday(date(2026, 12, 23)));
        assert!(is_school_holiday(date(2027, 1, 2)));
        assert!(is_school_holiday(date(2026, 10, 29)));
        assert!(is_school_holiday(date(2026, 10, 30)));
        assert!(!is_school_open(date(2026, 10, 30)));
        assert!(is_school_open(date(2026, 10, 27)));
    }

    #[test]
    fn christmas_follows_the_legal_edge_cases() {
        // 23 December is a Tuesday, so the holidays start on Monday.
        assert!(is_school_holiday(date(2025, 12, 22)));
        assert!(!is_school_holiday(date(2025, 12, 21)));

        // 3 January is a Friday, so the holidays end on that Friday.
        assert!(is_school_holiday(date(2025, 1, 3)));
        assert!(!is_school_holiday(date(2024, 1, 4)));
    }

    #[test]
    fn midyear_holiday_is_the_friday_between_29_january_and_4_february() {
        assert_eq!(midyear_holiday(2024), date(2024, 2, 2));
        assert_eq!(midyear_holiday(2026), date(2026, 1, 30));
        assert_eq!(midyear_holiday(2027), date(2027, 1, 29));
        assert!(is_school_holiday(date(2024, 2, 2)));
        assert!(!is_school_holiday(date(2024, 1, 26)));
    }

    #[test]
    fn regular_school_day_is_open() {
        assert!(is_school_open(date(2026, 12, 11)));
    }

    #[test]
    fn holiday_weeks_are_skipped_to_the_next_session() {
        let friday = 5;
        let christmas = date(2026, 12, 25);

        assert_eq!(
            next_school_day_on_or_after(friday, christmas, &[]),
            date(2027, 1, 8)
        );
        assert_eq!(
            next_school_day_after(friday, date(2026, 12, 18), &[]),
            date(2027, 1, 8)
        );
    }

    #[test]
    fn custom_holidays_are_skipped() {
        let spring_break = date(2027, 2, 1);
        assert_eq!(
            next_school_day_on_or_after(1, spring_break, &[spring_break]),
            date(2027, 2, 8)
        );
    }

    #[test]
    fn weekend_class_days_are_kept_outside_holidays() {
        let saturday = 6;
        assert_eq!(
            next_school_day_on_or_after(saturday, date(2026, 10, 3), &[]),
            date(2026, 10, 3)
        );
    }
}
