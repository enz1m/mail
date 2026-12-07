//! RFC 5322 address lists: quoted display names, comments, groups and
//! angle addresses.

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Mailbox {
    pub(crate) name: String,
    pub(crate) email: String,
}

impl Mailbox {
    // The mailbox as one address-list entry, quoting the display name when
    // it contains characters that would otherwise split or re-parse it.
    pub(crate) fn display(&self) -> String {
        if self.name.trim().is_empty() {
            self.email.clone()
        } else {
            format!("{} <{}>", quote_phrase(self.name.trim()), self.email)
        }
    }
}

const SPECIALS: &[char] = &[
    '(', ')', '<', '>', '[', ']', ':', ';', '@', '\\', ',', '.', '"',
];

// A display name as an RFC 5322 phrase: unchanged when it is a run of atoms,
// otherwise a quoted-string.
pub(crate) fn quote_phrase(name: &str) -> String {
    if !name.is_empty()
        && !name.contains(SPECIALS)
        && !name.chars().any(char::is_control)
        && !name.contains("  ")
    {
        return name.to_owned();
    }
    let mut out = String::with_capacity(name.len() + 2);
    out.push('"');
    for character in name.chars() {
        match character {
            '"' | '\\' => {
                out.push('\\');
                out.push(character);
            }
            other if other.is_control() => out.push(' '),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

// Splits an address list at top-level commas and expands groups, returning
// each mailbox's trimmed source text.
//
// Commas inside quoted strings, comments and angle brackets do not split; a
// group's display name and its terminating `;` are dropped.
pub(crate) fn split_mailbox_text(input: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut escaped = false;
    let mut comment_depth = 0_u32;
    let mut angle = false;
    let mut flush = |current: &mut String| {
        let part = current.trim();
        if !part.is_empty() {
            parts.push(part.to_owned());
        }
        current.clear();
    };
    for character in input.chars() {
        if escaped {
            current.push(character);
            escaped = false;
            continue;
        }
        if quoted {
            match character {
                '\\' => escaped = true,
                '"' => quoted = false,
                _ => {}
            }
            current.push(character);
            continue;
        }
        if comment_depth > 0 {
            match character {
                '\\' => escaped = true,
                '(' => comment_depth += 1,
                ')' => comment_depth -= 1,
                _ => {}
            }
            current.push(character);
            continue;
        }
        match character {
            '"' => {
                quoted = true;
                current.push(character);
            }
            '(' => {
                comment_depth = 1;
                current.push(character);
            }
            '<' => {
                angle = true;
                current.push(character);
            }
            '>' if angle => {
                angle = false;
                current.push(character);
            }
            ',' | ';' if !angle => flush(&mut current),
            ':' if !angle => current.clear(),
            _ => current.push(character),
        }
    }
    flush(&mut current);
    parts
}

// Parses one mailbox. `None` when the text holds no address.
pub(crate) fn parse_mailbox(text: &str) -> Option<Mailbox> {
    let mut phrase = String::new();
    let mut comments = Vec::new();
    let mut angle_addr: Option<String> = None;
    let mut chars = text.trim().chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '"' => {
                let mut escaped = false;
                for inner in chars.by_ref() {
                    if escaped {
                        phrase.push(inner);
                        escaped = false;
                    } else if inner == '\\' {
                        escaped = true;
                    } else if inner == '"' {
                        break;
                    } else {
                        phrase.push(inner);
                    }
                }
            }
            '(' => {
                let mut depth = 1_u32;
                let mut comment = String::new();
                let mut escaped = false;
                for inner in chars.by_ref() {
                    if escaped {
                        comment.push(inner);
                        escaped = false;
                        continue;
                    }
                    match inner {
                        '\\' => escaped = true,
                        '(' => {
                            depth += 1;
                            comment.push(inner);
                        }
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                            comment.push(inner);
                        }
                        other => comment.push(other),
                    }
                }
                let comment = comment.trim();
                if !comment.is_empty() {
                    comments.push(comment.to_owned());
                }
                phrase.push(' ');
            }
            '<' if angle_addr.is_none() => {
                let mut address = String::new();
                for inner in chars.by_ref() {
                    if inner == '>' {
                        break;
                    }
                    address.push(inner);
                }
                // An obsolete source route (`@a,@b:`) precedes the address.
                let address = address
                    .rsplit_once(':')
                    .filter(|(route, _)| route.trim_start().starts_with('@'))
                    .map_or(address.as_str(), |(_, rest)| rest);
                angle_addr = Some(address.trim().to_owned());
            }
            other => phrase.push(other),
        }
    }
    let collapse = |value: &str| value.split_whitespace().collect::<Vec<_>>().join(" ");
    match angle_addr {
        Some(email) if !email.is_empty() => Some(Mailbox {
            name: collapse(&phrase),
            email,
        }),
        Some(_) => None,
        None => {
            let email = collapse(&phrase);
            if email.is_empty() {
                return None;
            }
            Some(Mailbox {
                name: comments.first().map(|c| collapse(c)).unwrap_or_default(),
                email: email.replace(' ', ""),
            })
        }
    }
}

pub(crate) fn parse_address_list(input: &str) -> Vec<Mailbox> {
    split_mailbox_text(input)
        .iter()
        .filter_map(|text| parse_mailbox(text))
        .collect()
}

const MAX_MESSAGE_ID_BYTES: usize = 998;
// A References chain longer than this keeps its newest entries.
pub(crate) const MAX_REFERENCES: usize = 64;

// The `<id-left@id-right>` message identifiers in a `Message-ID`,
// `In-Reply-To` or `References` value, in order, comments and junk dropped.
pub(crate) fn message_ids(value: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find('<') {
        let Some(len) = rest[start..].find('>') else {
            break;
        };
        let candidate = &rest[start..=start + len];
        rest = &rest[start + len + 1..];
        if is_message_id(candidate) && !ids.iter().any(|id| id == candidate) {
            ids.push(candidate.to_owned());
        }
    }
    if ids.len() > MAX_REFERENCES {
        ids.drain(..ids.len() - MAX_REFERENCES);
    }
    ids
}

// Whether `value` is one bracketed RFC 5322 msg-id of visible ASCII.
pub(crate) fn is_message_id(value: &str) -> bool {
    let Some(inner) = value.strip_prefix('<').and_then(|v| v.strip_suffix('>')) else {
        return false;
    };
    value.len() <= MAX_MESSAGE_ID_BYTES
        && inner
            .split_once('@')
            .is_some_and(|(left, right)| !left.is_empty() && !right.is_empty())
        && inner
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'<' | b'>'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mailbox(name: &str, email: &str) -> Mailbox {
        Mailbox {
            name: name.to_owned(),
            email: email.to_owned(),
        }
    }

    #[test]
    fn quoted_commas_comments_and_groups_parse_as_mailboxes() {
        assert_eq!(
            parse_address_list("\"Doe, Jane\" <jane@example.invalid>, another@example.invalid"),
            vec![
                mailbox("Doe, Jane", "jane@example.invalid"),
                mailbox("", "another@example.invalid"),
            ]
        );
        assert_eq!(
            parse_address_list(
                "Team: a@example.invalid, \"B; C\" <b@example.invalid>;, d@example.invalid (Dee, D)"
            ),
            vec![
                mailbox("", "a@example.invalid"),
                mailbox("B; C", "b@example.invalid"),
                mailbox("Dee, D", "d@example.invalid"),
            ]
        );
        assert_eq!(
            parse_address_list("\"Q \\\"x\\\" \\\\ y\" <q@example.invalid>"),
            vec![mailbox("Q \"x\" \\ y", "q@example.invalid")]
        );
        assert_eq!(
            parse_address_list("Undisclosed recipients:;"),
            Vec::<Mailbox>::new()
        );
        assert_eq!(
            parse_address_list("<@relay.invalid,@hop.invalid:r@example.invalid>"),
            vec![mailbox("", "r@example.invalid")]
        );
    }

    #[test]
    fn message_ids_keep_bracketed_identifiers_in_order() {
        assert_eq!(
            message_ids(
                "<root@example.com> (comment)\r\n <parent@example.com> <root@example.com> <bad> junk"
            ),
            vec![
                "<root@example.com>".to_owned(),
                "<parent@example.com>".to_owned()
            ]
        );
        assert!(is_message_id("<a.b@example.com>"));
        assert!(!is_message_id("imap-acct-1-7"));
        assert!(!is_message_id("<sp ace@example.com>"));
        let many = (0..MAX_REFERENCES + 5)
            .map(|n| format!("<{n}@example.com>"))
            .collect::<Vec<_>>()
            .join(" ");
        let kept = message_ids(&many);
        assert_eq!(kept.len(), MAX_REFERENCES);
        assert_eq!(kept[0], "<5@example.com>");
    }

    #[test]
    fn display_round_trips_names_with_specials() {
        for name in [
            "Doe, Jane",
            "A \"quoted\" name",
            "Back\\slash",
            "Plain Name",
            "Jöhn Dœ",
        ] {
            let shown = mailbox(name, "x@example.invalid").display();
            assert_eq!(
                parse_address_list(&shown),
                vec![mailbox(name, "x@example.invalid")],
                "{shown}"
            );
        }
        assert_eq!(
            mailbox("Doe, Jane", "j@example.invalid").display(),
            "\"Doe, Jane\" <j@example.invalid>"
        );
        assert_eq!(
            mailbox("Plain Name", "p@example.invalid").display(),
            "Plain Name <p@example.invalid>"
        );
    }
}
