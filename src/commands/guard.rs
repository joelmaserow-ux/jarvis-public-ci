//! Safety guard, ported from the Python build (app/guard.py). Runs before every instant action.
//!
//! 1. Any action while the front window looks like a payment / checkout / banking page: halt.
//! 2. Typing while the front window looks like a sign-in page: refused.
//! 3. Typing something that looks like a card number: refused.

use std::sync::LazyLock;

use regex::Regex;

use super::FastAction;

static PAYMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(checkout|check out|payment|payments|pay now|pay with|billing|credit card|debit card|",
        r"card details|paypal|stripe|afterpay|zip ?pay|klarna|apple pay|google pay|bpay|netbank|",
        r"commbank|westpac|anz internet|nab (internet|connect)|internet banking|online banking|",
        r"place order|buy now|purchase|bank transfer|direct debit)\b"
    ))
    .unwrap()
});

static SIGN_IN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(sign ?in|log ?in|login|logon|password|passcode|2fa|two-factor|verification code|",
        r"one-time code|authenticat\w*|credentials|windows security)\b"
    ))
    .unwrap()
});

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    /// Skip this action and tell Claude / the user why.
    Refuse(String),
    /// Stop the whole run.
    Halt(String),
}

fn luhn(digits: &[u32]) -> bool {
    let mut total = 0;
    let mut alt = false;
    for &d in digits.iter().rev() {
        let mut n = d;
        if alt {
            n *= 2;
            if n > 9 {
                n -= 9;
            }
        }
        total += n;
        alt = !alt;
    }
    total % 10 == 0
}

/// True when `text` contains a run of 13 to 19 digits (spaces and dashes allowed) that passes Luhn.
pub fn looks_like_card(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let mut digits = Vec::new();
        let mut j = i;
        while j < chars.len() {
            let c = chars[j];
            if let Some(d) = c.to_digit(10).filter(|_| c.is_ascii_digit()) {
                digits.push(d);
                j += 1;
            } else if (c == ' ' || c == '-') && j + 1 < chars.len() && chars[j + 1].is_ascii_digit() {
                j += 1;
            } else {
                break;
            }
        }
        if (13..=19).contains(&digits.len()) && luhn(&digits) {
            return true;
        }
        i = j.max(i + 1);
    }
    false
}

pub fn check(action: &FastAction, title: &str) -> Verdict {
    if PAYMENT.is_match(title) {
        return Verdict::Halt(format!(
            "the window in front looks like a payment page ({:?}); Jarvis never acts on payment pages",
            title.chars().take(60).collect::<String>()
        ));
    }
    if let FastAction::Type(text) = action {
        if SIGN_IN.is_match(title) {
            return Verdict::Refuse(format!(
                "the window in front looks like a sign-in page ({:?}); Jarvis never types on sign-in pages",
                title.chars().take(60).collect::<String>()
            ));
        }
        if looks_like_card(text) {
            return Verdict::Refuse("that text looks like a card number; Jarvis never types card numbers".into());
        }
    }
    Verdict::Ok
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> FastAction {
        FastAction::Key { keys: "ctrl+w".into(), repeat: 1 }
    }

    #[test]
    fn payment_page_halts_everything() {
        assert!(matches!(check(&key(), "Checkout - Amazon"), Verdict::Halt(_)));
        assert_eq!(check(&key(), "Untitled - Notepad"), Verdict::Ok);
    }

    #[test]
    fn sign_in_pages_refuse_typing_only() {
        let t = FastAction::Type("hello".into());
        assert!(matches!(check(&t, "Sign in to your account"), Verdict::Refuse(_)));
        assert_eq!(check(&key(), "Sign in to your account"), Verdict::Ok);
    }

    #[test]
    fn card_numbers_are_refused() {
        assert!(looks_like_card("my card is 4242 4242 4242 4242 thanks"));
        assert!(looks_like_card("4242-4242-4242-4242"));
        assert!(!looks_like_card("call 0412 345 678"));
        assert!(!looks_like_card("1234 5678 9012 3456"));
        let t = FastAction::Type("4242424242424242".into());
        assert!(matches!(check(&t, "Notepad"), Verdict::Refuse(_)));
    }
}
