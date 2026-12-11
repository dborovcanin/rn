//! The calculator: arithmetic, units, bases, percentages and data sizes with
//! `fend-core`, and temperatures with a parser of its own, since fend reads
//! `25c` as 25 times the speed of light and a lone `k` as kilo. Offline:
//! currencies come later, with rates fetched in the background.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// A pathological query (`2^100000000`) is given up on after this long.
const DEADLINE: Duration = Duration::from_millis(100);
/// fend checks for an interrupt only now and then (`d3311%` overran by
/// 70 ms, by seconds in a debug build), so it runs on a thread of its own
/// and is waited for this much past the deadline at most; a late answer is
/// dropped.
const GRACE: Duration = Duration::from_millis(20);
/// Evaluations still running, late or not: past this many, new ones are
/// skipped rather than piling up threads.
const MAX_RUNNING: usize = 2;
/// fend recurses on nesting; the main thread's stack, not a thread's 2 MB.
const STACK: usize = 8 << 20;

static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// One result row.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    /// Shown: `152.4 cm`, `≈ 1.4142135624`, `77 °F`.
    pub title: String,
    /// What it is: `5 ft to cm`, `Temperature`.
    pub subtitle: String,
    /// What was calculated, as typed or tidied: `5 ft to cm`, `25 °C`.
    pub expression: String,
    /// Copied by Return: the result without "approx.".
    pub copy: String,
    /// Copied by Ctrl+Return: `query = result`, or the bare number for a
    /// temperature.
    pub copy_alt: String,
    /// Not a result: below absolute zero. Shown, never copied.
    pub error: bool,
}

/// The answers to `query`: temperatures when it reads as one, otherwise
/// fend's result. `eager` (the calculator's own view) evaluates anything; in
/// root only what looks like a calculation, so words and plain numbers do
/// not turn into rows.
pub fn answers(query: &str, eager: bool) -> Vec<Answer> {
    let query = query.trim();
    if query.is_empty() {
        return Vec::new();
    }
    if let Some(answers) = temperature(query) {
        return answers;
    }
    if !eager && !looks_like_math(query) {
        return Vec::new();
    }
    evaluate(query, DEADLINE).into_iter().collect()
}

/// fend's result for `query`, given up on after `deadline`; `None` for
/// errors, for results that only repeat the query, and for dice
/// distributions (`d6`).
pub fn evaluate(query: &str, deadline: Duration) -> Option<Answer> {
    let text = evaluate_on_thread(query, deadline)?;
    let text = text.trim();
    if text.is_empty() || text.starts_with('{') || squash(text) == squash(query) {
        return None;
    }
    let (exact, value) = match text.strip_prefix("approx. ") {
        Some(value) => (false, value),
        None => (true, text),
    };
    Some(Answer {
        title: if exact {
            value.into()
        } else {
            format!("≈ {value}")
        },
        subtitle: query.into(),
        expression: query.trim().into(),
        copy: value.into(),
        copy_alt: format!("{query} = {value}"),
        error: false,
    })
}

/// fend's main result, from a thread of its own: a panic in fend, or a
/// query it does not stop on time, costs a row and never the caller.
fn evaluate_on_thread(query: &str, deadline: Duration) -> Option<String> {
    if RUNNING.fetch_add(1, Ordering::AcqRel) >= MAX_RUNNING {
        RUNNING.fetch_sub(1, Ordering::AcqRel);
        return None;
    }
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    let owned = query.to_string();
    let started = std::thread::Builder::new()
        .name("rn-calc".into())
        .stack_size(STACK)
        .spawn(move || {
            // Counted down however the evaluation ends, panics included.
            struct Done;
            impl Drop for Done {
                fn drop(&mut self) {
                    RUNNING.fetch_sub(1, Ordering::AcqRel);
                }
            }
            let _done = Done;
            let mut context = fend_core::Context::new();
            let stop = Stop(Instant::now() + deadline);
            let result = fend_core::evaluate_with_interrupt(&owned, &mut context, &stop)
                .map(|r| r.get_main_result().to_string());
            let _ = send.send(result.ok());
        });
    if started.is_err() {
        RUNNING.fetch_sub(1, Ordering::AcqRel);
        return None;
    }
    receive.recv_timeout(deadline + GRACE).ok().flatten()
}

struct Stop(Instant);

impl fend_core::Interrupt for Stop {
    fn should_interrupt(&self) -> bool {
        Instant::now() >= self.0
    }
}

/// `query` without spaces, lower case: `5 Ft` and `5ft` are the same.
fn squash(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

const FUNCTIONS: &[&str] = &[
    "sqrt", "cbrt", "sin", "cos", "tan", "asin", "acos", "atan", "sinh", "cosh", "tanh", "ln",
    "log", "log2", "log10", "exp", "abs", "floor", "ceil", "round",
];

/// A digit and something to compute: an operator, a conversion (`to`, `in`,
/// `as`, `of`), a function, or a `0x`, `0b`, `0o` literal.
fn looks_like_math(query: &str) -> bool {
    if !query.bytes().any(|b| b.is_ascii_digit()) {
        return false;
    }
    let lower = query.to_lowercase();
    lower.contains(['+', '-', '*', '/', '^', '%', '!', '(', '×', '÷'])
        || lower
            .split_whitespace()
            .any(|w| matches!(w, "to" | "in" | "as" | "of") || FUNCTIONS.contains(&w))
        || ["0x", "0b", "0o"].iter().any(|p| lower.starts_with(p))
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Scale {
    Celsius,
    Fahrenheit,
    Kelvin,
}

impl Scale {
    fn parse(word: &str) -> Option<Scale> {
        let word = word.trim().trim_start_matches('°').to_lowercase();
        match word.as_str() {
            "c" | "celsius" => Some(Scale::Celsius),
            "f" | "fahrenheit" => Some(Scale::Fahrenheit),
            "k" | "kelvin" => Some(Scale::Kelvin),
            _ => None,
        }
    }

    fn symbol(self) -> &'static str {
        match self {
            Scale::Celsius => "°C",
            Scale::Fahrenheit => "°F",
            Scale::Kelvin => "K",
        }
    }

    fn to_kelvin(self, value: f64) -> f64 {
        match self {
            Scale::Celsius => value + 273.15,
            Scale::Fahrenheit => (value - 32.0) * 5.0 / 9.0 + 273.15,
            Scale::Kelvin => value,
        }
    }

    fn of_kelvin(self, kelvin: f64) -> f64 {
        match self {
            Scale::Celsius => kelvin - 273.15,
            Scale::Fahrenheit => (kelvin - 273.15) * 9.0 / 5.0 + 32.0,
            Scale::Kelvin => kelvin,
        }
    }
}

/// `25c`, `25 °C`, `-4.5 fahrenheit`, `300 k`, optionally `to` or `in` and a
/// target: one row per other scale, or one for the target. `None` when the
/// query is not a temperature.
fn temperature(query: &str) -> Option<Vec<Answer>> {
    let lower = query.to_lowercase();
    let (from, target) = match lower
        .split_once(" to ")
        .or_else(|| lower.split_once(" in "))
    {
        Some((from, to)) => (from.trim(), Some(Scale::parse(to)?)),
        None => (lower.trim(), None),
    };
    let split = from
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+')))
        .filter(|&i| i > 0)?;
    let (number, unit) = from.split_at(split);
    let value: f64 = number.parse().ok()?;
    let scale = Scale::parse(unit)?;
    if !value.is_finite() {
        return None;
    }
    let kelvin = scale.to_kelvin(value);
    if kelvin < 0.0 {
        return Some(vec![Answer {
            title: "Below absolute zero".into(),
            subtitle: format!("{} {}", round(value), scale.symbol()),
            expression: format!("{} {}", round(value), scale.symbol()),
            copy: String::new(),
            copy_alt: String::new(),
            error: true,
        }]);
    }
    let targets: Vec<Scale> = match target {
        Some(target) => vec![target],
        None => [Scale::Celsius, Scale::Fahrenheit, Scale::Kelvin]
            .into_iter()
            .filter(|&s| s != scale)
            .collect(),
    };
    Some(
        targets
            .into_iter()
            .map(|to| {
                let number = round(to.of_kelvin(kelvin));
                Answer {
                    title: format!("{number} {}", to.symbol()),
                    subtitle: format!("{} {} · Temperature", round(value), scale.symbol()),
                    expression: format!("{} {}", round(value), scale.symbol()),
                    copy: format!("{number} {}", to.symbol()),
                    copy_alt: number,
                    error: false,
                }
            })
            .collect(),
    )
}

/// Two decimals at most, trailing zeros dropped: `77`, `298.15`, `-4.5`.
fn round(value: f64) -> String {
    let text = format!("{value:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".into()
    } else {
        text.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Held by every test that evaluates: a late evaluation from one test
    /// would otherwise use up the others' threads.
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn titles(query: &str, eager: bool) -> Vec<String> {
        answers(query, eager).into_iter().map(|a| a.title).collect()
    }

    #[test]
    fn computes_converts_and_copies_without_approx() {
        let _serial = serial();
        assert_eq!(titles("2+2", false), ["4"]);
        assert_eq!(titles("5 ft to cm", false), ["152.4 cm"]);
        assert_eq!(titles("0xff to binary", false), ["11111111"]);
        assert_eq!(titles("20% of 150", false), ["30"]);
        let root = &answers("sqrt 2", false)[0];
        assert_eq!(root.title, "≈ 1.4142135624");
        assert_eq!(root.copy, "1.4142135624");
        assert_eq!(root.copy_alt, "sqrt 2 = 1.4142135624");
    }

    #[test]
    fn root_ignores_words_numbers_and_echoes() {
        let _serial = serial();
        for query in [
            "fire",
            "a",
            "day",
            "5",
            "5 ft",
            "report 2025",
            "mp3",
            "5 +",
            "2025",
        ] {
            assert!(titles(query, false).is_empty(), "{query}");
        }
        // The calculator's own view evaluates words too.
        assert_eq!(titles("pi", true), ["≈ 3.1415926536"]);
    }

    #[test]
    fn temperatures_convert_both_ways() {
        let _serial = serial();
        assert_eq!(titles("25c", false), ["77 °F", "298.15 K"]);
        assert_eq!(titles("25 °C", false), ["77 °F", "298.15 K"]);
        assert_eq!(titles("-40 f to c", false), ["-40 °C"]);
        assert_eq!(titles("300 K in celsius", false), ["26.85 °C"]);
        assert_eq!(titles("77 fahrenheit", false), ["25 °C", "298.15 K"]);
        let answer = &answers("25c to f", false)[0];
        assert_eq!(
            (answer.copy.as_str(), answer.copy_alt.as_str()),
            ("77 °F", "77")
        );
        let cold = &answers("-300c", false)[0];
        assert!(cold.error && cold.copy.is_empty());
        // Not temperatures: fall through to fend, or to nothing.
        assert!(temperature("25 cm").is_none());
        assert!(temperature("c").is_none());
        assert!(temperature("25c to m").is_none());
    }

    #[test]
    fn a_pathological_query_is_given_up_on_time() {
        let _serial = serial();
        for query in ["2^100000000", "d3311%", "d33111%"] {
            let start = Instant::now();
            assert!(
                evaluate(query, Duration::from_millis(20)).is_none(),
                "{query}"
            );
            assert!(
                start.elapsed() < Duration::from_millis(100),
                "{query}: {:?}",
                start.elapsed()
            );
            // The late evaluation ends on its own; wait, for the next test.
            while RUNNING.load(Ordering::Acquire) > 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    #[test]
    fn dice_are_not_answers() {
        let _serial = serial();
        assert!(titles("d6", true).is_empty());
        assert!(titles("2d6", true).is_empty());
    }

    #[test]
    fn rounding_drops_trailing_zeros() {
        assert_eq!(round(77.0), "77");
        assert_eq!(round(298.15), "298.15");
        assert_eq!(round(-0.001), "0");
        assert_eq!(round(26.850000001), "26.85");
    }
}
