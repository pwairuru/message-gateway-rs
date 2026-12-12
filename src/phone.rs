//! Phone normalization, mirroring `app/core/phone.py`.
//!
//! Java-compat note: RouteMobile/generic-multipart strip '+' and whitespace/brackets/dashes,
//! rewrite leading 0 / 9-digit to 254 prefix. TextSMS keeps leading '+' (matches
//! original Java behavior) but otherwise same rules.

pub fn normalize_phone(destination: &str, keep_plus: bool) -> String {
    let mut cleaned: String = destination
        .chars()
        .filter(|c| {
            if keep_plus {
                !matches!(*c, ' ' | '(' | ')' | '-')
            } else {
                !matches!(*c, '+' | ' ' | '(' | ')' | '-')
            }
        })
        .collect();
    cleaned = cleaned.trim().to_string();

    let bare = if keep_plus && cleaned.starts_with('+') {
        cleaned[1..].to_string()
    } else {
        // Non-keep_plus path already stripped '+'; a stray leading '+' can
        // only appear in the keep_plus path without the prefix.
        cleaned.strip_prefix('+').unwrap_or(&cleaned).to_string()
    };

    let mut bare = bare;
    if bare.starts_with('0') {
        bare = format!("254{}", &bare[1..]);
    }
    if bare.len() == 9 && bare.chars().all(|c| c.is_ascii_digit()) {
        bare = format!("254{bare}");
    }
    if keep_plus && cleaned.starts_with('+') {
        format!("+{bare}")
    } else {
        bare
    }
}

/// Lenient E.164-ish check: digits with optional leading '+', spaces, '()', '-'.
///
/// Rejects empty / >32 chars / letters. Does not reject short local formats
/// (providers normalize them to 254...).
pub fn is_valid_phone(value: &str) -> bool {
    if value.is_empty() || value.len() > 32 {
        return false;
    }
    if !value
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '(' | ')' | '-'))
    {
        return false;
    }
    let digits = value.chars().filter(|c| c.is_ascii_digit()).count();
    (7..=15).contains(&digits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validity() {
        assert!(is_valid_phone("+254722000000"));
        assert!(is_valid_phone("0722 000 000"));
        assert!(!is_valid_phone("abc"));
        assert!(!is_valid_phone("123"));
    }

    #[test]
    fn normalization() {
        assert_eq!(normalize_phone("0722000000", false), "254722000000");
        assert_eq!(normalize_phone("+254722000000", true), "+254722000000");
    }
}
