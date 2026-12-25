use std::io::{IsTerminal, Write};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) fn info(msg: impl std::fmt::Display) {
    let line =
        format!("[{} {} ] {msg}", get_date_time(), colorize("INFO", "32", stdout_is_terminal()));
    let _ = writeln!(std::io::stdout().lock(), "{line}");
}

pub(crate) fn debug(msg: impl std::fmt::Display) {
    if debug_enabled() {
        let line = format!(
            "[{} {} ] {msg}",
            get_date_time(),
            colorize("DEBUG", "36", stdout_is_terminal())
        );
        let _ = writeln!(std::io::stdout().lock(), "{line}");
    }
}

pub(crate) fn error(msg: impl std::fmt::Display) {
    let line =
        format!("[{} {} ] {msg}", get_date_time(), colorize("ERROR", "31", stderr_is_terminal()));
    let _ = writeln!(std::io::stderr().lock(), "{line}");
}

fn colorize(label: &str, ansi_code: &str, use_color: bool) -> String {
    if use_color {
        format!("\x1b[{ansi_code}m{label}\x1b[0m")
    } else {
        label.to_string()
    }
}

fn stdout_is_terminal() -> bool {
    static STDOUT_IS_TERMINAL: OnceLock<bool> = OnceLock::new();
    *STDOUT_IS_TERMINAL.get_or_init(|| std::io::stdout().is_terminal())
}

fn stderr_is_terminal() -> bool {
    static STDERR_IS_TERMINAL: OnceLock<bool> = OnceLock::new();
    *STDERR_IS_TERMINAL.get_or_init(|| std::io::stderr().is_terminal())
}

fn debug_enabled() -> bool {
    static DEBUG_ENABLED: OnceLock<bool> = OnceLock::new();
    *DEBUG_ENABLED.get_or_init(|| is_debug_log_level(std::env::var("RUROCO_LOG").ok()))
}

/// Pure helper so the `RUROCO_LOG` parsing itself is testable without racing on the real env var.
fn is_debug_log_level(value: Option<String>) -> bool {
    value.is_some_and(|v| v.eq_ignore_ascii_case("debug"))
}

fn get_date_time() -> String {
    format_utc(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default())
}

fn format_utc(since_epoch: Duration) -> String {
    let secs = since_epoch.as_secs();
    let (year, month, day) = civil_from_days(secs / 86_400);
    let (hour, minute, second) = (secs / 3_600 % 24, secs / 60 % 60, secs % 60);
    let millis = since_epoch.subsec_millis();
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

// https://howardhinnant.github.io/date_algorithms.html#civil_from_days
fn civil_from_days(days_since_epoch: u64) -> (u64, u64, u64) {
    let days = days_since_epoch + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    (year_of_era + era * 400 + u64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::{colorize, format_utc, is_debug_log_level};
    use std::time::Duration;

    #[test]
    fn test_is_debug_log_level() {
        assert!(is_debug_log_level(Some("debug".to_string())));
        assert!(is_debug_log_level(Some("DEBUG".to_string())));
        assert!(is_debug_log_level(Some("Debug".to_string())));
        assert!(!is_debug_log_level(Some("info".to_string())));
        assert!(!is_debug_log_level(Some("".to_string())));
        assert!(!is_debug_log_level(None));
    }

    #[test]
    fn test_colorize() {
        assert_eq!(colorize("INFO", "32", true), "\x1b[32mINFO\x1b[0m");
        assert_eq!(colorize("INFO", "32", false), "INFO");
    }

    #[test]
    fn test_format_utc_known_dates() {
        for (millis, expected) in [
            (0, "1970-01-01T00:00:00.000Z"),
            (951_782_400_000, "2000-02-29T00:00:00.000Z"),
            (1_709_210_096_007, "2024-02-29T12:34:56.007Z"),
            (1_709_251_200_000, "2024-03-01T00:00:00.000Z"),
            (1_798_761_599_999, "2026-12-31T23:59:59.999Z"),
            (1_798_761_600_000, "2027-01-01T00:00:00.000Z"),
            (4_107_542_400_000, "2100-03-01T00:00:00.000Z"),
        ] {
            assert_eq!(format_utc(Duration::from_millis(millis)), expected);
        }
    }

    #[test]
    fn test_get_date_time_shape_matches_the_fail2ban_filter() {
        let formatted = super::get_date_time();

        assert!(formatted.ends_with('Z'), "unexpected format: {formatted}");
        // YYYY-MM-DDTHH:MM:SS.mmmZ
        assert_eq!(formatted.len(), 24, "unexpected format: {formatted}");
        let (date, rest) = formatted.split_at(10);
        assert_eq!(date.match_indices('-').count(), 2, "unexpected date: {date}");
        assert!(rest.starts_with('T'), "unexpected separator: {rest}");
        assert_eq!(rest.match_indices(':').count(), 2, "unexpected time: {rest}");
        assert_eq!(rest.match_indices('.').count(), 1, "unexpected fraction: {rest}");
    }
}
