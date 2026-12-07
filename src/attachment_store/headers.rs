//! Outgoing header encoding: RFC 2047 encoded-words, RFC 2231 parameters,
//! RFC 5322 dates and line folding.

use crate::model::address::{Mailbox, parse_address_list, quote_phrase};

const ENCODED_WORD_PREFIX: &str = "=?UTF-8?B?";
const ENCODED_WORD_SUFFIX: &str = "?=";
// 39 input bytes give 52 Base64 characters, so an encoded-word after a
// header name still fits within 78 characters.
const ENCODED_WORD_INPUT_BYTES: usize = 39;
const FOLD_COLUMN: usize = 76;

fn needs_encoding(value: &str) -> bool {
    !value.is_ascii() || value.contains("=?")
}

// `value` as space-separated UTF-8 Base64 encoded-words, each split on a
// character boundary.
pub(super) fn encoded_words(value: &str) -> String {
    let mut words = Vec::new();
    let mut chunk = String::new();
    for character in value.chars() {
        if chunk.len() + character.len_utf8() > ENCODED_WORD_INPUT_BYTES {
            words.push(encoded_word(&chunk));
            chunk.clear();
        }
        chunk.push(character);
    }
    if !chunk.is_empty() || words.is_empty() {
        words.push(encoded_word(&chunk));
    }
    words.join(" ")
}

fn encoded_word(chunk: &str) -> String {
    format!(
        "{ENCODED_WORD_PREFIX}{}{ENCODED_WORD_SUFFIX}",
        super::base64(chunk.as_bytes())
    )
}

// An unstructured header value such as `Subject`.
pub(super) fn unstructured(value: &str) -> String {
    let value = super::clean_header(value);
    if needs_encoding(&value) {
        encoded_words(&value)
    } else {
        value
    }
}

fn phrase(name: &str) -> String {
    let name = super::clean_header(name);
    let name = name.trim();
    if needs_encoding(name) {
        encoded_words(name)
    } else {
        quote_phrase(name)
    }
}

pub(super) fn mailbox(entry: &Mailbox) -> String {
    let email = super::clean_header(&entry.email);
    let email = email.trim();
    if entry.name.trim().is_empty() {
        email.to_owned()
    } else {
        format!("{} <{email}>", phrase(&entry.name))
    }
}

pub(super) fn address_list(raw: &str) -> String {
    parse_address_list(raw)
        .iter()
        .map(mailbox)
        .collect::<Vec<_>>()
        .join(", ")
}

// One header field, folded at existing spaces so no line exceeds the
// recommended length where a space allows it.
pub(super) fn field(name: &str, value: &str) -> String {
    let mut out = String::with_capacity(name.len() + value.len() + 8);
    out.push_str(name);
    out.push(':');
    let mut column = out.len();
    for (index, word) in value.split(' ').enumerate() {
        if index > 0 || !word.is_empty() {
            if index > 0 && column + 1 + word.len() > FOLD_COLUMN && column > name.len() + 1 {
                out.push_str("\r\n");
                column = 0;
            }
            out.push(' ');
            column += 1;
        }
        out.push_str(word);
        column += word.len();
    }
    out.push_str("\r\n");
    out
}

const RFC2231_SEGMENT_BYTES: usize = 48;

fn attribute_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
        )
}

// `; name="..."` for an ASCII value, otherwise RFC 2231 `name*` (with
// continuations for long values) followed by an RFC 2047 quoted fallback
// for clients that read only the plain parameter.
pub(super) fn filename_parameters(parameter: &str, value: &str) -> String {
    if !needs_encoding(value) {
        return format!("; {parameter}=\"{value}\"");
    }
    let mut segments = Vec::new();
    let mut segment = String::new();
    for character in value.chars() {
        let mut encoded = String::new();
        let mut bytes = [0_u8; 4];
        for byte in character.encode_utf8(&mut bytes).bytes() {
            if attribute_char(byte) {
                encoded.push(char::from(byte));
            } else {
                encoded.push_str(&format!("%{byte:02X}"));
            }
        }
        if !segment.is_empty() && segment.len() + encoded.len() > RFC2231_SEGMENT_BYTES {
            segments.push(std::mem::take(&mut segment));
        }
        segment.push_str(&encoded);
    }
    segments.push(segment);
    let mut out = String::new();
    if segments.len() == 1 {
        out.push_str(&format!(";\r\n {parameter}*=UTF-8''{}", segments[0]));
    } else {
        for (index, segment) in segments.iter().enumerate() {
            let charset = if index == 0 { "UTF-8''" } else { "" };
            out.push_str(&format!(";\r\n {parameter}*{index}*={charset}{segment}"));
        }
    }
    out.push_str(&format!(
        ";\r\n {parameter}=\"{}\"",
        encoded_words(value).replace(' ', "\r\n ")
    ));
    out
}

const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

// Days since 1970-01-01 for a proleptic Gregorian date.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = i64::from(month);
    let day_of_year =
        (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

// An RFC 5322 `Date` value for `epoch_seconds`, written in local civil time
// with the offset between that civil time and UTC.
pub(super) fn date_value(
    epoch_seconds: i64,
    local: enzui_iced_core::local_time::LocalCivilTime,
) -> Option<String> {
    let local_days = days_from_civil(
        i64::from(local.date.year()),
        local.date.month(),
        local.date.day(),
    );
    let local_minutes = local_days * 1440 + i64::from(local.minute);
    let offset_minutes = local_minutes - epoch_seconds.div_euclid(60);
    if offset_minutes.abs() >= 24 * 60 {
        return None;
    }
    let weekday = WEEKDAYS[usize::try_from(local_days.rem_euclid(7)).ok()?];
    let month = MONTHS.get(usize::try_from(local.date.month()).ok()?.checked_sub(1)?)?;
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    Some(format!(
        "{weekday}, {} {month} {} {:02}:{:02}:{:02} {sign}{:02}{:02}",
        local.date.day(),
        local.date.year(),
        local.minute / 60,
        local.minute % 60,
        epoch_seconds.rem_euclid(60),
        offset_minutes.abs() / 60,
        offset_minutes.abs() % 60,
    ))
}

pub(super) fn current_date_value() -> Option<String> {
    let now = std::time::SystemTime::now();
    let epoch_seconds =
        i64::try_from(now.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs()).ok()?;
    let local = enzui_iced_core::local_time::local_civil_time_at(now).ok()?;
    date_value(epoch_seconds, local)
}

#[cfg(test)]
mod tests {
    use super::*;
    use enzui_iced_core::civil_date::Date;
    use enzui_iced_core::local_time::LocalCivilTime;

    fn decode_words(value: &str) -> String {
        crate::model::header_text::decode_header_text(value)
    }

    #[test]
    fn non_ascii_subjects_and_names_become_ascii_encoded_words() {
        let subject = unstructured("Résumé — 東京");
        assert!(subject.is_ascii(), "{subject}");
        assert_eq!(decode_words(&subject), "Résumé — 東京");
        let long = "Ünïcödé ".repeat(20);
        let words = unstructured(long.trim());
        assert!(words.split(' ').all(|word| word.len() <= 75));
        assert_eq!(decode_words(&words), long.trim());
        assert_eq!(unstructured("Plain subject"), "Plain subject");
        assert!(unstructured("a =?x?= b").starts_with("=?UTF-8?B?"));

        let from = mailbox(&Mailbox {
            name: "Jöhn Dœ".to_owned(),
            email: "sender@example.invalid".to_owned(),
        });
        assert!(from.is_ascii());
        assert!(from.ends_with(" <sender@example.invalid>"));
        assert_eq!(
            address_list("\"Doe, Jane\" <jane@example.invalid>, b@example.invalid"),
            "\"Doe, Jane\" <jane@example.invalid>, b@example.invalid"
        );
    }

    #[test]
    fn folded_fields_stay_short_and_unfold_losslessly() {
        let value = encoded_words(&"東京".repeat(40));
        let folded = field("Subject", &value);
        for line in folded.trim_end_matches("\r\n").split("\r\n") {
            assert!(line.len() <= 78, "{line}");
        }
        let unfolded = folded.trim_end_matches("\r\n").replace("\r\n", "");
        assert_eq!(unfolded, format!("Subject: {value}"));
    }

    #[test]
    fn filenames_use_rfc2231_with_an_encoded_word_fallback() {
        assert_eq!(
            filename_parameters("filename", "plain.txt"),
            "; filename=\"plain.txt\""
        );
        let params = filename_parameters("filename", "résumé 東京.txt");
        assert!(params.is_ascii());
        assert!(params.contains("filename*=UTF-8''r%C3%A9sum%C3%A9%20%E6%9D%B1%E4%BA%AC.txt"));
        assert!(params.contains("filename=\"=?UTF-8?B?"));
        let long = filename_parameters("filename", &format!("{}.pdf", "ü".repeat(40)));
        assert!(long.contains("filename*0*=UTF-8''"));
        assert!(long.contains("filename*1*="));
        for line in long.split("\r\n") {
            assert!(line.len() <= 78, "{line}");
        }
    }

    #[test]
    fn dates_carry_local_time_and_offset() {
        let local = |year, month, day, minute| LocalCivilTime {
            date: Date::new(year, month, day).unwrap(),
            minute,
        };
        // 2026-12-06T13:05:09Z.
        let instant = 1_796_562_309;
        assert_eq!(
            date_value(instant, local(2026, 12, 6, 13 * 60 + 5)).as_deref(),
            Some("Sun, 6 Dec 2026 13:05:09 +0000")
        );
        assert_eq!(
            date_value(instant, local(2026, 12, 6, 14 * 60 + 5)).as_deref(),
            Some("Sun, 6 Dec 2026 14:05:09 +0100")
        );
        assert_eq!(
            date_value(instant, local(2026, 12, 6, 7 * 60 + 35)).as_deref(),
            Some("Sun, 6 Dec 2026 07:35:09 -0530")
        );
        assert_eq!(
            date_value(instant, local(2026, 12, 7, 0)).as_deref(),
            Some("Mon, 7 Dec 2026 00:00:09 +1055")
        );
        assert!(current_date_value().is_some());
    }
}
