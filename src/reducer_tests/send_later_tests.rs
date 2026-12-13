use super::*;
use crate::model::sidebar_layout::SmartMailboxKind;
use crate::model::snooze::SnoozePreset;
use crate::model::types::MessageDate;

fn at(day: u32, hour: u32) -> MessageDate {
    MessageDate {
        year: 2026,
        month: 10,
        day,
        minute: hour * 60,
    }
}

fn clock(state: &mut State, now: MessageDate) {
    state.local_clock = std::sync::Arc::new(crate::local_clock::FixedLocalClock::new(now));
}

fn scheduled(state: &mut State) -> String {
    let _ = state.update(Message::OpenCompose(model::compose::ComposeMode::New));
    state.compose.to = "someone@example.com".to_owned();
    state.compose.subject = "Later".to_owned();
    state.compose.body = "Sent while you slept".to_owned();
    state.sync_body_editor();
    let _ = state.schedule_send(SnoozePreset::Tomorrow);
    state
        .store
        .messages
        .iter()
        .find(|m| m.send_at.is_some())
        .map(|m| m.id.clone())
        .expect("a scheduled draft")
}

fn open_custom_schedule(state: &mut State) {
    let _ = state.update(Message::OpenSchedule);
}

fn compose_ready(state: &mut State) {
    let _ = state.update(Message::OpenCompose(model::compose::ComposeMode::New));
    state.compose.to = "someone@example.com".into();
    state.compose.subject = "Exact scheduled time".into();
    state.compose.body = "Ready for later".into();
    state.sync_body_editor();
}

#[test]
fn deleting_a_scheduled_message_keeps_it_in_trash_and_never_sends_it() {
    let (mut state, _) = State::boot_for_test();
    clock(&mut state, at(7, 22));
    let id = scheduled(&mut state);
    let _ = state.update(Message::MailAction(
        crate::mail_actions::MailAction::Delete,
        crate::mail_actions::ActionTarget::Message {
            message_id: id.clone(),
        },
    ));
    assert!(
        state
            .store
            .conversations_for(&SidebarSelection::AccountMailbox {
                account_id: "icloud".into(),
                mailbox: MailboxKind::Trash
            })
            .iter()
            .any(|c| c.message_ids.contains(&id))
    );
    assert!(
        state
            .store
            .conversations_for(&SidebarSelection::SmartMailbox(SmartMailboxKind::Scheduled))
            .is_empty()
    );
    clock(&mut state, at(9, 12));
    let _ = state.update(Message::SnoozeWake);
    assert!(state.pending_send.is_none());
}
