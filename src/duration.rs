//! Durations in milliseconds: how they are shown, exported and entered.
use anyhow::{ensure, Context, Result};
use regex::Regex;
use std::sync::LazyLock;

pub const SECOND_MS: i64 = 1_000;
pub const MINUTE_MS: i64 = 60 * SECOND_MS;
pub const HOUR_MS: i64 = 60 * MINUTE_MS;
pub const DAY_MS: i64 = 24 * HOUR_MS;

/// What a duration filter or literal accepts, for messages.
pub const SPELLINGS: &str = "2:30:00, 1d 02:00:00, 2.5h, 90m, 45s or 3d";

fn split(millis: i64) -> (&'static str, u64) {
    let sign = if millis < 0 { "-" } else { "" };
    (sign, millis.unsigned_abs())
}

fn fraction(millis: u64) -> String {
    match millis % 1000 {
        0 => String::new(),
        fraction => format!(".{fraction:03}"),
    }
}

/// `1d 02:15:00`, with milliseconds only when there are some, and a minus
/// sign before the whole duration when it is negative.
pub fn display(millis: i64) -> String {
    let (sign, millis) = split(millis);
    let seconds = millis / 1000;
    format!(
        "{sign}{}d {:02}:{:02}:{:02}{}",
        seconds / 86_400,
        seconds / 3_600 % 24,
        seconds / 60 % 60,
        seconds % 60,
        fraction(millis)
    )
}

/// `26:15:00`: hours past 24 rather than days, which pandas `to_timedelta`
/// and spreadsheets read back with the sign intact.
pub fn csv(millis: i64) -> String {
    let (sign, millis) = split(millis);
    let seconds = millis / 1000;
    format!(
        "{sign}{:02}:{:02}:{:02}{}",
        seconds / 3_600,
        seconds / 60 % 60,
        seconds % 60,
        fraction(millis)
    )
}

/// Hours as a number, as durations are drawn in plots.
pub fn hours(millis: i64) -> f64 {
    millis as f64 / HOUR_MS as f64
}

/// The duration of `amount` units of `unit_ms`, to the nearest millisecond.
pub fn from_units(amount: f64, unit_ms: i64) -> Option<i64> {
    let millis = (amount * unit_ms as f64).round();
    (millis.is_finite() && millis.abs() < i64::MAX as f64).then_some(millis as i64)
}

static CLOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(-)?\s*(?:([0-9]+)\s*(?:d|days?)\s+)?([0-9]+):([0-9]{1,2})(?::([0-9]{1,2})(?:\.([0-9]{1,3})[0-9]*)?)?$",
    )
    .unwrap()
});
static AMOUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(-)?\s*([0-9]+(?:\.[0-9]*)?|\.[0-9]+)\s*(ms|s|sec|secs|m|min|mins|h|hr|hrs|d|days?)$",
    )
    .unwrap()
});

/// Read a duration written as a clock, `2:30:00` or `1d 02:00:00` (the table's
/// own form; `26:15:00` as exported), or an amount with a unit: `2.5h`, `90m`,
/// `45s`, `3d`, `500ms`. A leading minus makes it negative.
pub fn parse(input: &str) -> Result<i64> {
    let text = input.trim().to_ascii_lowercase();
    let invalid = || format!("Enter a duration such as {SPELLINGS}");
    if let Some(clock) = CLOCK.captures(&text) {
        let part = |index: usize| -> Result<i64> {
            clock
                .get(index)
                .map_or(Ok(0), |part| part.as_str().parse())
                .with_context(invalid)
        };
        let (minutes, seconds) = (part(4)?, part(5)?);
        ensure!(minutes < 60 && seconds < 60, invalid());
        let millis = clock.get(6).map_or(Ok(0), |digits| {
            format!("{:0<3}", digits.as_str()).parse::<i64>()
        })?;
        let total = [
            (part(2)?, DAY_MS),
            (part(3)?, HOUR_MS),
            (minutes, MINUTE_MS),
            (seconds, SECOND_MS),
            (millis, 1),
        ]
        .into_iter()
        .try_fold(0_i64, |total, (amount, unit)| {
            total.checked_add(amount.checked_mul(unit)?)
        })
        .with_context(invalid)?;
        return Ok(if clock.get(1).is_some() {
            -total
        } else {
            total
        });
    }
    let amount = AMOUNT.captures(&text).with_context(invalid)?;
    let number: f64 = amount[2].parse().with_context(invalid)?;
    let unit = match &amount[3] {
        "ms" => 1,
        "s" | "sec" | "secs" => SECOND_MS,
        "m" | "min" | "mins" => MINUTE_MS,
        "h" | "hr" | "hrs" => HOUR_MS,
        _ => DAY_MS,
    };
    let millis = from_units(number, unit).with_context(invalid)?;
    Ok(if amount.get(1).is_some() {
        -millis
    } else {
        millis
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_are_shown_exported_and_read_back() {
        let millis = DAY_MS + 2 * HOUR_MS + 15 * MINUTE_MS + 7;
        assert_eq!(display(millis), "1d 02:15:00.007");
        assert_eq!(display(2 * HOUR_MS + 15 * MINUTE_MS), "0d 02:15:00");
        assert_eq!(display(-(2 * HOUR_MS + 15 * MINUTE_MS)), "-0d 02:15:00");
        assert_eq!(display(0), "0d 00:00:00");
        assert_eq!(csv(millis), "26:15:00.007");
        assert_eq!(csv(-(2 * HOUR_MS + 15 * MINUTE_MS)), "-02:15:00");
        for value in [0, millis, -millis, 59_999, -1, 1000 * DAY_MS + 1] {
            assert_eq!(parse(&display(value)).unwrap(), value, "{value}");
            assert_eq!(parse(&csv(value)).unwrap(), value, "{value}");
        }
        for (input, expected) in [
            ("2:30:00", 2 * HOUR_MS + 30 * MINUTE_MS),
            ("2:30", 2 * HOUR_MS + 30 * MINUTE_MS),
            ("1d 02:00:00", DAY_MS + 2 * HOUR_MS),
            ("1 days 02:00:00", DAY_MS + 2 * HOUR_MS),
            ("2.5h", 2 * HOUR_MS + 30 * MINUTE_MS),
            ("90m", 90 * MINUTE_MS),
            ("90 min", 90 * MINUTE_MS),
            ("45s", 45 * SECOND_MS),
            ("3d", 3 * DAY_MS),
            ("500ms", 500),
            ("-2h", -2 * HOUR_MS),
            (" 0:00:01.5 ", 1500),
        ] {
            assert_eq!(parse(input).unwrap(), expected, "{input}");
        }
        for invalid in ["", "2", "two hours", "1:60:00", "1:00:60", "2x", "--2h"] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
        assert_eq!(parse("1d").unwrap(), DAY_MS);
        assert_eq!(hours(90 * MINUTE_MS), 1.5);
    }
}
