use crate::{Message, State as Mail};
use enzui_ai::text::Kind;
use enzui_iced_widgets::{
    button::{ButtonKind, ButtonSize, enz_button},
    enz_text::enz_text,
    flow::enz_flow,
    rich_edit::{
        RichEditController, RichEditDocument, sync_content_cursor_from_controller,
        sync_selection_from_content, to_html,
    },
    scroll_view::enz_scroll_view,
    surface_stack::SpaceToken,
};
use iced::{Element, Task, task::Handle, widget::column};
use std::ops::Range;

const MAX_TEXT_BYTES: usize = 8192;

#[derive(Clone, Debug)]
pub(crate) enum Action {
    Toggle,
    Transform(Kind),
    Summarize,
    Done(u64, Result<String, String>),
    Accept,
    Dismiss,
}

enum Target {
    Draft {
        generation: u64,
        format: crate::model::compose::ComposeFormat,
        original: String,
        range: Range<usize>,
    },
    Thread(String),
}

struct Request {
    target: Target,
    result: Option<Result<String, String>>,
    task: Option<Handle>,
}

#[derive(Default)]
pub(crate) struct State {
    expanded: bool,
    parent_exports: Option<enzui_iced_widgets::export_pool::ExportPoolOwner>,
    serial: u64,
    request: Option<Request>,
}

impl Mail {
    pub(crate) fn reconcile_writing_tools(&mut self) {
        let valid =
            self.writing_tools
                .request
                .as_ref()
                .is_none_or(|request| match &request.target {
                    Target::Draft {
                        generation,
                        format,
                        original,
                        ..
                    } => {
                        self.compose.open
                            && self.compose_generation == *generation
                            && self.compose.format == *format
                            && self.compose.body == *original
                    }
                    Target::Thread(id) => {
                        !self.compose.open && self.selected_conversation.as_ref() == Some(id)
                    }
                });
        if !valid {
            self.writing_tools.request = None;
        }
        if !self.compose.open {
            self.writing_tools.expanded = false;
        }
    }

    pub(crate) fn update_writing_tools(&mut self, action: Action) -> Task<Message> {
        self.reconcile_writing_tools();
        match action {
            Action::Toggle => self.writing_tools.expanded = !self.writing_tools.expanded,
            Action::Dismiss => self.writing_tools.request = None,
            Action::Transform(kind) if self.compose.open => {
                let original = self.compose.body.clone();
                let mut selection = if self.compose.format.is_rich() {
                    self.rich_controller.selection()
                } else {
                    let mut controller =
                        RichEditController::new(RichEditDocument::from_plain(&original));
                    sync_selection_from_content(&mut controller, &self.body_editor);
                    controller.selection()
                };
                if selection.is_empty() {
                    selection = 0..original.len();
                }
                let Some(text) = original.get(selection.clone()).map(str::to_owned) else {
                    return Task::none();
                };
                let target = Target::Draft {
                    generation: self.compose_generation,
                    format: self.compose.format,
                    original,
                    range: selection,
                };
                return self.start_writing_request(target, text, kind);
            }
            Action::Summarize if !self.compose.open => {
                let Some(id) = self.selected_conversation.clone() else {
                    return Task::none();
                };
                let Some(messages) = crate::view::focused_messages(self) else {
                    return Task::none();
                };
                let mut source = String::new();
                for message in messages {
                    if !message.body_state.is_complete() {
                        return self
                            .writing_error(Target::Thread(id), "Some messages are incomplete.");
                    }
                    if [
                        message.sender_name.len(),
                        message.subject.len(),
                        message.body.len(),
                        16,
                    ]
                    .into_iter()
                    .sum::<usize>()
                        > MAX_TEXT_BYTES.saturating_sub(source.len())
                    {
                        return self.writing_error(
                            Target::Thread(id),
                            "The thread is too long to summarize.",
                        );
                    }
                    source.push_str(&format!(
                        "From: {}\nSubject: {}\n{}\n\n",
                        message.sender_name, message.subject, message.body
                    ));
                }
                return self.start_writing_request(Target::Thread(id), source, Kind::Summarize);
            }
            Action::Done(serial, result) if serial == self.writing_tools.serial => {
                if let Some(request) = &mut self.writing_tools.request {
                    request.task = None;
                    request.result = Some(result);
                }
            }
            Action::Accept => {
                let Some(Request {
                    target: Target::Draft { range, .. },
                    result: Some(Ok(text)),
                    ..
                }) = self.writing_tools.request.take()
                else {
                    return Task::none();
                };
                if self.compose.format.is_rich() {
                    self.rich_controller.set_selection(range);
                    self.rich_controller.insert(&text);
                    self.compose.body = self.rich_controller.document().text().to_owned();
                    self.compose.body_html = Some(to_html(self.rich_controller.document()));
                    self.rich_editor =
                        iced::widget::text_editor::Content::with_text(&self.compose.body);
                    sync_content_cursor_from_controller(
                        &self.rich_controller,
                        &mut self.rich_editor,
                    );
                } else {
                    use iced::widget::text_editor::{Action as EditorAction, Edit};
                    let mut controller =
                        RichEditController::new(RichEditDocument::from_plain(&self.compose.body));
                    controller.set_selection(range);
                    sync_content_cursor_from_controller(&controller, &mut self.body_editor);
                    self.body_editor
                        .perform(EditorAction::Edit(Edit::Paste(std::sync::Arc::new(text))));
                    self.compose.body = self.body_editor.text();
                }
                return iced::widget::operation::focus(crate::compose_view::compose_body_id());
            }
            _ => {}
        }
        Task::none()
    }

    fn writing_error(&mut self, target: Target, error: &str) -> Task<Message> {
        self.writing_tools.serial = self.writing_tools.serial.wrapping_add(1);
        self.writing_tools.request = Some(Request {
            target,
            result: Some(Err(crate::l10n::tr(error))),
            task: None,
        });
        Task::none()
    }

    fn start_writing_request(&mut self, target: Target, text: String, kind: Kind) -> Task<Message> {
        if text.trim().is_empty() {
            return self.writing_error(target, "There is no text to transform.");
        }
        if text.len() > MAX_TEXT_BYTES {
            return self.writing_error(target, "Select a shorter passage for Writing Tools.");
        }
        self.writing_tools.serial = self.writing_tools.serial.wrapping_add(1);
        let serial = self.writing_tools.serial;
        let text: std::sync::Arc<str> = text.into();
        let task = if std::path::Path::new("/.flatpak-info").exists() {
            with_parent(
                &mut self.writing_tools.parent_exports,
                serial,
                move |parent| match parent {
                    Some(parent) => writing_task(serial, text.clone(), kind, Some(parent)),
                    None => Task::done(Message::WritingTools(Action::Done(
                        serial,
                        Err(crate::l10n::tr("The AI permission prompt could not open.")),
                    ))),
                },
            )
        } else {
            writing_task(serial, text, kind, None)
        };
        let (task, handle) = task.abortable();
        self.writing_tools.request = Some(Request {
            target,
            result: None,
            task: Some(handle.abort_on_drop()),
        });
        task
    }
}

fn writing_task(
    serial: u64,
    text: std::sync::Arc<str>,
    kind: Kind,
    parent: Option<enzui_wayland::ParentExport>,
) -> Task<Message> {
    Task::perform(
        async move {
            let options = parent
                .as_ref()
                .map_or_else(enzui_ai::Options::new, |parent| {
                    enzui_ai::Options::new().parent_window(parent.parent_handle().as_str())
                });
            let result = enzui_ai::Client::session()
                .await?
                .transform(&text, kind, options)
                .await?
                .result()
                .await;
            drop(parent);
            result
        },
        move |result| {
            Message::WritingTools(Action::Done(
                serial,
                result
                    .map(|value| value.text)
                    .map_err(writing_error_message),
            ))
        },
    )
}

fn writing_error_message(error: enzui_ai::Error) -> String {
    use enzui_ai::Error;
    let message = match error {
        Error::Unavailable | Error::NotInstalled { .. } => {
            "Writing Tools requires a local text model in Settings."
        }
        Error::Busy { .. } => "Local AI is busy. Try again in a moment.",
        Error::Cancelled => "Writing Tools cancelled.",
        Error::Disabled => "Writing Tools is disabled in Settings.",
        Error::Denied => "Writing Tools access was denied.",
        Error::TooLarge(_) => "The text exceeds the local model’s limits.",
        _ => "Writing Tools could not complete the request.",
    };
    crate::l10n::tr(message)
}

fn button(label: &str, action: Action) -> Element<'static, Message> {
    enz_button(crate::l10n::tr(label), Message::WritingTools(action))
        .kind(ButtonKind::Quiet)
        .size(ButtonSize::Sm)
        .into()
}

fn preview(request: &Request, is_draft: bool) -> Element<'_, Message> {
    let (label, text) = match &request.result {
        Some(Ok(text)) => (
            if is_draft {
                "Writing Tools preview"
            } else {
                "Thread summary"
            },
            Some(text.as_str()),
        ),
        Some(Err(error)) => ("Writing Tools", Some(error.as_str())),
        None => ("Working…", None),
    };
    let mut panel = column![enz_text(crate::l10n::tr(label))].spacing(6);
    if let Some(text) = text {
        panel = panel
            .push(enz_scroll_view(enz_text(text.to_owned())).height(iced::Length::Fixed(110.0)));
    }
    let mut actions = iced::widget::row![button(
        if request.task.is_some() {
            "Cancel"
        } else {
            "Dismiss"
        },
        Action::Dismiss,
    )];
    if is_draft && matches!(request.result, Some(Ok(_))) {
        actions = actions.push(button("Replace text", Action::Accept));
    }
    panel.push(actions).into()
}

pub(crate) fn composer(mail: &Mail) -> Element<'_, Message> {
    if let Some(request) = &mail.writing_tools.request
        && matches!(request.target, Target::Draft { .. })
    {
        return preview(request, true);
    }
    let toggle = button("Writing Tools", Action::Toggle);
    if !mail.writing_tools.expanded {
        return toggle;
    }
    enz_flow()
        .wrap(true)
        .spacing_scale(mail.themes.theme().spacing)
        .gap(SpaceToken::Xs)
        .push(toggle)
        .push(button("Rewrite", Action::Transform(Kind::Rewrite)))
        .push(button("Proofread", Action::Transform(Kind::Proofread)))
        .push(button("Shorter", Action::Transform(Kind::Shorter)))
        .push(button("More formal", Action::Transform(Kind::MoreFormal)))
        .into_element()
}

pub(crate) fn reader(mail: &Mail) -> Element<'_, Message> {
    if let Some(request) = &mail.writing_tools.request
        && matches!(request.target, Target::Thread(_))
    {
        return preview(request, false);
    }
    button("Summarize thread", Action::Summarize)
}

fn with_parent(
    exports: &mut Option<enzui_iced_widgets::export_pool::ExportPoolOwner>,
    generation: u64,
    submit: impl FnMut(Option<enzui_wayland::ParentExport>) -> Task<Message> + Send + Clone + 'static,
) -> Task<Message> {
    let pool = exports
        .get_or_insert_with(|| {
            enzui_iced_widgets::export_pool::ExportPoolOwner::start()
                .unwrap_or_else(|_| enzui_iced_widgets::export_pool::ExportPoolOwner::unavailable())
        })
        .dispatcher();
    iced::window::latest().then(move |window| {
        let mut submit = submit.clone();
        let Some(window) = window else {
            return submit(None);
        };
        enzui_iced_widgets::portal_parent::export_parent_task(
            &pool,
            generation,
            window,
            enzui_iced_core::portal::cancel::PortalCancel::new(),
            std::time::Duration::from_secs(3),
        )
        .then(move |handoff| {
            let export = handoff
                .take()
                .and_then(|settlement| settlement.into_result().ok())
                .and_then(|adoption| match adoption {
                    enzui_wayland::ParentAdoption::Parented { export, .. } => Some(export),
                    _ => None,
                });
            submit(export)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::compose::ComposeMode;

    #[test]
    fn accepting_replaces_the_original_selection() {
        let (mut mail, _) = Mail::boot_for_test();
        let _ = mail.update(Message::OpenCompose(ComposeMode::New));
        mail.compose.body = "Before naïve after".into();
        mail.sync_body_editor();
        let mut controller =
            RichEditController::new(RichEditDocument::from_plain(&mail.compose.body));
        controller.set_selection(7..13);
        sync_content_cursor_from_controller(&controller, &mut mail.body_editor);

        let _ = mail.update(Message::WritingTools(Action::Transform(Kind::Rewrite)));
        let serial = mail.writing_tools.serial;
        let _ = mail.update(Message::WritingTools(Action::Done(
            serial,
            Ok("revised".into()),
        )));
        assert_eq!(mail.compose.body, "Before naïve after");
        let _ = mail.update(Message::WritingTools(Action::Accept));
        assert_eq!(mail.compose.body.trim_end(), "Before revised after");
    }

    #[test]
    fn a_changed_or_closed_draft_rejects_late_output() {
        let (mut mail, _) = Mail::boot_for_test();
        let _ = mail.update(Message::OpenCompose(ComposeMode::New));
        mail.compose.body = "Original".into();
        mail.sync_body_editor();
        let _ = mail.update(Message::WritingTools(Action::Transform(Kind::Rewrite)));
        let serial = mail.writing_tools.serial;
        mail.compose.body = "Changed".into();
        let _ = mail.update(Message::WritingTools(Action::Done(
            serial,
            Ok("Stale".into()),
        )));
        let _ = mail.update(Message::WritingTools(Action::Accept));
        assert_eq!(mail.compose.body, "Changed");
        assert!(mail.writing_tools.request.is_none());
    }
}
