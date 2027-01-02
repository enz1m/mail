//! Outbox submission: removal only after SMTP acceptance and durable
//! retry.

use super::*;

#[test]
fn mail_backend_failed_submission_retains_durable_outbox_for_retry() {
    let mut state = production_state_for_mail_backend();
    let credentials =
        std::sync::Arc::new(enzui_services::credential_store::MemoryCredentialStore::new());
    let backend = std::sync::Arc::new(RetryMailBackend::default());
    let config = loopback_account_config("acct-retry");
    let outcome = iced::futures::executor::block_on(credentials.set(
        State::credential_key(&config),
        Secret::new(b"generated-password".to_vec()),
    ));
    assert_eq!(outcome, CredentialOutcome::Stored);
    state.credential_store = CredentialStoreHandle(credentials);
    state.credential_store_ready = true;
    state.mail_backend = std::sync::Arc::<crate::reducer_tests::RetryMailBackend>::clone(&backend);
    state.store.accounts.push(account_from_config(config));
    state.active_account_id = "acct-retry".to_owned();
    state.compose.open = true;
    state.compose.from_account_id = "acct-retry".to_owned();
    state.compose.to = "recipient@example.com".to_owned();
    state.compose.subject = "retry me".to_owned();
    state.compose.body = "generated body".to_owned();

    let queue = state.update(Message::SendCompose);
    apply_task(&mut state, queue);
    let toast = state.pending_undo_toast.expect("undo toast");
    let first_attempt = state.update(Message::Toast(ToastEvent::Action(
        toast.id,
        SEND_NOW_ACTION.into(),
    )));
    // A mailbox change is being saved as the encoded message comes back.
    state.next_ordinal += 1;
    let save = state.save_local_state();
    apply_task(&mut state, first_attempt);
    apply_task(&mut state, save);
    assert!(state.pending_send.is_some());
    assert!(state.held_send().is_some_and(|hold| hold.notice.retryable));

    for online in [false, true, true] {
        let task = state.update(Message::NetworkAvailable(online));
        apply_task(&mut state, task);
    }
    assert!(state.pending_send.is_none());
    assert_eq!(
        backend.submits.load(std::sync::atomic::Ordering::Relaxed),
        2
    );
}

#[test]
fn mail_backend_post_data_cancel_retains_uncertain_outbox_and_stable_message_id() {
    let mut state = production_state_for_mail_backend();
    let config = loopback_account_config("acct-uncertain");
    state
        .store
        .accounts
        .push(account_from_config(config.clone()));
    state.active_account_id = config.id.clone();
    state.compose.open = true;
    state.compose.from_account_id = config.id.clone();
    state.compose.to = "recipient@example.com".to_owned();
    state.compose.subject = "uncertain delivery".to_owned();
    state.compose.body = "generated body".to_owned();
    assert!(state.send_compose());

    let pending_id = state
        .pending_send
        .as_ref()
        .expect("durable Outbox item")
        .id
        .clone();
    let first_mime = state
        .attachment_store
        .outgoing_mime_bytes(state.pending_send.as_ref().expect("pending send"))
        .expect("first retry MIME");
    let message_ids = |mime: &[u8]| {
        mime.split(|byte| *byte == b'\n')
            .filter(|line| line.starts_with(b"Message-ID: "))
            .map(<[u8]>::to_vec)
            .collect::<Vec<_>>()
    };
    let generation = 91;
    let operation = backend::curl_backend::ready_operation(
        generation,
        Err(backend::curl_backend::MailFailure::for_test(
            backend::curl_backend::MailFailureKind::DeliveryUncertain,
        )),
    );
    state.mail_generation = generation;
    state.mail_intent = Some(MailIntent::SubmitOutbox {
        config,
        pending_id: pending_id.clone(),
    });
    state.mail_cancel = Some((generation, operation.cancel_handle()));
    state.mail_discard_generation = Some(generation);

    drop(state.complete_mail_operation(
        generation,
        Err(backend::curl_backend::MailFailure::for_test(
            backend::curl_backend::MailFailureKind::DeliveryUncertain,
        )),
    ));

    assert!(state.pending_send.as_ref().is_some_and(|pending| {
        pending.id == pending_id && pending.subject == "uncertain delivery"
    }));
    assert!(!state.compose.open);
    assert!(state.held_send().is_some_and(|hold| {
        let notice = &hold.notice;
        hold.pending_id == pending_id
            && notice.title == "The message may have been sent"
            && notice.body.contains("Sending was interrupted")
            && notice.retryable
            && notice.can_cancel_outbox
    }));
    for online in [false, true] {
        let task = state.update(Message::NetworkAvailable(online));
        apply_task(&mut state, task);
    }
    assert!(state.held_send().is_some());
    let retry_mime = state
        .attachment_store
        .outgoing_mime_bytes(state.pending_send.as_ref().expect("retained Outbox item"))
        .expect("retry MIME");
    let first_ids = message_ids(&first_mime);
    let retry_ids = message_ids(&retry_mime);
    assert_eq!(first_ids.len(), 1);
    assert_eq!(retry_ids, first_ids);
}

#[test]
fn mail_backend_cancelled_failed_outbox_returns_to_draft_without_sent_copy() {
    let mut state = production_state_for_mail_backend();
    let credentials =
        std::sync::Arc::new(enzui_services::credential_store::MemoryCredentialStore::new());
    let backend = std::sync::Arc::new(RetryMailBackend::default());
    let config = loopback_account_config("acct-cancel");
    let outcome = iced::futures::executor::block_on(credentials.set(
        State::credential_key(&config),
        Secret::new(b"generated-password".to_vec()),
    ));
    assert_eq!(outcome, CredentialOutcome::Stored);
    state.credential_store = CredentialStoreHandle(credentials);
    state.credential_store_ready = true;
    state.mail_backend = backend;
    state.store.accounts.push(account_from_config(config));
    state.active_account_id = "acct-cancel".to_owned();
    state.compose.open = true;
    state.compose.from_account_id = "acct-cancel".to_owned();
    state.compose.to = "recipient@example.com".to_owned();
    state.compose.subject = "cancel me".to_owned();

    let queue = state.update(Message::SendCompose);
    assert_eq!(apply_task(&mut state, queue), 0);
    let sent_before = sent_count(&state);
    assert!(state.pending_send.is_some());

    let (deadline, _) = state.undo_send_expiry.armed().expect("undo deadline");
    let first_attempt = state.update(Message::Toast(ToastEvent::Tick(deadline)));
    let mut backend_tasks = vec![first_attempt];
    while state.mail_cancel.is_none() {
        assert!(!backend_tasks.is_empty());
        backend_tasks = std::mem::take(&mut backend_tasks)
            .into_iter()
            .flat_map(|task| apply_task_wave(&mut state, task))
            .collect();
    }
    let active_generation = state.mail_generation;
    assert!(state.mail_cancel.is_some());

    let stale = state.update(Message::MailOperationFinished(
        active_generation.wrapping_sub(1),
        Ok(backend::curl_backend::MailOperationOutput::Submitted),
    ));
    assert_eq!(apply_task(&mut state, stale), 0);
    assert!(state.pending_send.is_some());
    assert_eq!(sent_count(&state), sent_before);

    let cancel = state.update(Message::CancelMailOperation);
    assert_eq!(apply_task(&mut state, cancel), 0);
    for task in backend_tasks {
        assert_eq!(apply_task(&mut state, task), 0);
    }
    assert!(state.pending_send.is_none());
    assert!(state.compose.open);
    assert_eq!(state.compose.subject, "cancel me");
    assert!(state.store.messages.iter().any(|message| {
        message.subject == "cancel me"
            && matches!(
                &message.location,
                MessageLocation::Mailbox(MailboxKind::Drafts)
            )
    }));
    assert!(state.local_state_is_published());
    assert_eq!(sent_count(&state), sent_before);

    let repeated_cancel = state.update(Message::CancelMailOperation);
    assert_eq!(apply_task(&mut state, repeated_cancel), 0);
    assert!(state.pending_send.is_none());
    assert_eq!(sent_count(&state), sent_before);

    let close = state.update(Message::WindowCloseResolved(Some(
        iced::window::Id::unique(),
    )));
    assert_eq!(apply_close_task(&mut state, close), 1);
    assert!(state.close_committed);
}

#[test]
fn a_restart_never_sends_an_unconfirmed_message_by_itself() {
    let storage = enzui_iced_core::persist::InMemoryBackend::new();
    let boot = || {
        let (mut state, _) =
            State::boot_for_test_with_local_state(crate::local_state::store_on(&storage), false);
        let credentials =
            std::sync::Arc::new(enzui_services::credential_store::MemoryCredentialStore::new());
        let stored = iced::futures::executor::block_on(credentials.set(
            State::credential_key(&loopback_account_config("acct-restart")),
            Secret::new(b"generated-password".to_vec()),
        ));
        assert_eq!(stored, CredentialOutcome::Stored);
        state.credential_store = CredentialStoreHandle(credentials);
        state.credential_store_ready = true;
        let backend = std::sync::Arc::new(RetryMailBackend::default());
        state.mail_backend =
            std::sync::Arc::<crate::reducer_tests::RetryMailBackend>::clone(&backend);
        (state, backend)
    };

    let (mut state, _) = boot();
    state
        .store
        .accounts
        .push(account_from_config(loopback_account_config("acct-restart")));
    state.active_account_id = "acct-restart".to_owned();
    state.compose.open = true;
    state.compose.from_account_id = "acct-restart".to_owned();
    state.compose.to = "recipient@example.com".to_owned();
    state.compose.subject = "sent once".to_owned();
    let queue = state.update(Message::SendCompose);
    apply_task(&mut state, queue);
    let toast = state.pending_undo_toast.expect("undo toast");
    let mut tasks = vec![state.update(Message::Toast(ToastEvent::Action(
        toast.id,
        SEND_NOW_ACTION.into(),
    )))];
    // The process ends while the server has the message.
    while state.mail_cancel.is_none() {
        assert!(!tasks.is_empty());
        tasks = std::mem::take(&mut tasks)
            .into_iter()
            .flat_map(|task| apply_task_wave(&mut state, task))
            .collect();
    }
    drop((tasks, state));

    let (mut state, backend) = boot();
    let submits = || backend.submits.load(std::sync::atomic::Ordering::Relaxed);
    assert!(state.pending_undo_toast.is_none());
    assert!(state.held_send().is_some_and(|hold| hold.notice.retryable));
    state.store.mark_dirty();
    let save = state.save_local_state();
    apply_task(&mut state, save);
    assert_eq!(submits(), 0);

    let retry = state.update(Message::RetryHeldSend);
    apply_task(&mut state, retry);
    assert_eq!(submits(), 1);
    // This attempt never reached the server; the first one still may have.
    assert!(
        state
            .pending_send
            .as_ref()
            .is_some_and(|pending| pending.attempted)
    );
}

#[test]
fn closing_sends_the_waiting_message_first_and_stays_open_when_it_cannot() {
    let mut state = production_state_for_mail_backend();
    let config = loopback_account_config("acct-close");
    let credentials =
        std::sync::Arc::new(enzui_services::credential_store::MemoryCredentialStore::new());
    let stored = iced::futures::executor::block_on(credentials.set(
        State::credential_key(&config),
        Secret::new(b"generated-password".to_vec()),
    ));
    assert_eq!(stored, CredentialOutcome::Stored);
    state.credential_store = CredentialStoreHandle(credentials);
    state.credential_store_ready = true;
    let backend = std::sync::Arc::new(RetryMailBackend::default());
    state.mail_backend = std::sync::Arc::<crate::reducer_tests::RetryMailBackend>::clone(&backend);
    state.store.accounts.push(account_from_config(config));
    state.active_account_id = "acct-close".to_owned();
    state.compose.open = true;
    state.compose.from_account_id = "acct-close".to_owned();
    state.compose.to = "recipient@example.com".to_owned();
    state.compose.subject = "before the window closes".to_owned();
    let queue = state.update(Message::SendCompose);
    apply_task(&mut state, queue);
    assert!(state.pending_undo_toast.is_some());
    let submits = || backend.submits.load(std::sync::atomic::Ordering::Relaxed);

    let close = state.update(Message::WindowCloseResolved(Some(
        iced::window::Id::unique(),
    )));
    assert_eq!(apply_task(&mut state, close), 0);
    assert_eq!(submits(), 1);
    let tick = state.advance_close_settlement(std::time::Instant::now());
    assert_eq!(apply_task(&mut state, tick), 0);
    assert!(state.close_problem().is_some());
    assert!(state.pending_send.is_some());

    let retry = state.update(Message::RetryCloseSettlement);
    // What a long send leaves to save has time after it.
    let late = std::time::Instant::now() + CLOSE_DRAIN_TIMEOUT * 2;
    let _ = state.advance_close_settlement(late);
    assert!(
        state
            .close_settlement
            .as_ref()
            .is_some_and(|close| close.deadline > late)
    );
    assert_eq!(apply_close_task(&mut state, retry), 1);
    assert_eq!(submits(), 2);
    assert!(state.pending_send.is_none());
}

#[test]
fn a_change_and_a_message_that_failed_offline_go_out_once_the_server_answers() {
    let mut state = production_state_for_mail_backend();
    let config = loopback_account_config("acct-offline");
    let credentials =
        std::sync::Arc::new(enzui_services::credential_store::MemoryCredentialStore::new());
    let stored = iced::futures::executor::block_on(credentials.set(
        State::credential_key(&config),
        Secret::new(b"generated-password".to_vec()),
    ));
    assert_eq!(stored, CredentialOutcome::Stored);
    state.credential_store = CredentialStoreHandle(credentials);
    state.credential_store_ready = true;
    state.mail_backend = std::sync::Arc::new(RetryMailBackend::default());
    let mut message = model::fixture::seed()
        .messages
        .into_iter()
        .next()
        .expect("generated message");
    message.id = "imap-acct-offline-archive-71-9".to_owned();
    message.account_id = config.id.clone();
    message.location = MessageLocation::Mailbox(MailboxKind::Archive);
    state.store.messages.push(message.clone());
    state
        .store
        .accounts
        .push(account_from_config(config.clone()));
    state.active_account_id = config.id.clone();
    state.perform_move(&[message.id], MailboxKind::Trash);
    state.held_mutations.clear();
    let save = state.save_local_state();
    apply_task(&mut state, save);
    assert!(state.mail_retry_at.is_some());

    state.compose.open = true;
    state.compose.from_account_id = config.id.clone();
    state.compose.to = "recipient@example.com".to_owned();
    state.compose.subject = "delivered".to_owned();
    let queue = state.update(Message::SendCompose);
    apply_task(&mut state, queue);
    let toast = state.pending_undo_toast.expect("undo toast");
    let send = state.update(Message::Toast(ToastEvent::Action(
        toast.id,
        SEND_NOW_ACTION.into(),
    )));
    apply_task(&mut state, send);
    assert!(
        state
            .held_send()
            .is_some_and(|hold| hold.retry_at.is_some())
    );

    let online = std::sync::Arc::new(SuccessfulMailBackend::default());
    state.mail_backend =
        std::sync::Arc::<crate::reducer_tests::SuccessfulMailBackend>::clone(&online);
    let sync = state.queue_mailbox_sync(config, MailboxKind::Inbox);
    apply_task(&mut state, sync);
    let calls = online.calls.lock().expect("mail calls lock").clone();
    let count = |name| calls.iter().filter(|call| **call == name).count();
    assert_eq!((count("mutate"), count("submit")), (1, 1), "{calls:?}");
    assert!(state.pending_server_mutations.is_empty());
    assert!(state.pending_send.is_none());
}

#[test]
fn every_account_is_fetched_although_one_cannot_sign_in() {
    let mut state = production_state_for_mail_backend();
    let credentials = enzui_services::credential_store::MemoryCredentialStore::new();
    for id in ["acct-one", "acct-signed-out", "acct-two", "acct-three"] {
        let config = loopback_account_config(id);
        if id != "acct-signed-out" {
            let stored = iced::futures::executor::block_on(credentials.set(
                State::credential_key(&config),
                Secret::new(b"generated-password".to_vec()),
            ));
            assert_eq!(stored, CredentialOutcome::Stored);
        }
        state.store.accounts.push(account_from_config(config));
    }
    let backend = std::sync::Arc::new(SuccessfulMailBackend::default());
    state.mail_backend =
        std::sync::Arc::<crate::reducer_tests::SuccessfulMailBackend>::clone(&backend);
    let start = state.update(Message::CredentialStoreReady(CredentialStoreHandle(
        std::sync::Arc::new(credentials),
    )));
    apply_task(&mut state, start);
    let calls = backend.calls.lock().expect("mail calls lock").clone();
    assert_eq!(calls, ["sync"; 3]);
    assert!(state.mail_notice.is_some());
}
