//! Leaving a mailing list: the RFC 8058 one-click POST and `mailto:` routes.

use std::time::Duration;

// The body RFC 8058 requires of a one-click unsubscribe request.
const ONE_CLICK_BODY: &[u8] = b"List-Unsubscribe=One-Click";
const ONE_CLICK_TIMEOUT: Duration = Duration::from_secs(20);

pub(crate) fn one_click(url: &str) -> Result<(), String> {
    let mut easy = super::public_https::request(url, ONE_CLICK_TIMEOUT)
        .ok_or_else(|| "The list did not offer a reachable public HTTPS link.".to_owned())?;
    let failed = |_| "The list could not be reached.".to_owned();
    easy.post(true).map_err(failed)?;
    easy.post_fields_copy(ONE_CLICK_BODY).map_err(failed)?;
    let mut headers = curl::easy::List::new();
    headers
        .append("Content-Type: application/x-www-form-urlencoded")
        .map_err(failed)?;
    easy.http_headers(headers).map_err(failed)?;
    easy.write_function(|data| Ok(data.len())).map_err(failed)?;
    easy.perform().map_err(failed)?;
    match easy.response_code().map_err(failed)? {
        200..=299 => Ok(()),
        code => Err(format!("The list answered with status {code}.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_click_requires_a_public_https_destination_without_url_credentials() {
        for destination in [
            "http://list.example/u",
            "https://127.0.0.1/u",
            "https://[::1]/u",
            "https://user@list.example/u",
        ] {
            assert!(one_click(destination).is_err());
        }
    }
}
