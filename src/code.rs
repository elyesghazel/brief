//! Login and verification codes in mail ("Your code is 482 913"), for the notification and the
//! copy key. A code only counts in a mail that reads like a verification or sign-in mail, so
//! newsletters, promo codes and replies stay out. The rules come from mailctl's `find_code` and
//! the zunder mailcode plugin, tuned on real mail.

use regex::Regex;
use std::sync::LazyLock;

/// Wording only verification and login mail uses.
static STRONG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(verification|security|login|log-in|sign-?in|one-time|confirmation|access|auth\w*|bestätigungs|sicherheits|anmelde|einmal|zugangs|codice di|code de)\s*-?\s*(code|pin|link)|\b(otp|passcode|2fa|two-factor|zwei-faktor|magic link)\b|(one-time|single-use|temporary)\s+password|einmal-?passwort|verify (your|it's you|this|my)|confirm (your|it's you|sign)|bestätige|melde dich .{0,20}an|sign in to|log in to",
    )
    .unwrap()
});
/// "your code", "code is": enough unless it is a promo, tracking or booking code.
static WEAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(your|ihr|dein|votre)\s+code\b|\bcode\s*(is|ist|est|:)").unwrap());
static PROMO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(discount|promo|coupon|rabatt|gutschein|voucher|referral|invite|invitation|einladungs|gift|affiliate|tracking|sendungs|order|bestell|booking|buchungs|reservation|ticket|customer|kunden|postal|zip|product|produkt|qr|bar)\w*\s*-?\s*code").unwrap()
});
static REPLY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*(re|aw|fw|fwd|wg|sv)\s*:").unwrap());
static SUBJECT_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(\d{3}[ -]?\d{3}|\d{4,8})\b").unwrap());
/// A word that announces a code; the code follows on the same line.
static KEYWORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:code|pin|otp|passcode|verification|verify|bestätigung\w*|sicherheitscode|einmal\w*|codice|token|password|passwort)").unwrap());
/// What can be a code after a keyword: `123 456` or 4 to 10 letters and digits.
static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(\d{3}[ -]\d{3}|[A-Za-z0-9]{4,10})\b").unwrap());
/// A code alone on its line.
static LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*(\d{3}[ -]?\d{3}|[A-Z0-9]{4,8})\s*$").unwrap());
static SIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(\d{6})\b").unwrap());

/// A code has a digit and is not a year.
fn ok(c: &str) -> bool {
    let year = c.len() == 4 && (c.starts_with("19") || c.starts_with("20")) && c.chars().all(|d| d.is_ascii_digit());
    c.chars().any(|d| d.is_ascii_digit()) && !year
}

fn clean(c: &str) -> String {
    c.chars().filter(|ch| *ch != ' ' && *ch != '-').collect()
}

/// Whether the mail reads like a verification / login mail.
pub fn is_verification(subject: &str, text: &str) -> bool {
    if REPLY.is_match(subject) {
        return false;
    }
    let cut = text.char_indices().nth(1500).map_or(text.len(), |(i, _)| i);
    let head = format!("{subject}\n{}", &text[..cut]);
    STRONG.is_match(&head) || (WEAK.is_match(&head) && !PROMO.is_match(&head))
}

/// The first code within 60 characters after a keyword, on its line, with no other digit in
/// between (mailctl's KEYWORD_RE, whose look-ahead Rust's regex has no form for).
fn after_keyword(blob: &str) -> Option<String> {
    for k in KEYWORD.find_iter(blob) {
        let rest = &blob[k.end()..];
        let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
        for t in TOKEN.find_iter(line) {
            let gap = &line[..t.start()];
            if gap.chars().count() > 60 || gap.chars().any(|c| c.is_ascii_digit()) {
                break;
            }
            let word = t.as_str();
            if word.chars().any(|c| c.is_ascii_digit()) {
                if ok(word) {
                    return Some(clean(word));
                }
                break;
            }
        }
    }
    None
}

/// The code of a mail: keyword-anchored first, then one alone on its line, then a six-digit
/// number in the subject.
pub fn find(subject: &str, text: &str) -> Option<String> {
    for blob in [subject, text] {
        if let Some(c) = after_keyword(blob) {
            return Some(c);
        }
    }
    if let Some(c) = LINE.captures_iter(text).map(|m| m[1].to_owned()).find(|c| ok(c)) {
        return Some(clean(&c));
    }
    SIX.captures(subject).map(|m| m[1].to_owned())
}

/// The login code of a verification mail; None for any other mail. A number in a
/// verification-looking subject beats anything in the body (X, Ubisoft…).
pub fn of(subject: &str, text: &str) -> Option<String> {
    if !is_verification(subject, text) {
        return None;
    }
    let announced = STRONG.is_match(subject) || WEAK.is_match(subject);
    if announced && let Some(c) = SUBJECT_CODE.captures_iter(subject).map(|m| m[1].to_owned()).find(|c| ok(c)) {
        return Some(clean(&c));
    }
    find(subject, text)
}

/// The code of a parsed mail, from its text and, when that came from text/plain, its HTML too.
pub fn of_parsed(p: &crate::message::Parsed) -> Option<String> {
    let mut text = p.text.clone();
    if let (Some(h), false) = (&p.html, p.from_html) {
        text += "\n\n";
        text += &crate::message::html_to_text(h, 90);
    }
    of(&p.subject, &text)
}

#[cfg(test)]
mod tests {
    use super::of;

    #[test]
    fn finds_login_codes() {
        assert_eq!(of("Your verification code", "Hi,\n\nyour verification code is 482913.\nIt expires in 10 minutes.").as_deref(), Some("482913"));
        assert_eq!(of("482 913 is your X verification code", "").as_deref(), Some("482913"));
        assert_eq!(of("Sign in to GitHub", "Here is your code:\n\n  AB12CD\n\nThanks").as_deref(), Some("AB12CD"));
        assert_eq!(of("Dein Anmeldecode", "Dein Code lautet: 7731").as_deref(), Some("7731"));
        assert_eq!(of("Verify your email", "Use the code below\n123-456\n").as_deref(), Some("123456"));
        assert_eq!(of("Your one-time password", "Your one-time password is 905 112. Do not share it.").as_deref(), Some("905112"));
    }

    #[test]
    fn skips_promos_replies_and_newsletters() {
        assert_eq!(of("20% off this weekend", "Use promo code SAVE20 at checkout. Your code: SAVE20"), None);
        assert_eq!(of("Re: login code", "the code is 123456"), None);
        assert_eq!(of("Our December newsletter", "News from 2026, call 044 123 45 67"), None);
        assert_eq!(of("Your invoice 2026-118", "Invoice number 448812, total CHF 120"), None);
        assert_eq!(of("Your parcel is on its way", "Your tracking code: 99AB1234"), None);
        assert_eq!(of("Please confirm your order", "Order number: 448812\nThanks for shopping"), None);
        assert_eq!(of("Booking confirmed", "Your booking code is K7Q2P9, see you on Friday"), None);
    }

    #[test]
    fn a_year_is_no_code() {
        assert_eq!(of("Security code", "Your security code: 2026"), None);
    }
}
