//! Sent copies stored on the server after SMTP acceptance.

use super::*;

fn imap_state(
    id: &str,
) -> (
    State,
    std::sync::Arc<SuccessfulMailBackend>,
    backend::AccountConfig,
) {
    let local_backend = enzui_iced_core::persist::InMemoryBackend::new();
    let (mut state, _) =
        State::boot_for_test_with_local_state(crate::local_state::store_on(&local_backend), false);
    let credentials =
        std::sync::Arc::new(enzui_services::credential_store::MemoryCredentialStore::new());
    let backend = std::sync::Arc::new(SuccessfulMailBackend::default());
    let config = loopback_account_config(id);
    let outcome = iced_test::futures::futures::executor::block_on(credentials.set(
        State::credential_key(&config),
        Secret::new(b"generated-password".to_vec()),
    ));
    assert_eq!(outcome, CredentialOutcome::Stored);
    state.credential_store = CredentialStoreHandle(credentials);
    state.credential_store_ready = true;
    state.mail_backend =
        std::sync::Arc::<crate::reducer_tests::SuccessfulMailBackend>::clone(&backend);
    state
        .store
        .accounts
        .push(account_from_config(config.clone()));
    state.active_account_id = config.id.clone();
    (state, backend, config)
}

fn send_delivered(state: &mut State, account_id: &str) -> model::types::Message {
    state.compose.open = true;
    state.compose.from_account_id = account_id.to_owned();
    state.compose.to = "recipient@example.com".to_owned();
    state.compose.subject = "delivered".to_owned();
    state.compose.body = "generated body".to_owned();
    let queue = state.update(Message::SendCompose);
    apply_task(state, queue);
    let toast = state.pending_undo_toast.expect("undo toast");
    let send = state.update(Message::Toast(ToastEvent::Action(
        toast.id,
        SEND_NOW_ACTION.into(),
    )));
    apply_task(state, send);
    assert!(state.pending_send.is_none());
    state
        .store
        .messages
        .iter()
        .find(|message| {
            message.subject == "delivered"
                && message.location == MessageLocation::Mailbox(MailboxKind::Sent)
        })
        .cloned()
        .expect("local Sent copy")
}

fn calls(backend: &SuccessfulMailBackend) -> Vec<&'static str> {
    backend.calls.lock().expect("calls lock").clone()
}

#[test]
fn accepted_send_appends_the_submitted_bytes_to_the_server_sent_mailbox() {
    let (mut state, backend, config) = imap_state("acct-append");
    let sent = send_delivered(&mut state, &config.id);
    assert_eq!(calls(&backend), ["submit", "append_sent"]);
    let header_id = sent.message_id.clone().expect("generated Message-ID");
    assert!(header_id.ends_with("@example.com>"), "{header_id}");
    let appended = backend.appended.lock().expect("appended lock").clone();
    let appended = String::from_utf8(appended[0].clone()).expect("ASCII MIME");
    assert!(appended.contains(&format!("Message-ID: {header_id}\r\n")));
    assert!(appended.contains("Subject: delivered\r\n"));
    assert!(
        state
            .mail_notice
            .as_ref()
            .is_some_and(|notice| notice.title == "Message sent")
    );
}

#[test]
fn a_refused_append_keeps_the_local_copy_and_never_resubmits() {
    let (mut state, backend, config) = imap_state("acct-append-refused");
    backend
        .refuse_append
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let sent = send_delivered(&mut state, &config.id);
    assert_eq!(calls(&backend), ["submit", "append_sent"]);
    assert!(state.store.message(&sent.id).is_some());
    let notice = state.mail_notice.as_ref().expect("notice");
    assert_eq!(notice.title, "Message sent; server copy not saved");
    assert!(!notice.retryable && !notice.can_cancel_outbox);
    assert!(state.mail_retry.is_none());
    let retry = state.update(Message::RetryMailOperation);
    apply_task(&mut state, retry);
    assert_eq!(calls(&backend), ["submit", "append_sent"]);
}

#[test]
fn a_sent_sync_replaces_the_local_copy_with_the_appended_server_copy() {
    let (mut state, backend, config) = imap_state("acct-append-sync");
    let sent = send_delivered(&mut state, &config.id);
    let mut server = sent.clone();
    server.id = format!("imap-{}-sent-77-1", config.id);
    let mut unrelated = sent.clone();
    unrelated.id = "sent-unrelated".to_owned();
    unrelated.message_id = Some("<other@example.com>".to_owned());
    state.store.messages.push(unrelated);
    backend
        .sync_batches
        .lock()
        .expect("sync batches lock")
        .push_back(backend::curl_backend::SyncBatch {
            older_than_uid: None,
            missing_older_uids: Default::default(),
            retained: Vec::new(),
            account_id: config.id.clone(),
            mailbox: MailboxKind::Sent,
            uid_validity: 77,
            sync_generation: 0,
            coverage: backend::curl_backend::SyncCoverage::Complete,
            messages: vec![fetched_message(server.clone(), 0)],
        });
    let task = state.queue_mailbox_sync(config.clone(), MailboxKind::Sent);
    apply_task(&mut state, task);
    assert!(state.store.message(&sent.id).is_none());
    assert!(state.store.message(&server.id).is_some());
    assert!(state.store.message("sent-unrelated").is_some());
}

#[test]
fn a_copy_the_server_filed_itself_keeps_the_local_copy_without_a_notice() {
    let (mut state, backend, config) = imap_state("acct-server-files");
    backend
        .server_files_sent
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let sent = send_delivered(&mut state, &config.id);
    assert_eq!(calls(&backend), ["submit", "append_sent"]);
    assert!(state.store.message(&sent.id).is_some());
    assert!(
        state
            .mail_notice
            .as_ref()
            .is_some_and(|notice| notice.title == "Message sent")
    );
    assert!(state.mail_retry.is_none() && state.mail_queue.is_empty());
}
