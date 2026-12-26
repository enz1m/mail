use super::*;

#[test]
fn the_picked_from_account_is_the_account_the_send_uses() {
    let mut s = boot_state();

    let mut work = s.store.accounts[0].clone();
    work.id = "work-acct".into();
    work.display_name = s.store.accounts[0].display_name.clone();
    work.email = "danny@work.example.com".into();
    s.store.accounts.push(work);
    assert!(s.store.accounts.len() >= 2);
    let default_id = s.active_account_id.clone();
    let other = s
        .store
        .accounts
        .iter()
        .find(|a| a.id != default_id)
        .expect("a second account")
        .clone();

    let _ = s.update(Message::OpenCompose(ComposeMode::New));
    assert_eq!(s.compose.from_account_id, default_id);

    let _ = s.update(Message::SetComposeFrom(other.id.clone()));
    assert_eq!(s.compose.from_account_id, other.id);

    let _ = s.update(Message::SetComposeFrom("removed-account".into()));
    assert_eq!(s.compose.from_account_id, other.id);

    let _ = s.update(Message::ComposeToEdited("dest@example.com".into()));
    let _ = s.update(Message::SendCompose);
    let pending = s.pending_send.as_ref().expect("a send was queued");
    assert_eq!(pending.account_id, other.id);
    assert_eq!(pending.sender_email, other.email);
    assert_ne!(pending.account_id, default_id);
}
