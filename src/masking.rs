//! Secret masking for request logs, mirroring `mask_sensitive` in
//! `app/main.py`.
//!
//! Masks these query params (case-insensitive): apikey, password, api_key,
//! secret, token, auth_token, access_token, partnerid, partnerID, messageID,
//! username, server, domain — plus `://user:password@` credentials in URLs.

const SENSITIVE_PARAMS: &[&str] = &[
    "apikey",
    "password",
    "api_key",
    "secret",
    "token",
    "auth_token",
    "access_token",
    "partnerid",
    "messageid",
    "username",
    "server",
    "domain",
];

fn is_sensitive(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SENSITIVE_PARAMS.contains(&lower.as_str())
}

fn mask_query(query: &str) -> String {
    query
        .split('&')
        .map(|pair| match pair.find('=') {
            Some(i) => {
                let (k, v) = pair.split_at(i);
                if is_sensitive(k) {
                    format!("{k}=***")
                } else {
                    format!("{k}{v}")
                }
            }
            None => {
                if is_sensitive(pair) {
                    format!("{pair}=***")
                } else {
                    pair.to_string()
                }
            }
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn mask_userinfo(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_string();
    };
    let after_scheme = scheme_end + 3;
    let rest = &url[after_scheme..];
    // Only mask up to the first '/', '?', or '#' (authority section).
    let auth_end = rest
        .find(|c| c == '/' || c == '?' || c == '#')
        .map(|i| after_scheme + i)
        .unwrap_or(url.len());
    let authority = &url[after_scheme..auth_end];
    if let Some(at) = authority.find('@') {
        let userinfo = &authority[..at];
        if let Some(colon) = userinfo.find(':') {
            let user = &userinfo[..colon];
            let masked = format!("{user}:***@{}", &authority[at + 1..]);
            return format!("{}{}{}", &url[..after_scheme], masked, &url[auth_end..]);
        }
    }
    url.to_string()
}

pub fn mask_sensitive(url: &str) -> String {
    let masked = mask_userinfo(url);
    match masked.find('?') {
        Some(q) => format!("{}?{}", &masked[..q], mask_query(&masked[q + 1..])),
        None => masked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_query_params_case_insensitive() {
        let u = "http://x/sms?apikey=abc&messageID=1&foo=bar";
        assert_eq!(mask_sensitive(u), "http://x/sms?apikey=***&messageID=***&foo=bar");
    }

    #[test]
    fn masks_db_credentials() {
        let u = "postgresql://user:s3cret@localhost:5432/db";
        assert_eq!(mask_sensitive(u), "postgresql://user:***@localhost:5432/db");
    }
}
