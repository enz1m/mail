use super::*;

#[test]
fn address_menus_keep_recipient_identity_and_refuse_replaced_targets() {
    use enzui_iced_core::menu_model::{EntryId, OpenCause};
    use enzui_iced_widgets::menu_button::MenuButtonEvent;
    let mut state = boot_state();
    let id = state.store.messages[0].id.clone();
    state.store.messages[0].to = vec![
        "Recipient <recipient@example.invalid>".into(),
        "xi".into(),
        "xi@".into(),
        "injected@example.invalid\r\nX-Header: value".into(),
    ];
    let contacts = model::recipients::recent_contacts(&state.store);
    assert!(
        contacts
            .iter()
            .any(|contact| contact.email == "recipient@example.invalid")
    );
    assert!(contacts.iter().all(|contact| !matches!(
        contact.email.as_str(),
        "xi" | "xi@" | "injected@example.invalid\r\nx-header: value"
    )));
    assert_eq!(state.store.messages[0].to[1], "xi");
    let _ = state.update(Message::SenderMenuEvent(
        id.clone(),
        None,
        MenuButtonEvent::Open(OpenCause::Pointer),
    ));
    let _ = state.update(Message::SenderMenuEvent(
        id.clone(),
        Some(0),
        MenuButtonEvent::Open(OpenCause::Pointer),
    ));
    let activate = |command| MenuButtonEvent::Activated {
        id: EntryId::new(command),
        check: enzui_iced_core::menu_model::CheckState::None,
    };
    let _ = state.update(Message::SenderMenuEvent(
        id.clone(),
        None,
        activate("compose-to"),
    ));
    assert!(!state.compose.open);
    let _ = state.update(Message::SenderMenuEvent(
        id.clone(),
        Some(9),
        activate("compose-to"),
    ));
    assert!(!state.compose.open);
    state.store.messages[0].to[0] = "Changed <changed@example.invalid>".into();
    let _ = state.update(Message::SenderMenuEvent(
        id.clone(),
        Some(0),
        activate("compose-to"),
    ));
    assert!(!state.compose.open);
    state.store.messages[0].to[0] = "Recipient <recipient@example.invalid>".into();
    let _ = state.update(Message::SenderMenuEvent(
        id.clone(),
        Some(0),
        MenuButtonEvent::Open(OpenCause::Pointer),
    ));
    let _ = state.update(Message::SenderMenuEvent(
        id.clone(),
        Some(0),
        activate("filter-from"),
    ));
    assert_eq!(state.search_query, "recipient@example.invalid");
    let _ = state.update(Message::SenderMenuEvent(
        id.clone(),
        Some(0),
        MenuButtonEvent::Open(OpenCause::Pointer),
    ));
    let _ = state.update(Message::SenderMenuEvent(
        id,
        Some(0),
        activate("compose-to"),
    ));
    assert!(state.compose.open);
    assert_eq!(state.compose.to, "Recipient <recipient@example.invalid>");
}
