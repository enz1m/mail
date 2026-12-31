//! Attachment receipt ownership until private staging completes.

use enzui_iced_widgets::file_drop::{DragAction, FileDrop};
use iced::Task;

use crate::{AttachmentRetry, Message, State};

#[derive(Debug, Clone)]
pub(crate) enum Event {
    Received(u64, FileDrop),
}

#[derive(Default)]
pub(crate) struct NativeDrop {
    pending: Option<(u64, FileDrop)>,
}

impl NativeDrop {
    pub(crate) fn take_pending(&mut self, generation: u64) -> Option<FileDrop> {
        if self
            .pending
            .as_ref()
            .is_some_and(|(current, _)| *current == generation)
        {
            self.pending.take().map(|(_, receipt)| receipt)
        } else {
            None
        }
    }
}

impl State {
    pub(crate) fn accepts_attachment_drop(&self) -> bool {
        self.compose.open
            && !self.close_committed
            && self.close_settlement.is_none()
            && self.attachment_stage_inflight == 0
            && !self.attach_chooser.is_pending()
    }

    pub(crate) fn native_drop_event(&mut self, event: Event) -> Task<Message> {
        let Event::Received(generation, receipt) = event;
        if !self.accepts_attachment_drop()
            || generation != self.attachment_picker_generation
            || receipt
                .action()
                .is_some_and(|action| action != DragAction::Copy)
            || receipt.paths().is_empty()
        {
            return Task::none();
        }
        let paths = receipt.paths().to_vec();
        // Only current-generation private staging may acknowledge source custody.
        self.native_drop.pending = Some((generation, receipt));
        self.stage_compose_attachments(paths)
    }

    pub(crate) fn stage_compose_attachments(
        &mut self,
        paths: Vec<std::path::PathBuf>,
    ) -> Task<Message> {
        self.attachment_stage_inflight = self.attachment_stage_inflight.saturating_add(1);
        self.stage_attachments_task(AttachmentRetry::Stage {
            generation: self.attachment_picker_generation,
            paths,
            existing_count: self.compose.attachments.len(),
            existing_bytes: self.attached_bytes(),
        })
    }

    fn attached_bytes(&self) -> u64 {
        self.compose
            .attachments
            .iter()
            .fold(0_u64, |total, attachment| {
                total.saturating_add(attachment.size)
            })
    }

    /// The editor pastes text itself, so a picture counts only when there is no text.
    pub(crate) fn paste_picture(&self) -> Task<Message> {
        if !self.accepts_attachment_drop() {
            return Task::none();
        }
        let generation = self.attachment_picker_generation;
        iced::clipboard::read_text().then(move |text| {
            if text.is_ok_and(|text| !text.is_empty()) {
                return Task::none();
            }
            iced::clipboard::read_image()
                .map(move |picture| Message::PicturePasted(generation, picture.ok()))
        })
    }

    pub(crate) fn picture_pasted(
        &mut self,
        generation: u64,
        picture: Option<iced::advanced::clipboard::Image>,
    ) -> Task<Message> {
        let Some(picture) = picture else {
            return Task::none();
        };
        if !self.accepts_attachment_drop() || generation != self.attachment_picker_generation {
            return Task::none();
        }
        self.attachment_stage_inflight = self.attachment_stage_inflight.saturating_add(1);
        self.stage_attachments_task(AttachmentRetry::Picture {
            generation,
            picture,
            existing_count: self.compose.attachments.len(),
            existing_bytes: self.attached_bytes(),
        })
    }
}

// The document portal must be able to resolve the backing file outside
// Flatpak's private temporary filesystem.
fn staging_directory(cache: Option<&std::path::Path>) -> std::io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    let mut builder = tempfile::Builder::new();
    builder
        .prefix("enz-mail-drag-")
        .permissions(std::fs::Permissions::from_mode(0o700));
    match cache {
        Some(root) if root.is_absolute() => builder.tempdir_in(root),
        Some(_) => Err(std::io::ErrorKind::InvalidInput.into()),
        None => builder.tempdir(),
    }
}

pub(crate) fn attachment_source<'a>(
    content: iced::Element<'a, crate::Message>,
    store: &crate::attachment_store::AttachmentStore,
    attachment: &crate::model::types::Attachment,
) -> iced::Element<'a, crate::Message> {
    if attachment.payload_ref().is_none() {
        return content;
    }
    let store = store.clone();
    let source_key = (attachment.payload_ref(), attachment.name.clone());
    let attachment = attachment.clone();
    enzui_iced_widgets::file_drag::enz_file_drag_source_with(content, move |cancel| {
        if cancel.is_terminal() {
            return Err("Drag cancelled".into());
        }
        let cache = if std::path::Path::new("/.flatpak-info").exists() {
            Some(std::path::PathBuf::from(
                std::env::var_os("XDG_CACHE_HOME").ok_or("Missing application cache")?,
            ))
        } else {
            None
        };
        let directory = staging_directory(cache.as_deref()).map_err(|error| error.to_string())?;
        let path = directory
            .path()
            .join(crate::attachment_store::bounded_display_name(
                &attachment.name,
            ));
        store
            .export(&attachment, &path)
            .map_err(|error| format!("{error:?}"))?;
        if cancel.is_terminal() {
            return Err("Drag cancelled".into());
        }
        let files = enzui_iced_widgets::file_drag::PreparedFiles::owned(vec![path], directory);
        Ok(if cache.is_some() {
            files.portal_only()
        } else {
            files
        })
    })
    .key(source_key)
    .allows_captured_press(true)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn private_attachment_staging_lives_until_source_completion() {
        let cache = tempfile::tempdir().unwrap();
        let directory = staging_directory(Some(cache.path())).unwrap();
        let path = directory.path().join("letter.txt");
        assert!(path.starts_with(cache.path()));
        assert_eq!(
            directory.path().metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
        std::fs::write(&path, "sample").unwrap();
        let export =
            enzui_iced_widgets::file_drag::PreparedFiles::owned(vec![path.clone()], directory)
                .portal_only();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "sample");
        drop(export);
        assert!(!path.exists());
        assert!(staging_directory(Some(std::path::Path::new("relative"))).is_err());
    }
}
