//! Token estimates, and the fitting of an answer into its budget.

use serde_json::{json, Value};

/// The tokens a client is likely to pay for `text`, without a tokenizer. A run of letters costs one
/// per four characters, a run of digits or of ASCII symbols one per two, any other visible
/// character one, and whitespace nothing. It is an estimate that leans high: the tests keep it
/// between `o200k_base` and twice that.
pub fn estimate(text: &str) -> u64 {
    // Whitespace, letters, digits, ASCII symbols, everything else.
    let class_of = |ch: char| match ch {
        _ if ch.is_whitespace() => 0,
        _ if ch.is_ascii_alphabetic() => 1,
        _ if ch.is_ascii_digit() => 2,
        _ if ch.is_ascii() => 3,
        _ => 4,
    };
    let (mut total, mut class, mut run) = (0, 0, 0u64);
    for next in text.chars().map(class_of).chain([0]) {
        if next != class {
            if class != 0 {
                total += run.div_ceil([1, 4, 2, 2, 1][class]);
            }
            (class, run) = (next, 0);
        }
        run += 1;
    }
    total
}

/// The longest prefix of an answer that fits: `count` entries and the body that carries them.
#[derive(Debug)]
pub struct Fitted {
    pub count: usize,
    pub body: String,
}

/// Renders the first `count` entries with `render` and adds `cost`. The tokens in `cost` are the
/// estimate of the body that carries them, so the loop repeats until the number is stable.
fn settle(mut value: Value, budget: u64) -> (String, u64, bool) {
    let mut tokens = 0;
    let mut text = String::new();
    for _ in 0..8 {
        value["cost"] = json!({"tokens": tokens, "budget": budget, "basis": "estimate"});
        text = value.to_string();
        let estimated = estimate(&text);
        if estimated == tokens {
            return (text, tokens, true);
        }
        tokens = estimated;
    }
    (text, tokens, false)
}

/// The tokens a body needs, with its own cost object settled, for callers that must say how much
/// budget one more entry takes.
pub fn needed(value: Value, budget: u64) -> u64 {
    settle(value, budget).1
}

/// The longest prefix of `len` entries whose body fits `budget`. `render(count)` builds the body
/// for the first `count` entries, without `cost`. The search assumes that a longer prefix is never
/// smaller, which holds because every entry adds more tokens than a count digit can save.
/// When even the empty prefix does not fit, the error is the tokens it needs.
pub fn fit(len: usize, budget: u64, render: impl Fn(usize) -> Value) -> Result<Fitted, u64> {
    let attempt = |count: usize| -> Result<Fitted, u64> {
        let (body, tokens, stable) = settle(render(count), budget);
        if stable && tokens <= budget {
            Ok(Fitted { count, body })
        } else {
            Err(tokens)
        }
    };
    let needed = attempt(0)?;
    let (mut low, mut high) = (needed.count, len);
    let mut best = needed;
    while low < high {
        let middle = (low + high).div_ceil(2);
        match attempt(middle) {
            Ok(fitted) => {
                low = middle;
                best = fitted;
            }
            Err(_) => high = middle - 1,
        }
    }
    Ok(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_digits_and_symbols_have_their_own_rates() {
        assert_eq!(estimate(""), 0);
        assert_eq!(estimate("abcd"), 1);
        assert_eq!(estimate("abcde"), 2);
        assert_eq!(estimate("1234"), 2);
        assert_eq!(estimate("12345"), 3);
        assert_eq!(estimate("a{ b"), 3);
        assert_eq!(estimate("ab12"), 2);
        assert_eq!(estimate("\":\""), 2);
        assert_eq!(estimate("日本 語"), 3);
    }

    #[test]
    fn fit_takes_the_longest_prefix_and_reports_the_need() {
        let render = |count: usize| json!({"items": vec!["abcdefgh"; count]});
        let fitted = fit(50, 60, render).unwrap();
        assert!(fitted.count > 0 && fitted.count < 50);
        let body: Value = serde_json::from_str(&fitted.body).unwrap();
        assert_eq!(body["items"].as_array().unwrap().len(), fitted.count);
        assert!(estimate(&fitted.body) <= 60);
        assert!(fit(50, 1, render).unwrap_err() > 1);
    }
}
