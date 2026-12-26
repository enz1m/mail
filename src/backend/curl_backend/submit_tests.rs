use super::transport::submit_message;
use super::types::{AppendRequest, MailFailureKind, SendRequest, SmtpWireState};
use super::*;
use crate::backend::{AuthMethod, Encryption, IncomingConfig, MailProtocol, SmtpConfig};
use enzui_services::credential_store::Secret;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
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
        mime: b"Subject: Fixture\r\n\r\nBody\r\n".as_slice().into(),
        secret: Secret::new(b"generated-password".to_vec()),
    }
}

fn append_request(config: AccountConfig) -> AppendRequest {
    AppendRequest {
        config,
        mime: b"Subject: Fixture\r\n\r\nBody\r\n".as_slice().into(),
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

fn submit(request: &SendRequest) -> MailResult<()> {
    submit_message(
        request,
        Arc::new(AtomicBool::new(false)),
        Arc::new(SmtpWireState::new()),
    )
}

#[test]
fn non_ascii_address_is_refused_when_the_server_lacks_smtputf8() {
    let (port, lines) = smtp_fixture(false);
    let result = submit(&request(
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

// Every command line the client sent, with the APPEND literal if any.
type ImapCommands = mpsc::Receiver<(String, Option<Vec<u8>>)>;

// `files_own_copy`: the server already holds the submitted message in Sent.
fn sent_fixture(files_own_copy: bool) -> (u16, ImapCommands) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind IMAP fixture");
    let port = listener.local_addr().expect("fixture address").port();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("the client connects");
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let mut writer = stream.try_clone().expect("clone stream");
        let mut reader = BufReader::new(stream);
        let capability = "IMAP4rev1 AUTH=PLAIN SPECIAL-USE";
        let _ = write!(writer, "* OK [CAPABILITY {capability}] ready\r\n");
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            let line = line.trim_end().to_owned();
            let (tag, rest) = line.split_once(' ').unwrap_or(("", line.as_str()));
            let upper = rest.to_ascii_uppercase();
            if upper.starts_with("AUTHENTICATE PLAIN") && upper.split_whitespace().count() == 2 {
                writer.write_all(b"+ \r\n").ok();
                let mut response = String::new();
                reader.read_line(&mut response).ok();
            }
            if upper.starts_with("APPEND") {
                let size = rest
                    .rsplit_once('{')
                    .and_then(|(_, size)| size.trim_end_matches('}').parse::<usize>().ok())
                    .expect("literal size");
                writer.write_all(b"+ Ready for literal data\r\n").ok();
                let mut literal = vec![0_u8; size + 2];
                reader.read_exact(&mut literal).expect("literal and CRLF");
                literal.truncate(size);
                let _ = sender.send((rest.to_owned(), Some(literal)));
                let _ = write!(writer, "{tag} OK [APPENDUID 7 1] APPEND completed\r\n");
                continue;
            }
            let _ = sender.send((rest.to_owned(), None));
            if upper.starts_with("UID SEARCH HEADER") {
                if files_own_copy && rest.contains(FIXTURE_MESSAGE_ID) {
                    let _ = write!(writer, "* SEARCH 42\r\n{tag} OK done\r\n");
                } else {
                    let _ = write!(writer, "* SEARCH\r\n{tag} OK done\r\n");
                }
                continue;
            }
            let untagged = if upper.starts_with("LIST") {
                "* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n* LIST (\\HasNoChildren \\Sent) \"/\" \"Sent Items\"\r\n".to_owned()
            } else if upper.starts_with("CAPABILITY") {
                format!("* CAPABILITY {capability}\r\n")
            } else {
                String::new()
            };
            let _ = write!(writer, "{untagged}{tag} OK done\r\n");
        }
    });
    (port, receiver)
}

const FIXTURE_MESSAGE_ID: &str = "<5f2c9e@example.invalid>";

fn identified_request(config: AccountConfig) -> AppendRequest {
    AppendRequest {
        config,
        mime: format!(
            "Subject: Fixture\r\nMessage-ID:\r\n {FIXTURE_MESSAGE_ID}\r\n\r\nMessage-ID: <body@example.invalid>\r\n"
        )
        .into_bytes()
        .into(),
        secret: Secret::new(b"generated-password".to_vec()),
    }
}

fn first_append(commands: &ImapCommands) -> Option<(String, Vec<u8>)> {
    while let Ok((command, literal)) = commands.recv_timeout(Duration::from_secs(5)) {
        if let Some(literal) = literal {
            return Some((command, literal));
        }
    }
    None
}

fn all_commands(commands: &ImapCommands) -> Vec<String> {
    commands.iter().map(|(command, _)| command).collect()
}

const NO_WAIT: [Duration; 3] = [Duration::ZERO; 3];

#[test]
fn accepted_message_is_appended_to_the_special_use_sent_mailbox_as_seen() {
    let (port, appended) = sent_fixture(false);
    let request = append_request(config("acct-append-ok", port, 1));
    let output =
        super::operations::append_sent_copy(&request, &AtomicBool::new(false)).expect("appended");
    assert!(matches!(output, MailOperationOutput::SentAppended));
    let (command, literal) = first_append(&appended).expect("APPEND reached the server");
    assert_eq!(
        command,
        format!("APPEND \"Sent Items\" (\\Seen) {{{}}}", request.mime.len())
    );
    assert_eq!(literal.as_slice(), &*request.mime);
}

#[test]
fn copy_the_server_filed_itself_is_not_appended_again() {
    let (port, commands) = sent_fixture(true);
    let request = identified_request(config("acct-autosave", port, 1));
    let output = super::operations::append_sent_copy_with_checks(
        &request,
        &AtomicBool::new(false),
        &NO_WAIT,
    )
    .expect("checked");
    assert!(matches!(output, MailOperationOutput::SentFiledByServer));
    let commands = all_commands(&commands);
    assert!(
        commands.contains(&format!(
            "UID SEARCH HEADER Message-ID \"{FIXTURE_MESSAGE_ID}\""
        )),
        "{commands:?}"
    );
    assert!(
        commands.contains(&"EXAMINE \"Sent Items\"".to_owned()),
        "{commands:?}"
    );
    assert!(
        !commands.iter().any(|command| command.starts_with("APPEND")),
        "{commands:?}"
    );
}
