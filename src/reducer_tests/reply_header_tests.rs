//! Reply recipients with quoted display names.

use super::*;

#[test]
fn reply_all_keeps_quoted_commas_in_sendable_recipients() {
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
    state.store.messages.push(original.clone());

    let _ = state.update(Message::OpenCompose(ComposeMode::ReplyAll(
        original.id.clone(),
    )));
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
}
