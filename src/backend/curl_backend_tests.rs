//! Curl backend tests: fetch parsing, MIME, failure mapping, and
//! transport behavior.

use super::*;
use crate::model::types::{MailboxKind, MessageBodyState};
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::Instant;

pub(super) fn loopback_config(port: u16) -> AccountConfig {
    let incoming = super::super::IncomingConfig {
        server: "127.0.0.1".to_owned(),
        port,
        username: "sender@example.com".to_owned(),
        encryption: Encryption::None,
    };
    AccountConfig {
        id: "acct-loopback".to_owned(),
        credential_owner: "acct-loopback".to_owned(),
        display_name: "Loopback".to_owned(),
        email: "sender@example.com".to_owned(),
        protocol: MailProtocol::Imap,
        imap: (&incoming).into(),
        incoming,
        smtp: super::super::SmtpConfig {
            server: "127.0.0.1".to_owned(),
            port,
            username: "sender@example.com".to_owned(),
            encryption: Encryption::None,
        },
        auth: AuthMethod::Plain,
    }
}

fn fetch_response(uid: u32, raw: &[u8]) -> Vec<u8> {
    let prefix = format!(
        "* 1 FETCH (UID {uid} FLAGS (\\Seen) INTERNALDATE \"15-Sep-2026 13:42:00 +0000\" ENVELOPE (\"Tue, 15 Sep 2026 13:42:00 +0000\" \"Subject\" ((\"Sender\" NIL \"sender\" \"example.com\")) ((\"Sender\" NIL \"sender\" \"example.com\")) ((\"Sender\" NIL \"sender\" \"example.com\")) ((NIL NIL \"reader\" \"example.com\")) NIL NIL NIL \"<m1@example.com>\") RFC822.SIZE {} BODY[] {{{}}}\r\n",
        raw.len(),
        raw.len()
    );
    let mut response = prefix.into_bytes();
    response.extend_from_slice(raw);
    response.extend_from_slice(b")\r\nA3 OK fetch\r\n");
    response
}

#[test]
fn mail_backend_capped_body_is_typed_incomplete_with_exact_fetch_identity() {
    let status = b"* STATUS INBOX (UIDVALIDITY 9123)\r\nA1 OK status\r\n";
    assert_eq!(parse_uid_validity(status), Ok(9123));
    let search = b"* SEARCH 7 2 9\r\nA2 OK search\r\n";
    assert_eq!(parse_search_uids(search), Ok(vec![7, 2, 9]));
    let raw = b"Content-Type: text/plain; charset=utf-8\r\n\r\nhello";
    let fetch = fetch_response(7, raw);
    let messages = parse_fetch_messages(44, "acct-4", MailboxKind::Inbox, 9123, &[7], &fetch)
        .expect("bounded response parses");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].message.id, "imap-acct-4-9123-7");
    assert_eq!(messages[0].message.body, "hello");
    assert!(!messages[0].message.unread);
    assert_eq!(messages[0].body_completion.uid_validity, 9123);
    assert_eq!(messages[0].body_completion.uid, 7);
    assert_eq!(messages[0].body_completion.sync_generation, 44);

    let oversized = vec![b'x'; MAX_MESSAGE_BODY_BYTES as usize + 1];
    let html = fetch_response(7, b"Content-Type: text/html; charset=utf-8\r\n\r\n<img src='https://example.invalid/logo.png' alt='Logo'><p>Hello &amp; welcome</p><hr><p>Second paragraph</p>");
    let html = parse_fetch_messages(45, "acct-4", MailboxKind::Inbox, 9123, &[7], &html).unwrap();
    assert_eq!(html[0].message.preview, "Hello & welcome Second paragraph");
    assert!(html[0].message.body_html.is_some());
    let capped = fetch_response(7, &oversized);
    let capped = parse_fetch_messages(45, "acct-4", MailboxKind::Inbox, 9123, &[7], &capped)
        .expect("the body cap is a message state, not a mailbox failure");
    assert_eq!(
        capped[0].message.body_state,
        MessageBodyState::Incomplete {
            retained_bytes: 0,
            limit_bytes: MAX_MESSAGE_BODY_BYTES,
        }
    );
    assert_eq!(
        bounded_sync_coverage(SyncCoverage::Complete, 1, &capped),
        SyncCoverage::Capped {
            completed: 0,
            total: 1,
        }
    );
    assert!(capped[0].message.body.is_empty());
    assert!(capped[0].message.body_html.is_none());
    assert!(
        capped[0]
            .message
            .body_state
            .disclosure()
            .starts_with("Message body incomplete")
    );
}

#[test]
fn mail_backend_hostile_mime_isolated_and_filename_encoding_is_bounded_before_staging() {
    assert!(matches!(
        parse_mime_message(
            b"Content-Type: multipart/mixed; boundary=unterminated\r\n\r\n--unterminated\r\nContent-Type: text/plain\r\n\r\nbody"
        ),
        Err(MimeParseFailure::Multipart)
    ));
    assert!(matches!(
        parse_mime_message(b"Content-Type: text/plain\r\nContent-Type: text/html\r\n\r\nbody"),
        Err(MimeParseFailure::Headers)
    ));
    assert!(matches!(
        decode_transfer(b"%%%not-base64%%%", "base64", 1024),
        Err(MimeParseFailure::TransferEncoding)
    ));
    let malformed = b"Content-Type: multipart/mixed; boundary=bad\r\n\r\n--bad\r\nContent-Type: text/plain\r\n\r\nvisible\r\n--bad\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=bad.bin\r\nContent-Transfer-Encoding: base64\r\n\r\n%%%not-base64%%%\r\n--bad--\r\n";
    let hostile_name = b"Content-Type: multipart/mixed; boundary=good\r\n\r\n--good\r\nContent-Type: text/plain\r\n\r\nsecond message\r\n--good\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename*=UTF-8''..%2Fsecret%00.txt\r\nContent-Transfer-Encoding: base64\r\n\r\naGVsbG8=\r\n--good--\r\n";
    let mut fetch = fetch_response(7, malformed);
    let marker = b"UID 7 FLAGS";
    let marker_at = fetch
        .windows(marker.len())
        .position(|window| window == marker)
        .expect("generated FETCH UID marker");
    fetch.splice(
        marker_at..marker_at + marker.len(),
        b"UID 7 UID 7 FLAGS".iter().copied(),
    );
    fetch.extend(fetch_response(8, hostile_name));
    let messages = parse_fetch_messages(91, "acct-mime", MailboxKind::Inbox, 55, &[7, 8], &fetch)
        .expect("one malformed MIME entity must not poison another fetched UID");
    assert_eq!(messages[0].message.body_state, MessageBodyState::Malformed);
    assert!(messages[0].message.attachments.is_empty());
    assert_eq!(messages[1].message.body, "second message");
    assert_eq!(messages[1].message.attachments.len(), 1);
    let attachment = &messages[1].message.attachments[0];
    assert_eq!(attachment.name, ".._secret_.txt");
    assert!(
        attachment
            .name
            .chars()
            .all(|character| !matches!(character, '/' | '\\' | '\0'))
    );
    assert!(attachment.payload_id.is_none());
    assert_eq!(
        messages[1].attachment_completions[0].decoded_bytes,
        b"hello"
    );
    assert_eq!(messages[1].attachment_completions[0].identity.part, "1.2");
    assert_eq!(
        messages[1].attachment_completions[0]
            .identity
            .sync_generation,
        91
    );
}

#[test]
fn mail_backend_production_transport_gates_plaintext_starttls_and_runtime_protocols() {
    assert_eq!(
        imap_endpoint_url("mail.example.com", 993, Encryption::Tls, "INBOX").expect("TLS endpoint"),
        "imaps://mail.example.com:993/INBOX"
    );
    assert_eq!(
        imap_endpoint_url("mail.example.com", 143, Encryption::StartTls, "INBOX")
            .unwrap_err()
            .kind,
        MailFailureKind::Unavailable
    );
    assert_eq!(
        imap_endpoint_url("mail.example.com", 143, Encryption::None, "INBOX")
            .unwrap_err()
            .kind,
        MailFailureKind::Configuration
    );

    let mut config = loopback_config(993);
    config.incoming.encryption = Encryption::Tls;
    config.imap.encryption = Encryption::Tls;
    let missing_imaps = CurlMailBackend::with_protocols(&["imap", "smtp", "smtps"]);
    assert_eq!(
        missing_imaps
            .validate_configuration(&config)
            .unwrap_err()
            .kind,
        MailFailureKind::Unavailable
    );
    CurlMailBackend::with_protocols(&["imaps"])
        .validate_configuration(&config)
        .expect("configured implicit-TLS IMAP protocol is available");
    config.incoming.encryption = Encryption::StartTls;
    assert_eq!(
        CurlMailBackend::with_protocols(&["imap"])
            .validate_configuration(&config)
            .unwrap_err()
            .kind,
        MailFailureKind::Unavailable
    );

    config.smtp.server = "mail.example.com".to_owned();
    config.smtp.port = 465;
    config.smtp.encryption = Encryption::Tls;
    assert_eq!(
        smtp_endpoint(&config).expect("SMTPS endpoint"),
        SmtpEndpoint {
            url: "smtps://mail.example.com:465".to_owned(),
            require_ssl: true,
        }
    );
    CurlMailBackend::with_protocols(&["smtps"])
        .validate_submission(&config)
        .expect("implicit TLS SMTP is available");

    config.smtp.port = 587;
    config.smtp.encryption = Encryption::StartTls;
    assert_eq!(
        smtp_endpoint(&config).expect("STARTTLS endpoint"),
        SmtpEndpoint {
            url: "smtp://mail.example.com:587".to_owned(),
            require_ssl: true,
        }
    );
    CurlMailBackend::with_protocols(&["smtp"])
        .validate_submission(&config)
        .expect("required STARTTLS SMTP is available");

    config.smtp.encryption = Encryption::None;
    assert_eq!(
        smtp_endpoint(&config).unwrap_err().kind,
        MailFailureKind::Configuration
    );
}

#[test]
fn mail_backend_post_data_cancel_waits_for_uncertain_transport_settlement() {
    let (dispatcher, _owner) = super::internal_owner();
    let (entered_tx, entered_rx) = mpsc::channel();
    let operation = super::submit_smtp_operation(&dispatcher, 78, move |cancel, smtp_wire| {
        assert!(smtp_wire.enter_wire());
        entered_tx.send(()).expect("publish SMTP wire entry");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !cancel.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        Err(MailFailure::new(
            MailFailureKind::DeliveryUncertain,
            "generated post-DATA cancellation",
        ))
    });
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("SMTP closure must enter the wire before cancellation");
    operation.cancel_handle().cancel();
    let (generation, result) = iced::futures::executor::block_on(operation.finish());
    assert_eq!(generation, 78);
    assert_eq!(
        result
            .expect_err("post-DATA cancel must remain uncertain")
            .kind,
        MailFailureKind::DeliveryUncertain
    );
}

#[test]
fn mail_backend_parser_rejects_oversized_or_malformed_responses() {
    let oversized = vec![b'x'; MAX_FETCH_RESPONSE_BYTES + 1];
    assert_eq!(
        parse_responses(&oversized).unwrap_err().kind,
        MailFailureKind::ResponseTooLarge
    );
    assert_eq!(
        parse_search_uids(b"not an IMAP response\r\n")
            .unwrap_err()
            .kind,
        MailFailureKind::Protocol
    );
}
