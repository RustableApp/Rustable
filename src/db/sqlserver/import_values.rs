//! Exact decimal normalization and unambiguous, precision-checked temporal input.
use chrono::{Datelike, Timelike};

pub(super) fn decimal(text: &str, precision: usize, scale: usize) -> Result<String, String> {
    let invalid = || "Number exceeds the destination's exact precision or scale.".to_owned();
    let text = text.trim();
    if text.len() > 4096 || precision == 0 || precision > 38 || scale > precision {
        return Err(invalid());
    }
    let negative = text.starts_with('-');
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let mut parts = unsigned.split(['e', 'E']);
    let mantissa = parts.next().unwrap_or("");
    let exponent = parts
        .next()
        .map(|p| p.parse::<i64>())
        .transpose()
        .map_err(|_| invalid())?
        .unwrap_or(0);
    if parts.next().is_some() || exponent.abs_diff(0) > 1_000_000 {
        return Err(invalid());
    }
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty() && fraction.is_empty()
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(invalid());
    }
    let digits = format!("{whole}{fraction}");
    let Some(first) = digits.bytes().position(|b| b != b'0') else {
        return Ok("0".into());
    };
    let last = digits.bytes().rposition(|b| b != b'0').unwrap() + 1;
    let point = whole.len() as i64 + exponent;
    if (point - first as i64).max(0) > (precision - scale) as i64
        || (last as i64 - point).max(0) > scale as i64
    {
        return Err(invalid());
    }
    let significant = &digits[first..last];
    let point = point - first as i64;
    let mut result = if negative {
        "-".to_owned()
    } else {
        String::new()
    };
    if point <= 0 {
        result.push_str("0.");
        result.push_str(&"0".repeat((-point) as usize));
        result.push_str(significant);
    } else if point as usize >= significant.len() {
        result.push_str(significant);
        result.push_str(&"0".repeat(point as usize - significant.len()));
    } else {
        let (a, b) = significant.split_at(point as usize);
        result.push_str(a);
        result.push('.');
        result.push_str(b);
    }
    Ok(result)
}

pub(super) fn temporal(text: &str, kind: &str) -> Result<String, String> {
    let invalid = || format!("Use an ISO date/time representable exactly by {kind}.");
    let text = text.trim();
    let base = kind.split('(').next().unwrap_or(kind);
    let precision = kind
        .split_once('(')
        .map(|(_, n)| n.trim_end_matches(')').parse::<u32>())
        .transpose()
        .map_err(|_| invalid())?
        .unwrap_or(7);
    if precision > 7 {
        return Err(invalid());
    }
    let valid_date = |date: chrono::NaiveDate| (1..=9999).contains(&date.year());
    let valid_time = |time: chrono::NaiveTime| {
        time.nanosecond() < 1_000_000_000
            && time.nanosecond().is_multiple_of(10u32.pow(9 - precision))
    };
    let time_string = |time: chrono::NaiveTime| {
        let base = time.format("%H:%M:%S").to_string();
        if time.nanosecond() == 0 {
            base
        } else {
            format!(
                "{base}.{}",
                format!("{:09}", time.nanosecond()).trim_end_matches('0')
            )
        }
    };
    match base {
        "date" => {
            let date =
                chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").map_err(|_| invalid())?;
            if !valid_date(date) {
                return Err(invalid());
            }
            Ok(date.format("%Y-%m-%d").to_string())
        }
        "time" => {
            let time =
                chrono::NaiveTime::parse_from_str(text, "%H:%M:%S%.f").map_err(|_| invalid())?;
            if !valid_time(time) {
                return Err(invalid());
            }
            Ok(time_string(time))
        }
        "datetimeoffset" => {
            let date = chrono::DateTime::parse_from_rfc3339(text).map_err(|_| invalid())?;
            let offset = date.offset().local_minus_utc();
            if !valid_date(date.date_naive())
                || !valid_date(date.naive_utc().date())
                || offset.abs() > 14 * 3600
                || offset % 60 != 0
                || !valid_time(date.time())
            {
                return Err(invalid());
            }
            Ok(format!(
                "{}T{}{}",
                date.format("%Y-%m-%d"),
                time_string(date.time()),
                date.format("%:z")
            ))
        }
        "datetime2" | "datetime" | "smalldatetime" => {
            let date = chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f")
                .or_else(|_| chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f"))
                .map_err(|_| invalid())?;
            if !valid_date(date.date()) || !valid_time(date.time()) {
                return Err(invalid());
            }
            if base == "datetime"
                && (date.year() < 1753
                    || !date.nanosecond().is_multiple_of(1_000_000)
                    || ![0, 3, 7].contains(&((date.nanosecond() / 1_000_000) % 10)))
            {
                return Err(invalid());
            }
            if base == "smalldatetime"
                && (date.date() < chrono::NaiveDate::from_ymd_opt(1900, 1, 1).unwrap()
                    || date.date() > chrono::NaiveDate::from_ymd_opt(2079, 6, 6).unwrap()
                    || date.second() != 0
                    || date.nanosecond() != 0)
            {
                return Err(invalid());
            }
            Ok(format!(
                "{}T{}",
                date.format("%Y-%m-%d"),
                time_string(date.time())
            ))
        }
        _ => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exponent_normalization_never_uses_floating_point() {
        assert_eq!(decimal("-001.2300e2", 5, 2).unwrap(), "-123");
        assert_eq!(decimal("123e-4", 5, 4).unwrap(), "0.0123");
        assert_eq!(decimal("0e999999", 5, 4).unwrap(), "0");
        assert_eq!(
            decimal("99999999999999999999999999999999999999", 38, 0).unwrap(),
            "99999999999999999999999999999999999999"
        );
        assert!(decimal("1e1000000", 38, 0).is_err());
        assert!(decimal("1e-1000000", 38, 38).is_err());
        assert!(decimal("1.234", 5, 2).is_err());
        assert!(decimal(".", 5, 2).is_err());
    }
    #[test]
    fn temporal_inputs_preserve_precision_range_and_zone() {
        assert_eq!(temporal("2024-02-29", "date").unwrap(), "2024-02-29");
        assert!(temporal("2023-02-29", "date").is_err());
        assert_eq!(
            temporal("2024-02-29 12:34:56.1234000", "datetime2(4)").unwrap(),
            "2024-02-29T12:34:56.1234"
        );
        assert!(temporal("12:34:56.12345", "time(4)").is_err());
        assert!(temporal("23:59:60", "time(7)").is_err());
        assert!(temporal("2024-02-29T12:34:56.1234567+14:00", "datetimeoffset(7)").is_ok());
        assert!(temporal("2024-02-29T12:34:56+14:01", "datetimeoffset(7)").is_err());
        assert!(temporal("0001-01-01T00:00:00+14:00", "datetimeoffset(7)").is_err());
        assert!(temporal("2024-02-29T12:34:56.004", "datetime").is_err());
        assert!(temporal("2024-02-29T12:34:56.003", "datetime").is_ok());
        assert!(temporal("2024-02-29T12:34:01", "smalldatetime").is_err());
    }
}
