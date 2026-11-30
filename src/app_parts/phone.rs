// Phone-only reducer arm: the system Back.

use super::*;

impl State {
    /// Phone: the system back gesture (`Message::PhoneBack`)
    pub(crate) fn phone_back(&mut self) -> Task<Message> {
        // the in-app file chooser (Attach…) closes first, as its Cancel
        if self.attach_chooser.fallback_is_open() {
            return self.update(Message::AttachFallback(
                enzui_iced_widgets::file_chooser::FallbackEvent::Cancel,
            ));
        }
        use enzui_iced_core::modal::DismissCause;
        use enzui_iced_widgets::confirm_dialog::ConfirmDialogEvent;
        use enzui_iced_widgets::modal_host::ModalHostEvent;
        // the topmost transient first: a context menu, the sender menu, an overflow
        // menu, the search suggestions
        if self.context_menu.is_open() {
            self.context_menu.close();
            return Task::none();
        }
        if self.sender_menu_state.is_open() {
            self.sender_menu_state
                .close(enzui_iced_core::menu_model::CloseCause::Host);
            self.sender_menu_target = None;
            return Task::none();
        }
        if self.titlebar_overflow_open {
            return self.update(Message::CloseTitlebarOverflow);
        }
        if self.mailbox_overflow_open {
            return self.update(Message::CloseMailboxOverflow);
        }
        if let Some(target) = self.reader_overflow_target.clone() {
            return self.update(Message::CloseReaderOverflow(target));
        }
        if self.compose_overflow_open {
            return self.update(Message::CloseComposeOverflow);
        }
        if self.search_open {
            return self.update(Message::SearchDismissed);
        }
        // then a confirmation is cancelled (open link, empty Trash/Junk, block sender,
        // move / snooze pickers)
        if self.open_url_focus.is_some() {
            return self.update(Message::OpenUrlDialogEvent(ModalHostEvent::Dismissed(
                DismissCause::Escape,
            )));
        }
        if self.bulk.pending_empty.is_some() {
            return self.update(Message::ConfirmEmptyEvent(ConfirmDialogEvent::Resolved(
                DismissCause::Escape,
            )));
        }
        if self.pending_block_sender.is_some() {
            return self.update(Message::ConfirmBlockSender(ConfirmDialogEvent::Resolved(
                DismissCause::Escape,
            )));
        }
        if !self.pending_move_targets.is_empty() {
            return self.update(Message::CancelMessageMove);
        }
        if !self.pending_snooze_targets.is_empty() {
            return self.update(Message::CancelSnooze);
        }
        // the settings sheet (over everything) goes back like its own buttons: a page to
        // the page list, the list closes the sheet
        if self.settings.open {
            // the deepest level first, as the sheet's own Back button: an Add Account step
            // or an account's details, then a page, then the sheet itself
            let page = self.settings.page(&self.store);
            let back = crate::settings_view::settings_back_message(&page).unwrap_or(
                if self.settings.stacked_tab_open {
                    Message::SettingsStackedBack
                } else {
                    Message::CloseSettings
                },
            );
            return self.update(back);
        }
        // the composer closes like its own back button (saving an edited draft); a message
        // goes back to the list; at the list the system leaves the app
        // the schedule-send editor closes before the composer under it
        if self.schedule_editor.is_some() {
            return self.update(Message::ScheduleDialog(ModalHostEvent::Dismissed(
                DismissCause::Escape,
            )));
        }
        if self.compose.open {
            let save = self.compose.can_save_draft()
                && (self.compose.is_user_edited() || self.compose.editing_draft_id.is_some());
            return self.update(if save {
                Message::SaveDraft
            } else {
                Message::CloseCompose
            });
        }
        // a multi-selection clears, the sidebar drawer closes, a message goes back to the
        // list, then a search is cleared
        if !self.row_selection.is_empty() {
            return self.update(Message::ClearSelection);
        }
        let before = self.nav;
        self.nav.dismiss_overlay();
        if self.nav != before {
            return Task::none();
        }
        if self.narrow_nav.pane() == crate::model::layout::NarrowPane::Detail {
            self.narrow_nav.on_back();
            return Task::none();
        }
        if !self.search_query.is_empty() {
            return self.update(Message::SearchCleared);
        }
        Task::none()
    }
}
