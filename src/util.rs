//! Small helpers. Lengths are counted the way Discord counts them (UTF-16 units).
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

pub static DATA: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("data.json")).expect("data.json"));

#[cfg(feature = "testing")]
pub static AHEAD: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
#[cfg(feature = "testing")]
pub static FIXED: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
pub fn now() -> i64 {
    #[cfg(feature = "testing")]
    return match FIXED.load(std::sync::atomic::Ordering::Relaxed) { 0 => real_now() + AHEAD.load(std::sync::atomic::Ordering::Relaxed), t => t };
    #[cfg(not(feature = "testing"))]
    real_now()
}
fn real_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}
/// Settings come from the environment. Empty counts as not set.
pub fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}
pub fn env_num(k: &str, fallback: f64) -> f64 {
    env(k).and_then(|v| v.parse().ok()).unwrap_or(fallback)
}
pub fn len16(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}
/// The first `n` units, never half an emoji.
pub fn cut(s: &str, n: usize) -> &str {
    let mut used = 0;
    for (at, c) in s.char_indices() {
        used += c.len_utf16();
        if used > n { return &s[..at]; }
    }
    s
}
/// At most `n` characters, ending with "…" when something was left out.
pub fn trunc(s: &str, n: usize) -> String {
    if len16(s) <= n { s.to_string() } else { format!("{}…", cut(s, n - 1)) }
}
/// All white space as single spaces (the ends are kept, like the original).
pub fn squash(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut gap = false;
    for c in s.chars() {
        if c.is_whitespace() || c == '\u{feff}' {
            if !gap { out.push(' '); }
            gap = true;
        } else { out.push(c); gap = false; }
    }
    out
}
pub fn s(n: i64) -> &'static str { if n == 1 { "" } else { "s" } }
pub fn quote(text: &str) -> String { text.split('\n').map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n") }

/// A regular expression as JavaScript reads it: \b, \w and \d only know plain letters and digits.
pub fn js_re(source: &str) -> Regex {
    let r = source.replace(r"\b", r"(?-u:\b)").replace(r"\w", "[0-9A-Za-z_]").replace(r"\d", "[0-9]").replace(r"\D", "[^0-9]");
    Regex::new(&r).unwrap_or_else(|e| panic!("bad pattern {source}: {e}"))
}
#[macro_export]
macro_rules! re {
    ($s:expr) => {{
        static R: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| $crate::util::js_re($s));
        &*R
    }};
}
/// 2026-12-23T09:05:01.234Z
pub fn iso(ms: i64) -> String {
    let (days, t) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", t / 3_600_000, t / 60_000 % 60, t / 1000 % 60, t % 1000)
}
pub fn from_iso(s: &str) -> Option<i64> {
    let n = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some(days * 86_400_000 + n(11, 13)? * 3_600_000 + n(14, 16)? * 60_000 + n(17, 19)? * 1000 + n(20, 23).unwrap_or(0))
}
pub fn strs(v: &Value) -> Vec<&str> { v.as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default() }

pub async fn sleep(ms: u64) { tokio::time::sleep(std::time::Duration::from_millis(ms)).await }
