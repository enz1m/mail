//! Reply threading identities and quoted recipient names.

use super::*;

#[test]
fn replies_name_the_real_message_id_and_reply_all_keeps_quoted_commas() {
    let mut state = boot_state();
    let account = state.store.accounts[0].clone();
    let mut original = model::fixture::seed().messages[0].clone();
    original.id = "imap-local-9-7".to_owned();
    original.account_id = account.id.clone();
    original.sender_name = "Sender".to_owned();
    original.sender_email = "sender@example.invalid".to_owned();
    original.to = vec![
        "\"Doe, Jane\" <jane@example.invalid>".to_owned(),
        account.email.clone(),
    ];
    original.cc = vec!["another@example.invalid".to_owned()];
    original.message_id = Some("<original@example.com>".to_owned());
    original.in_reply_to = Some("<root@example.com>".to_owned());
    original.references = vec!["<root@example.com>".to_owned()];
    state.store.messages.push(original.clone());

    let _ = state.update(Message::OpenCompose(ComposeMode::ReplyAll(
        original.id.clone(),
    )));
    assert_eq!(
        state.compose.in_reply_to.as_deref(),
        Some("<original@example.com>")
    );
    assert_eq!(
        state.compose.references,
        ["<root@example.com>", "<original@example.com>"]
    );
    assert_eq!(
        state.compose.cc,
        "\"Doe, Jane\" <jane@example.invalid>, another@example.invalid"
    );
    assert!(state.compose.can_send());
    let _ = state.update(Message::SendCompose);
    let pending = state.pending_send.as_ref().expect("queued reply");
    assert_eq!(
        pending.smtp_envelope_recipients().expect("valid envelope"),
        [
            "sender@example.invalid",
            "jane@example.invalid",
            "another@example.invalid"
        ]
    );

    let mut reply = original.clone();
    reply.id = "sent-reply".to_owned();
    reply.message_id = Some("<reply@example.com>".to_owned());
    reply.in_reply_to = Some("<original@example.com>".to_owned());
    reply.references = vec![
        "<root@example.com>".to_owned(),
        "<original@example.com>".to_owned(),
    ];
    let conversations = model::thread_messages(&[&original, &reply]);
    assert_eq!(conversations.len(), 1);
    assert_eq!(conversations[0].message_ids.len(), 2);
}
