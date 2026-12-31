use super::*;

#[test]
fn missing_attachment_payload_prevents_pending_send() {
    let mut state = boot_state();
    let _ = state.update(Message::OpenCompose(ComposeMode::New));
    state.compose.to = "recipient@example.com".into();
    state.compose.attachments.push(model::types::Attachment {
        name: "metadata-only.pdf".into(),
        mime: "application/pdf".into(),
        size: 42,
        payload_id: None,
        payload_identity: None,
        content_id: None,
    });

    let _ = state.update(Message::SendCompose);

    assert!(state.pending_send.is_none());
    assert!(state.compose.open);
    assert!(
        state
            .compose_attach_notice
            .as_deref()
            .is_some_and(|notice| notice.contains("not queued"))
    );
}

#[test]
fn orphan_cleanup_waits_for_the_mailbox_state_publication() {
    use enzui_iced_core::modal::DismissCause;
    use enzui_iced_widgets::confirm_dialog::ConfirmDialogEvent;

    let fixture_dir = std::env::temp_dir().join(format!(
        "mail-app-attachment-cleanup-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&fixture_dir);
    std::fs::create_dir_all(&fixture_dir).expect("create cleanup fixture directory");
    let source = fixture_dir.join("retired.txt");
    std::fs::write(&source, b"delete after publish").expect("write cleanup source");

    let mut state = boot_state();
    let attachment = state
        .attachment_store
        .stage_paths(vec![source], 0, 0)
        .expect("stage cleanup payload")
        .remove(0);
    let retained = attachment.clone();
    let message_id = state.store.messages[0].id.clone();
    state.store.messages[0].attachments = vec![attachment];
    state.store.messages[0].has_attachment = true;
    state.store.mark_dirty();
    let task = state.save_local_state();
    let _ = apply_task(&mut state, task);

    let task = state.update(Message::MailAction(
        MailAction::Delete,
        ActionTarget::Message { message_id },
    ));
    let _ = apply_task(&mut state, task);
    let _ = state.update(Message::RequestEmptyMailbox(
        MailboxKind::Trash,
        "icloud".into(),
    ));
    let publication = state.update(Message::ConfirmEmptyEvent(ConfirmDialogEvent::Resolved(
        DismissCause::DefaultAction,
    )));

    let close = state.update(Message::WindowCloseResolved(Some(
        iced::window::Id::unique(),
    )));
    assert_eq!(
        state.attachment_store.read(&retained).unwrap(),
        b"delete after publish"
    );
    let closes = apply_close_task(&mut state, Task::batch([publication, close]));
    assert_eq!(closes, 1);
    assert_eq!(
        state.attachment_store.read(&retained),
        Err(crate::attachment_store::AttachmentFailure::MissingPayload)
    );
    std::fs::remove_dir_all(fixture_dir).expect("remove cleanup fixture directory");
}

#[test]
fn a_pasted_picture_is_attached_to_the_open_message() {
    let mut state = boot_state();
    state.compose.open = true;
    let pixels = [255, 0, 0, 255, 0, 0, 255, 128];
    let picture = iced::advanced::clipboard::Image {
        rgba: pixels.to_vec().into(),
        size: iced::Size::new(2, 1),
    };
    let task = state.update(Message::PicturePasted(
        state.attachment_picker_generation,
        Some(picture),
    ));
    let _ = apply_task(&mut state, task);
    let [attachment] = &state.compose.attachments[..] else {
        panic!("one attachment");
    };
    assert_eq!(attachment.mime, "image/png");
    let png = state.attachment_store.read(attachment).unwrap();
    assert_eq!(
        image::load_from_memory(&png)
            .unwrap()
            .into_rgba8()
            .into_raw(),
        pixels
    );
}

#[test]
fn a_reply_turned_rich_takes_text_at_the_shown_caret() {
    use enzui_iced_widgets::rich_edit::RichEditAction;
    use model::compose::ComposeFormat;
    let mut state = boot_state();
    state.compose.open = true;
    state.compose.format = ComposeFormat::Plain;
    state.compose.body = "\n\n> Quoted".into();
    state.sync_body_editor();
    let _ = state.update(Message::SetComposeFormat(ComposeFormat::Rich));
    let _ = state.update(Message::ComposeRichEditAction(RichEditAction::Paste(
        "Hello".into(),
    )));
    assert_eq!(state.compose.body, "Hello\n\n> Quoted");
}
