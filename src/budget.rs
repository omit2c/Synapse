//! Token estimates, and the fitting of an answer into its budget.

use serde_json::{json, Value};

/// The tokens a client is likely to pay for `text`, without a tokenizer. Letters cost one per four
/// characters of a run, digits one per two, every other visible character one, and whitespace
/// nothing. It is an estimate: the tests keep it between `o200k_base` and twice that.
pub fn estimate(text: &str) -> u64 {
    let mut total = 0;
    let (mut letters, mut digits) = (0u64, 0u64);
    for ch in text.chars() {
        if ch.is_ascii_alphabetic() {
            total += digits.div_ceil(2);
            digits = 0;
            letters += 1;
        } else if ch.is_ascii_digit() {
            total += letters.div_ceil(4);
            letters = 0;
            digits += 1;
        } else {
            total += letters.div_ceil(4) + digits.div_ceil(2);
            letters = 0;
            digits = 0;
            if !ch.is_whitespace() {
                total += 1;
            }
        }
    }
    total + letters.div_ceil(4) + digits.div_ceil(2)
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
