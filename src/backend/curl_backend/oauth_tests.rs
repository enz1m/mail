//! The OAuth sign-in end to end against a local provider and a local
//! IMAP server that accepts only XOAUTH2.

use super::super::types::SendRequest;
use super::test_support::{Provider, browser_redirects, browser_returns, get};
use super::*;
use crate::backend::{AuthMethod, Encryption, IncomingConfig, MailProtocol, SmtpConfig};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;

fn base64_decode(text: &str) -> Vec<u8> {
    let value = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => panic!("not base64: {c}"),
    };
    let digits: Vec<u8> = text.bytes().filter(|&c| c != b'=').map(value).collect();
    let mut out = Vec::new();
    for chunk in digits.chunks(4) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &v)| n | (u32::from(v) << (18 - 6 * i)));
        for i in 0..chunk.len().saturating_sub(1) {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    out
}

fn xoauth2_imap() -> (u16, mpsc::Receiver<Vec<String>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind IMAP");
    let port = listener.local_addr().expect("address").port();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let mut writer = stream.try_clone().expect("clone");
        let mut reader = BufReader::new(stream);
        writer
            .write_all(b"* OK [CAPABILITY IMAP4rev1 AUTH=XOAUTH2] ready\r\n")
            .ok();
        let mut auth = Vec::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            let command = line.trim_end().to_owned();
            let tag = command.split_whitespace().next().unwrap_or("A0").to_owned();
            let upper = command.to_ascii_uppercase();
            if upper.contains(" CAPABILITY") {
                let _ = write!(
                    writer,
                    "* CAPABILITY IMAP4rev1 AUTH=XOAUTH2\r\n{tag} OK\r\n"
                );
            } else if upper.contains(" AUTHENTICATE XOAUTH2") {
                let encoded = match command.split_whitespace().nth(3) {
                    Some(initial) => initial.to_owned(),
                    None => {
                        writer.write_all(b"+ \r\n").ok();
                        let mut response = String::new();
                        reader.read_line(&mut response).ok();
                        response.trim_end().to_owned()
                    }
                };
                auth.push(String::from_utf8_lossy(&base64_decode(&encoded)).into_owned());
                let _ = write!(writer, "{tag} OK authenticated\r\n");
            } else if upper.contains(" SELECT ") {
                let _ = write!(
                    writer,
                    "* 0 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\n{tag} OK selected\r\n"
                );
            } else if upper.contains(" NOOP") {
                let _ = write!(writer, "{tag} OK noop\r\n");
                break;
            } else if upper.contains(" LOGIN ") || upper.contains("AUTHENTICATE PLAIN") {
                auth.push("PASSWORD LOGIN".into());
                let _ = write!(writer, "{tag} NO password login is not offered\r\n");
            } else {
                let _ = write!(writer, "{tag} BAD unexpected\r\n");
            }
        }
        sender.send(auth).ok();
    });
    (port, receiver)
}

fn oauth_config(port: u16) -> AccountConfig {
    let incoming = IncomingConfig {
        server: "127.0.0.1".to_owned(),
        port,
        username: "person@example.com".to_owned(),
        encryption: Encryption::None,
    };
    AccountConfig {
        id: "acct-oauth".to_owned(),
        credential_owner: "acct-oauth".to_owned(),
        display_name: "OAuth".to_owned(),
        email: "person@example.com".to_owned(),
        protocol: MailProtocol::Imap,
        imap: (&incoming).into(),
        incoming,
        smtp: SmtpConfig {
            server: "127.0.0.1".to_owned(),
            port,
            username: "person@example.com".to_owned(),
            encryption: Encryption::None,
        },
        auth: AuthMethod::OAuth2,
    }
}

fn imap_noop(config: &AccountConfig, secret: &Secret) -> MailResult<Vec<u8>> {
    let url = super::super::transport::imap_endpoint_url(
        &config.incoming.server,
        config.incoming.port,
        config.incoming.encryption,
        "INBOX",
    )?;
    super::super::transport::perform_imap(
        config,
        secret,
        &AtomicBool::new(false),
        &url,
        Some("NOOP"),
        super::super::MAX_CONTROL_RESPONSE_BYTES,
    )
}

#[test]
fn a_browser_sign_in_signs_imap_in_with_xoauth2_and_refreshes() {
    forget_tokens();
    let provider = Provider::start("CODE-1");
    let start = begin_sign_in(provider.client(), "person@example.com").expect("begin");
    let url = start.authorization_url.clone();
    let query = super::test_support::form(url.split_once('?').expect("query").1);
    assert_eq!(get(&query, "login_hint"), Some("person@example.com"));
    let browser = std::thread::spawn(move || browser_returns(&url, "CODE-1"));
    let grant = start
        .sign_in
        .finish(Duration::from_secs(20))
        .expect("sign-in completes");
    browser.join().expect("browser");
    assert!(is_grant(&grant));
    let text = String::from_utf8(grant.expose_secret().to_vec()).expect("utf8");
    assert!(text.contains("refresh_token=RT1"));
    assert!(!text.contains("AT1"));

    let (port, transcript) = xoauth2_imap();
    imap_noop(&oauth_config(port), &grant).expect("XOAUTH2 IMAP");
    let auth = transcript
        .recv_timeout(Duration::from_secs(5))
        .expect("transcript");
    assert_eq!(
        auth,
        ["user=person@example.com\u{1}auth=Bearer AT1\u{1}\u{1}"]
    );

    forget_tokens();
    let (port, transcript) = xoauth2_imap();
    imap_noop(&oauth_config(port), &grant).expect("refreshed XOAUTH2 IMAP");
    let auth = transcript
        .recv_timeout(Duration::from_secs(5))
        .expect("transcript");
    assert_eq!(
        auth,
        ["user=person@example.com\u{1}auth=Bearer AT2\u{1}\u{1}"]
    );

    let requests = provider.requests.lock().expect("lock").clone();
    assert_eq!(requests.len(), 2, "one exchange, one refresh: {requests:?}");
    assert_eq!(get(&requests[0], "grant_type"), Some("authorization_code"));
    assert_eq!(get(&requests[0], "client_secret"), Some("desktop-secret"));
    assert_eq!(get(&requests[1], "grant_type"), Some("refresh_token"));
}

#[test]
fn a_sign_in_that_never_returns_is_cancellable() {
    let provider = Provider::start("CODE-3");
    let start = begin_sign_in(provider.client(), "").expect("begin");
    let cancel = start.cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        cancel.cancel();
    });
    let began = Instant::now();
    assert_eq!(
        start.sign_in.finish(Duration::from_secs(60)).unwrap_err(),
        SignInError::Cancelled
    );
    canceller.join().expect("cancel");
    assert!(began.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_grant_round_trips_and_a_tampered_one_is_refused() {
    let grant = Grant {
        provider: OAuthProvider::Microsoft,
        client_id: "client".into(),
        client_secret: Some(SecretText::new("s=e=c".into())),
        token_endpoint: "https://login.microsoftonline.com/common/oauth2/v2.0/token".into(),
        refresh_token: SecretText::new("0.AAA-refresh".into()),
    };
    let decoded = Grant::decode(&grant.encode()).expect("round trip");
    assert_eq!(decoded.provider, OAuthProvider::Microsoft);
    assert_eq!(
        decoded
            .client_secret
            .as_ref()
            .map(SecretText::expose_secret),
        Some("s=e=c")
    );
    assert_eq!(decoded.refresh_token.expose_secret(), "0.AAA-refresh");
    for bad in [
        "enzui-mail-oauth/2\nprovider=google\nclient_id=c\ntoken_endpoint=https://x\nrefresh_token=r\n",
        "enzui-mail-oauth/1\nprovider=yahoo\nclient_id=c\ntoken_endpoint=https://x\nrefresh_token=r\n",
        "enzui-mail-oauth/1\nprovider=google\nclient_id=c\ntoken_endpoint=https://x\n",
        "enzui-mail-oauth/1\nprovider=google\nclient_id=c\nclient_id=d\ntoken_endpoint=https://x\nrefresh_token=r\n",
        "hunter2",
    ] {
        let secret = Secret::new(bad.as_bytes().to_vec());
        assert!(Grant::decode(&secret).is_err(), "{bad:?}");
    }
    assert!(!is_grant(&Secret::new(b"hunter2".to_vec())));
}

#[test]
fn pkce_matches_the_rfc_7636_appendix_b_example() {
    let pkce = enzui_services::oauth::Pkce::from_verifier(SecretText::new(
        "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into(),
    ))
    .expect("verifier");
    assert_eq!(
        pkce.challenge(),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
}

#[test]
fn authorization_urls_ask_each_provider_for_mail_access_with_pkce() {
    for (provider, endpoint, scope) in [
        (
            OAuthProvider::Google,
            "https://accounts.google.com/o/oauth2/v2/auth",
            "https://mail.google.com/ openid email",
        ),
        (
            OAuthProvider::Microsoft,
            "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
            "https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send offline_access openid email",
        ),
    ] {
        let client = OAuthClient::with_endpoints(
            provider,
            provider.authorization_endpoint(),
            provider.token_endpoint(),
            "registered-client",
            None,
        )
        .expect("client");
        let start = begin_sign_in(client, "person@example.com").expect("begin");
        let (base, query) = start.authorization_url.split_once('?').expect("query");
        assert_eq!(base, endpoint);
        let query = super::test_support::form(query);
        assert_eq!(get(&query, "response_type"), Some("code"));
        assert_eq!(get(&query, "client_id"), Some("registered-client"));
        assert_eq!(get(&query, "scope"), Some(scope));
        assert_eq!(get(&query, "code_challenge_method"), Some("S256"));
        assert_eq!(get(&query, "code_challenge").map(str::len), Some(43));
        assert!(get(&query, "state").is_some_and(|state| state.len() >= 32));
        assert_eq!(get(&query, "login_hint"), Some("person@example.com"));
        let redirect = get(&query, "redirect_uri").expect("redirect");
        let port = redirect
            .strip_prefix("http://127.0.0.1:")
            .and_then(|rest| rest.strip_suffix("/oauth2/callback"))
            .expect("loopback redirect");
        let port = port.parse::<u16>().expect("loopback port");
        match provider {
            OAuthProvider::Google => assert_ne!(port, 0),
            OAuthProvider::Microsoft => assert_eq!(port, super::MICROSOFT_CALLBACK_PORT),
        }
        let offline = (get(&query, "access_type"), get(&query, "prompt"));
        match provider {
            OAuthProvider::Google => assert_eq!(offline, (Some("offline"), Some("consent"))),
            OAuthProvider::Microsoft => assert_eq!(offline, (None, None)),
        }
        start.cancel.cancel();
    }
}

#[test]
fn the_listener_ignores_a_forged_callback_and_reports_a_declined_sign_in() {
    let provider = Provider::start("CODE-4");
    let start = begin_sign_in(provider.client(), "").expect("begin");
    let url = start.authorization_url.clone();
    let browser = std::thread::spawn(move || {
        let state = get(
            &super::test_support::form(url.split_once('?').expect("q").1),
            "state",
        )
        .expect("state")
        .to_owned();
        let forged = browser_redirects(&url, "code=STOLEN&state=not-the-state");
        let declined = browser_redirects(
            &url,
            &format!("error=access_denied&error_description=declined&state={state}"),
        );
        (forged, declined)
    });
    let outcome = start.sign_in.finish(Duration::from_secs(20));
    let (forged, declined) = browser.join().expect("browser");
    assert!(forged.starts_with("HTTP/1.1 400"), "{forged}");
    assert!(declined.starts_with("HTTP/1.1 200"), "{declined}");
    assert_eq!(
        outcome.unwrap_err(),
        SignInError::Failed("Google sign-in was declined.".into())
    );
    assert!(provider.requests.lock().expect("lock").is_empty());
}

#[test]
fn a_callback_without_a_code_ends_the_sign_in_without_a_token_request() {
    let provider = Provider::start("CODE-5");
    let start = begin_sign_in(provider.client(), "").expect("begin");
    let url = start.authorization_url.clone();
    let browser = std::thread::spawn(move || {
        let state = get(
            &super::test_support::form(url.split_once('?').expect("q").1),
            "state",
        )
        .expect("state")
        .to_owned();
        browser_redirects(&url, &format!("state={state}"))
    });
    let outcome = start.sign_in.finish(Duration::from_secs(20));
    browser.join().expect("browser");
    assert!(matches!(
        outcome,
        Err(SignInError::Failed(message)) if message.contains("carries no code")
    ));
    assert!(provider.requests.lock().expect("lock").is_empty());
}

#[test]
fn a_google_sign_in_to_another_account_is_refused() {
    let provider = Provider::start_as("CODE-6", Some("someone.else@gmail.com"));
    let start = begin_sign_in(provider.client(), "Person@Gmail.com").expect("begin");
    let url = start.authorization_url.clone();
    let browser = std::thread::spawn(move || browser_returns(&url, "CODE-6"));
    let outcome = start.sign_in.finish(Duration::from_secs(20));
    browser.join().expect("browser");
    assert_eq!(
        outcome.unwrap_err(),
        SignInError::WrongAccount {
            signed_in: "someone.else@gmail.com".into(),
            expected: "Person@Gmail.com".into(),
        }
    );

    // The same account, in other letter case, is accepted.
    let provider = Provider::start_as("CODE-7", Some("person@gmail.com"));
    let start = begin_sign_in(provider.client(), "Person@Gmail.com").expect("begin");
    let url = start.authorization_url.clone();
    let browser = std::thread::spawn(move || browser_returns(&url, "CODE-7"));
    assert!(start.sign_in.finish(Duration::from_secs(20)).is_ok());
    browser.join().expect("browser");
}

#[test]
fn token_replies_set_when_the_access_token_is_refreshed() {
    let reply = TokenResponse::parse(
        r#"{"access_token":"ya29.a0","expires_in":3599,"scope":"https://mail.google.com/","token_type":"Bearer","refresh_token":"1//0g"}"#,
    )
    .expect("reply");
    assert_eq!(reply.access_token.expose_secret(), "ya29.a0");
    assert_eq!(
        reply.refresh_token.as_ref().map(SecretText::expose_secret),
        Some("1//0g")
    );
    assert_eq!(usable_lifetime(&reply), Duration::from_secs(3539));
    let unstated =
        TokenResponse::parse(r#"{"access_token":"t","token_type":"bearer"}"#).expect("reply");
    assert_eq!(usable_lifetime(&unstated), Duration::from_secs(3540));
    let short =
        TokenResponse::parse(r#"{"access_token":"t","token_type":"Bearer","expires_in":"30"}"#)
            .expect("reply");
    assert_eq!(usable_lifetime(&short), Duration::ZERO);
    assert!(matches!(
        TokenResponse::parse(r#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#),
        Err(enzui_services::oauth::TokenError::Provider(error)) if error.error == "invalid_grant"
    ));
    assert!(TokenResponse::parse(r#"{"access_token":"t","token_type":"mac"}"#).is_err());
}

#[test]
fn the_xoauth2_response_matches_the_documented_encoding() {
    let response = enzui_services::oauth::xoauth2_initial_response(
        "someuser@example.com",
        &SecretText::new("ya29.vF9dft4qmTc2Nvb3RlckBhdHRhdmlzdGEuY29tCg".into()),
    )
    .expect("response");
    assert_eq!(
        response.expose_secret(),
        "user=someuser@example.com\u{1}auth=Bearer ya29.vF9dft4qmTc2Nvb3RlckBhdHRhdmlzdGEuY29tCg\u{1}\u{1}"
    );
    // Google's published example of the base64 form.
    assert_eq!(
        base64_decode(
            "dXNlcj1zb21ldXNlckBleGFtcGxlLmNvbQFhdXRoPUJlYXJlciB5YTI5LnZGOWRmdDRxbVRjMk52YjNSbGNrQmhkSFJoZG1semRHRXVZMjl0Q2cBAQ=="
        ),
        response.expose_secret().as_bytes()
    );
    assert!(
        enzui_services::oauth::xoauth2_initial_response("a\u{1}b", &SecretText::new("t".into()))
            .is_none()
    );
}

// An IMAP server that refuses `refused` and accepts any other bearer token,
// for any number of connections. Reports each XOAUTH2 response.
fn refusing_imap(refused: &'static str) -> (u16, mpsc::Receiver<String>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind IMAP");
    let port = listener.local_addr().expect("address").port();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let sender = sender.clone();
            std::thread::spawn(move || {
                stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
                let mut writer = stream.try_clone().expect("clone");
                let mut reader = BufReader::new(stream);
                writer
                    .write_all(b"* OK [CAPABILITY IMAP4rev1 AUTH=XOAUTH2] ready\r\n")
                    .ok();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let command = line.trim_end().to_owned();
                    let tag = command.split_whitespace().next().unwrap_or("A0").to_owned();
                    let upper = command.to_ascii_uppercase();
                    if upper.contains(" CAPABILITY") {
                        let _ = write!(
                            writer,
                            "* CAPABILITY IMAP4rev1 AUTH=XOAUTH2\r\n{tag} OK\r\n"
                        );
                    } else if upper.contains(" AUTHENTICATE XOAUTH2") {
                        let encoded = match command.split_whitespace().nth(3) {
                            Some(initial) => initial.to_owned(),
                            None => {
                                writer.write_all(b"+ \r\n").ok();
                                let mut response = String::new();
                                reader.read_line(&mut response).ok();
                                response.trim_end().to_owned()
                            }
                        };
                        let text = String::from_utf8_lossy(&base64_decode(&encoded)).into_owned();
                        let refuse = text.contains(&format!("Bearer {refused}\u{1}"));
                        sender.send(text).ok();
                        if refuse {
                            let _ = write!(
                                writer,
                                "{tag} NO [AUTHENTICATIONFAILED] Invalid credentials\r\n"
                            );
                            break;
                        }
                        let _ = write!(writer, "{tag} OK authenticated\r\n");
                    } else if upper.contains(" SELECT ") || upper.contains(" EXAMINE ") {
                        let _ = write!(
                            writer,
                            "* 0 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\n{tag} OK selected\r\n"
                        );
                    } else if upper.contains(" NOOP") {
                        let _ = write!(writer, "{tag} OK noop\r\n");
                        break;
                    } else {
                        let _ = write!(writer, "{tag} BAD unexpected\r\n");
                    }
                }
            });
        }
    });
    (port, receiver)
}

fn grant_for(provider: &Provider, refresh_token: &str) -> Secret {
    Grant {
        provider: OAuthProvider::Google,
        client_id: "test-client.apps.example".into(),
        client_secret: Some(SecretText::new("desktop-secret".into())),
        token_endpoint: format!("http://127.0.0.1:{}/token", provider.port),
        refresh_token: SecretText::new(refresh_token.into()),
    }
    .encode()
}

#[test]
fn a_refused_access_token_is_refreshed_once_and_the_login_retried() {
    let provider = Provider::start("UNUSED");
    let grant = grant_for(&provider, "RT1-retry");
    // A token the server has already revoked, still current in the cache.
    let stale = TokenResponse::parse(
        r#"{"access_token":"AT-REVOKED","token_type":"Bearer","expires_in":3600}"#,
    )
    .expect("reply");
    cache_token(&SecretText::new("RT1-retry".into()), &stale, None);
    let (port, logins) = refusing_imap("AT-REVOKED");
    imap_noop(&oauth_config(port), &grant).expect("retried with a refreshed token");
    let attempts: Vec<String> = logins.try_iter().collect();
    assert_eq!(
        attempts,
        [
            "user=person@example.com\u{1}auth=Bearer AT-REVOKED\u{1}\u{1}",
            "user=person@example.com\u{1}auth=Bearer AT2\u{1}\u{1}",
        ]
    );
    let requests = provider.requests.lock().expect("lock").clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(get(&requests[0], "grant_type"), Some("refresh_token"));
}

#[test]
fn a_revoked_refresh_token_asks_for_a_new_sign_in() {
    let provider = Provider::start("UNUSED");
    let grant = grant_for(&provider, "RT-REVOKED");
    let (port, logins) = refusing_imap("never");
    let failure = imap_noop(&oauth_config(port), &grant).expect_err("revoked");
    assert_eq!(failure.kind, MailFailureKind::SignInExpired);
    assert!(failure.user_message().contains("sign in again"));
    assert!(
        logins.try_iter().next().is_none(),
        "no login without a token"
    );
}

// An SMTP server that accepts one message from an XOAUTH2 login and reports
// the decoded login and the message.
fn xoauth2_smtp() -> (u16, mpsc::Receiver<(String, String)>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind SMTP");
    let port = listener.local_addr().expect("address").port();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let mut writer = stream.try_clone().expect("clone");
        let mut reader = BufReader::new(stream);
        writer.write_all(b"220 fixture ESMTP\r\n").ok();
        let (mut login, mut data) = (String::new(), String::new());
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            let upper = line.to_ascii_uppercase();
            if upper.starts_with("EHLO") {
                writer
                    .write_all(b"250-fixture\r\n250-AUTH XOAUTH2\r\n250 8BITMIME\r\n")
                    .ok();
            } else if upper.starts_with("AUTH XOAUTH2") {
                let encoded = match line.split_whitespace().nth(2) {
                    Some(initial) => initial.to_owned(),
                    None => {
                        writer.write_all(b"334 \r\n").ok();
                        let mut response = String::new();
                        reader.read_line(&mut response).ok();
                        response.trim_end().to_owned()
                    }
                };
                login = String::from_utf8_lossy(&base64_decode(&encoded)).into_owned();
                writer.write_all(b"235 2.7.0 Accepted\r\n").ok();
            } else if upper.starts_with("MAIL FROM") || upper.starts_with("RCPT TO") {
                writer.write_all(b"250 OK\r\n").ok();
            } else if upper.starts_with("DATA") {
                writer.write_all(b"354 Go ahead\r\n").ok();
                loop {
                    let mut body = String::new();
                    if reader.read_line(&mut body).unwrap_or(0) == 0 || body == ".\r\n" {
                        break;
                    }
                    data.push_str(&body);
                }
                writer.write_all(b"250 2.0.0 Queued\r\n").ok();
            } else if upper.starts_with("QUIT") {
                writer.write_all(b"221 Bye\r\n").ok();
                break;
            } else {
                writer.write_all(b"502 Unexpected\r\n").ok();
            }
        }
        sender.send((login, data)).ok();
    });
    (port, receiver)
}

#[test]
fn smtp_submission_signs_in_with_xoauth2() {
    let provider = Provider::start("UNUSED");
    let grant = grant_for(&provider, "RT1-smtp");
    let (port, transcript) = xoauth2_smtp();
    let request = SendRequest {
        config: oauth_config(port),
        envelope_from: "person@example.com".into(),
        recipients: vec!["friend@example.net".into()],
        mime: b"Subject: Hello\r\n\r\nSent with a token.\r\n"
            .as_slice()
            .into(),
        secret: grant,
    };
    super::super::transport::submit_message(
        &request,
        std::sync::Arc::new(AtomicBool::new(false)),
        std::sync::Arc::new(super::super::types::SmtpWireState::new()),
    )
    .expect("sent");
    let (login, data) = transcript
        .recv_timeout(Duration::from_secs(5))
        .expect("transcript");
    assert_eq!(
        login,
        "user=person@example.com\u{1}auth=Bearer AT2\u{1}\u{1}"
    );
    assert!(data.contains("Sent with a token."));
}

#[test]
fn oauth_grants_stay_on_the_provider_s_encrypted_servers() {
    let grant = Grant {
        provider: OAuthProvider::Google,
        client_id: "test-client".into(),
        client_secret: None,
        token_endpoint: OAuthProvider::Google.token_endpoint().to_owned(),
        refresh_token: SecretText::new("fixture-token".into()),
    };
    let mut config = oauth_config(12345);
    config.incoming.server = "imap.gmail.com".into();
    config.incoming.encryption = Encryption::Tls;
    config.smtp.server = "mail.example.test".into();
    config.smtp.encryption = Encryption::Tls;
    assert_eq!(
        super::access_token(&config, &grant.encode())
            .unwrap_err()
            .kind,
        MailFailureKind::Configuration
    );
    config.smtp.server = "smtp.gmail.com".into();
    config.smtp.encryption = Encryption::None;
    assert_eq!(
        super::access_token(&config, &grant.encode())
            .unwrap_err()
            .kind,
        MailFailureKind::Configuration
    );
}

#[test]
fn a_run_time_client_overrides_the_built_in_one_and_blank_values_are_unset() {
    assert_eq!(client_value(None, None), None);
    assert_eq!(client_value(None, Some("  ")), None);
    assert_eq!(client_value(Some(String::new()), None), None);
    assert_eq!(
        client_value(None, Some(" built-in ")),
        Some("built-in".to_owned())
    );
    assert_eq!(
        client_value(Some("run-time".into()), Some("built-in")),
        Some("run-time".to_owned())
    );
    assert_eq!(
        client_value(Some(" ".into()), Some("built-in")),
        Some("built-in".to_owned())
    );
}
