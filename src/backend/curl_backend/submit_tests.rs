use super::transport::{ehlo_reply_lines, needs_smtputf8, submit_message};
use super::types::{MailFailureKind, SendRequest, SmtpWireState};
use super::*;
use crate::backend::{AuthMethod, Encryption, IncomingConfig, MailProtocol, SmtpConfig};
use enzui_services::credential_store::Secret;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::time::Duration;

fn config(id: &str, imap_port: u16, smtp_port: u16) -> AccountConfig {
    let incoming = IncomingConfig {
        server: "127.0.0.1".to_owned(),
        port: imap_port,
        username: "sender@example.invalid".to_owned(),
        encryption: Encryption::None,
    };
    AccountConfig {
        id: id.to_owned(),
        credential_owner: id.to_owned(),
        display_name: "Submit".to_owned(),
        email: "sender@example.invalid".to_owned(),
        protocol: MailProtocol::Imap,
        imap: (&incoming).into(),
        incoming,
        smtp: SmtpConfig {
            server: "127.0.0.1".to_owned(),
            port: smtp_port,
            username: "sender@example.invalid".to_owned(),
            encryption: Encryption::None,
        },
        auth: AuthMethod::Plain,
    }
}

fn request(config: AccountConfig, recipient: &str) -> SendRequest {
    SendRequest {
        config,
        envelope_from: "sender@example.invalid".to_owned(),
        recipients: vec![recipient.to_owned()],
        mime: b"Subject: Fixture\r\n\r\nBody\r\n".to_vec(),
        secret: Secret::new(b"generated-password".to_vec()),
    }
}

// Every client line, per connection index, until the test ends.
fn smtp_fixture(offers_utf8: bool) -> (u16, mpsc::Receiver<(usize, String)>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind SMTP fixture");
    let port = listener.local_addr().expect("fixture address").port();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for (connection, stream) in listener.incoming().enumerate() {
            let Ok(stream) = stream else { return };
            stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
            let mut writer = stream.try_clone().expect("clone stream");
            let mut reader = BufReader::new(stream);
            writer.write_all(b"220 fixture ESMTP\r\n").ok();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                let _ = sender.send((connection, line.trim_end().to_owned()));
                let upper = line.to_ascii_uppercase();
                if upper.starts_with("EHLO") {
                    let utf8 = if offers_utf8 { "250-SMTPUTF8\r\n" } else { "" };
                    let _ = write!(
                        writer,
                        "250-fixture\r\n{utf8}250-AUTH PLAIN\r\n250 8BITMIME\r\n"
                    );
                } else if upper.starts_with("AUTH") {
                    if upper.split_whitespace().count() == 2 {
                        writer.write_all(b"334 \r\n").ok();
                        let mut response = String::new();
                        reader.read_line(&mut response).ok();
                    }
                    writer.write_all(b"235 2.7.0 Accepted\r\n").ok();
                } else if upper.starts_with("DATA") {
                    writer.write_all(b"354 Go ahead\r\n").ok();
                    loop {
                        let mut body = String::new();
                        if reader.read_line(&mut body).unwrap_or(0) == 0 || body == ".\r\n" {
                            break;
                        }
                    }
                    writer.write_all(b"250 2.0.0 Queued\r\n").ok();
                } else if upper.starts_with("QUIT") {
                    writer.write_all(b"221 Bye\r\n").ok();
                    break;
                } else {
                    writer.write_all(b"250 OK\r\n").ok();
                }
            }
        }
    });
    (port, receiver)
}

fn drain(receiver: &mpsc::Receiver<(usize, String)>) -> Vec<(usize, String)> {
    let mut lines = Vec::new();
    while let Ok(line) = receiver.recv_timeout(Duration::from_millis(300)) {
        lines.push(line);
    }
    lines
}

fn submit(request: SendRequest) -> MailResult<()> {
    submit_message(
        request,
        Arc::new(AtomicBool::new(false)),
        Arc::new(SmtpWireState::new()),
    )
}

#[test]
fn ehlo_replies_parse_extension_lines() {
    assert_eq!(
        ehlo_reply_lines(b"250-fixture\r\n250-SMTPUTF8\r\n250 8BITMIME\r\n").expect("valid reply"),
        Some(vec![
            "250-fixture".to_owned(),
            "250-SMTPUTF8".to_owned(),
            "250 8BITMIME".to_owned()
        ])
    );
    assert_eq!(
        ehlo_reply_lines(b"250-fixture\r\n250-SMTP").expect("partial"),
        None
    );
    assert!(ehlo_reply_lines(b"502 no\r\n").is_err());
    assert!(!needs_smtputf8(
        "a@example.invalid",
        &["b@example.invalid".to_owned()]
    ));
    assert!(needs_smtputf8(
        "a@example.invalid",
        &["jöhn@example.invalid".to_owned()]
    ));
}

#[test]
fn non_ascii_address_is_refused_when_the_server_lacks_smtputf8() {
    let (port, lines) = smtp_fixture(false);
    let result = submit(request(
        config("acct-submit-plain", 1, port),
        "jöhn@example.invalid",
    ));
    assert_eq!(
        result.expect_err("refused").kind,
        MailFailureKind::InternationalAddress
    );
    let lines = drain(&lines);
    assert!(
        !lines
            .iter()
            .any(|(_, line)| line.to_ascii_uppercase().starts_with("MAIL FROM")),
        "{lines:?}"
    );
}

#[test]
fn non_ascii_address_requests_smtputf8_when_offered() {
    let (port, lines) = smtp_fixture(true);
    submit(request(
        config("acct-submit-utf8", 1, port),
        "jöhn@example.invalid",
    ))
    .expect("accepted");
    let lines = drain(&lines);
    let mail_from = lines
        .iter()
        .find(|(_, line)| line.to_ascii_uppercase().starts_with("MAIL FROM"))
        .expect("transaction started");
    assert!(mail_from.1.ends_with(" SMTPUTF8"), "{mail_from:?}");
    assert!(
        lines
            .iter()
            .any(|(_, line)| line == "RCPT TO:<jöhn@example.invalid>")
    );
}

#[test]
fn ascii_submission_uses_one_connection_without_smtputf8() {
    let (port, lines) = smtp_fixture(true);
    submit(request(
        config("acct-submit-ascii", 1, port),
        "plain@example.invalid",
    ))
    .expect("accepted");
    let lines = drain(&lines);
    assert!(
        lines.iter().all(|(connection, _)| *connection == 0),
        "{lines:?}"
    );
    let mail_from = lines
        .iter()
        .find(|(_, line)| line.to_ascii_uppercase().starts_with("MAIL FROM"))
        .expect("transaction started");
    assert!(!mail_from.1.contains("SMTPUTF8"), "{mail_from:?}");
}
