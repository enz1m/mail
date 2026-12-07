//! Outgoing RFC 5322 dates.

const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

// Days since 1970-01-01 for a proleptic Gregorian date.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = i64::from(month);
    let day_of_year =
        (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

// An RFC 5322 `Date` value for `epoch_seconds`, written in local civil time
// with the offset between that civil time and UTC.
pub(super) fn date_value(
    epoch_seconds: i64,
    local: enzui_iced_core::local_time::LocalCivilTime,
) -> Option<String> {
    let local_days = days_from_civil(
        i64::from(local.date.year()),
        local.date.month(),
        local.date.day(),
    );
    let local_minutes = local_days * 1440 + i64::from(local.minute);
    let offset_minutes = local_minutes - epoch_seconds.div_euclid(60);
    if offset_minutes.abs() >= 24 * 60 {
        return None;
    }
    let weekday = WEEKDAYS[usize::try_from(local_days.rem_euclid(7)).ok()?];
    let month = MONTHS.get(usize::try_from(local.date.month()).ok()?.checked_sub(1)?)?;
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    Some(format!(
        "{weekday}, {} {month} {} {:02}:{:02}:{:02} {sign}{:02}{:02}",
        local.date.day(),
        local.date.year(),
        local.minute / 60,
        local.minute % 60,
        epoch_seconds.rem_euclid(60),
        offset_minutes.abs() / 60,
        offset_minutes.abs() % 60,
    ))
}

pub(super) fn current_date_value() -> Option<String> {
    let now = std::time::SystemTime::now();
    let epoch_seconds =
        i64::try_from(now.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs()).ok()?;
    let local = enzui_iced_core::local_time::local_civil_time_at(now).ok()?;
    date_value(epoch_seconds, local)
}

#[cfg(test)]
mod tests {
    use super::*;
    use enzui_iced_core::civil_date::Date;
    use enzui_iced_core::local_time::LocalCivilTime;

    #[test]
    fn dates_carry_local_time_and_offset() {
        let local = |year, month, day, minute| LocalCivilTime {
            date: Date::new(year, month, day).unwrap(),
            minute,
        };
        // 2026-12-06T13:05:09Z.
        let instant = 1_796_562_309;
        assert_eq!(
            date_value(instant, local(2026, 12, 6, 13 * 60 + 5)).as_deref(),
            Some("Sun, 6 Dec 2026 13:05:09 +0000")
        );
        assert_eq!(
            date_value(instant, local(2026, 12, 6, 14 * 60 + 5)).as_deref(),
            Some("Sun, 6 Dec 2026 14:05:09 +0100")
        );
        assert_eq!(
            date_value(instant, local(2026, 12, 6, 7 * 60 + 35)).as_deref(),
            Some("Sun, 6 Dec 2026 07:35:09 -0530")
        );
        assert_eq!(
            date_value(instant, local(2026, 12, 7, 0)).as_deref(),
            Some("Mon, 7 Dec 2026 00:00:09 +1055")
        );
        assert!(current_date_value().is_some());
    }
}
