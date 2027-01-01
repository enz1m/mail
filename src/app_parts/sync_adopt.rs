use super::*;

impl State {
    pub(crate) fn imap_server_target(
        message: &model::types::Message,
    ) -> Option<local_state::ServerMutationTarget> {
        if matches!(message.location, model::types::MessageLocation::Folder(_)) {
            return None;
        }
        // An optimistic move changes location before the destination assigns a UID.
        let suffix = message
            .id
            .strip_prefix(&format!("imap-{}-", message.account_id))?;
        let (mailbox, identity) = [
            ("drafts-", MailboxKind::Drafts),
            ("sent-", MailboxKind::Sent),
            ("junk-", MailboxKind::Junk),
            ("trash-", MailboxKind::Trash),
            ("archive-", MailboxKind::Archive),
        ]
        .into_iter()
        .find_map(|(prefix, mailbox)| {
            suffix
                .strip_prefix(prefix)
                .map(|identity| (mailbox, identity))
        })
        .unwrap_or((MailboxKind::Inbox, suffix));
        let (uid_validity, uid) = identity.split_once('-')?;
        let uid_validity = uid_validity
            .parse::<u32>()
            .ok()
            .filter(|value| *value != 0)?;
        let uid = uid.parse::<u32>().ok().filter(|value| *value != 0)?;
        Some(local_state::ServerMutationTarget {
            message_id: message.id.clone(),
            account_id: message.account_id.clone(),
            mailbox,
            uid_validity,
            uid,
        })
    }

    pub(crate) fn sent_copy_failure_notice() -> MailNotice {
        MailNotice {
            title: crate::l10n::tr("Message sent; server copy not saved"),
            body: crate::l10n::tr(
                "The message was sent, but the server’s Sent mailbox could not save a copy. It is still in Sent on this device.",
            ),
            retryable: false,
            can_cancel_outbox: false,
        }
    }

    fn publish_inbound_attachments(
        store: &attachment_store::AttachmentStore,
        mut batch: backend::curl_backend::SyncBatch,
    ) -> Result<backend::curl_backend::SyncBatch, attachment_store::AttachmentFailure> {
        let mut published = Vec::new();
        for fetched in &mut batch.messages {
            if fetched.attachment_completions.len() != fetched.message.attachments.len() {
                let _ = store.remove_payloads(&published);
                return Err(attachment_store::AttachmentFailure::InvalidPayload);
            }
            for (completion, attachment) in fetched
                .attachment_completions
                .iter_mut()
                .zip(&mut fetched.message.attachments)
            {
                if completion.payload_id.is_some()
                    || completion.payload_identity.is_some()
                    || attachment.payload_id.is_some()
                    || attachment.payload_identity.is_some()
                    || u64::try_from(completion.decoded_bytes.len()).unwrap_or(u64::MAX)
                        != attachment.size
                {
                    let _ = store.remove_payloads(&published);
                    return Err(attachment_store::AttachmentFailure::InvalidPayload);
                }
                let mut staged = match store.stage_inbound(
                    &attachment.name,
                    &attachment.mime,
                    &completion.decoded_bytes,
                ) {
                    Ok(staged) => staged,
                    Err(error) => {
                        let cleanup = store.remove_payloads(&published);
                        return Err(cleanup.err().unwrap_or(error));
                    }
                };
                let Some(payload) = staged.payload_ref() else {
                    let _ = store.remove_payloads(&published);
                    return Err(attachment_store::AttachmentFailure::InvalidPayload);
                };
                published.push(payload.clone());
                staged.content_id = attachment.content_id.take();
                *attachment = staged;
                completion.payload_id = Some(payload.id);
                completion.payload_identity = Some(payload.identity);
                completion.decoded_bytes.clear();
            }
        }
        Ok(batch)
    }

    fn start_inbound_content_staging(
        &mut self,
        generation: u64,
        refresh_generation: u64,
        config: backend::AccountConfig,
        batch: backend::curl_backend::SyncBatch,
    ) -> Task<Message> {
        if batch.sync_generation != generation {
            self.retain_mailbox_sync_retry(
                MailIntent::SyncMailbox {
                    config,
                    mailbox: batch.mailbox,
                    refresh_generation,
                },
                Instant::now(),
            );
            self.mail_notice = Some(MailNotice {
                title: crate::l10n::tr("Mailbox synchronization not adopted"),
                body: crate::l10n::tr(
                    "A fetched mailbox carried a stale synchronization generation.",
                ),
                retryable: true,
                can_cancel_outbox: false,
            });
            return Task::none();
        }
        if batch
            .messages
            .iter()
            .all(|fetched| fetched.attachment_completions.is_empty())
        {
            return self.stage_sync_adoption(generation, config, batch);
        }
        self.content_sync_inflight = Some((generation, refresh_generation));
        let mailbox = batch.mailbox;
        let store = self.attachment_store.clone();
        Task::perform(
            self.submit_blocking(move || Self::publish_inbound_attachments(&store, batch)),
            move |settlement| {
                Message::InboundContentStaged(
                    generation,
                    refresh_generation,
                    Box::new(config),
                    mailbox,
                    Self::attachment_settlement(settlement),
                )
            },
        )
    }

    pub(crate) fn sync_payloads(
        batch: &backend::curl_backend::SyncBatch,
    ) -> Vec<model::types::AttachmentPayloadRef> {
        batch
            .messages
            .iter()
            .flat_map(|fetched| fetched.message.attachments.iter())
            .filter_map(model::types::Attachment::payload_ref)
            .collect()
    }

    fn deferred_targets(&self) -> impl Iterator<Item = local_state::ServerMutationTarget> + '_ {
        self.selected_conversation
            .as_deref()
            .into_iter()
            .flat_map(|id| self.message_ids_of(id).into_iter().rev())
            .filter_map(|id| self.store.message(&id))
            .filter(|message| {
                message.body_state.is_deferred()
                    || message.attachments.iter().any(|a| a.payload_id.is_none())
            })
            .filter_map(|message| {
                let target = Self::imap_server_target(message)?;
                (message.location == model::types::MessageLocation::Mailbox(target.mailbox))
                    .then_some(target)
            })
    }

    pub(crate) fn queue_selected_bodies(&mut self) -> Task<Message> {
        let mut queued = false;
        let folders: HashSet<_> = self
            .deferred_targets()
            .map(|target| (target.account_id, target.mailbox))
            .collect();
        for (account_id, mailbox) in folders {
            let Some(config) = self
                .store
                .account(&account_id)
                .and_then(|a| a.config.clone())
            else {
                continue;
            };
            if self.mail_queue.iter().any(|intent| {
                matches!(intent, MailIntent::SyncMailbox { config, mailbox: other, .. }
                    if config.id == account_id && *other == mailbox)
            }) {
                continue;
            }
            self.mail_queue.push_back(MailIntent::SyncMailbox {
                config,
                mailbox,
                refresh_generation: self.mailbox_sync_generation,
            });
            queued = true;
        }
        if queued && self.mail_intent.is_none() {
            self.start_next_mail_operation()
        } else {
            Task::none()
        }
    }

    pub(crate) fn selected_bodies(
        &self,
        account_id: &str,
        mailbox: MailboxKind,
    ) -> Vec<(u32, u32)> {
        self.deferred_targets()
            .filter(|target| target.account_id == account_id && target.mailbox == mailbox)
            .map(|target| (target.uid_validity, target.uid))
            .take(8)
            .collect()
    }

    pub(crate) fn known_uids(&self, account_id: &str, mailbox: MailboxKind) -> Vec<(u32, u32)> {
        self.mailbox_uids(account_id, mailbox, |message| {
            !self.server_search_ids.contains(&message.id)
        })
    }

    pub(crate) fn mailbox_uids(
        &self,
        account_id: &str,
        mailbox: MailboxKind,
        include: impl Fn(&model::types::Message) -> bool,
    ) -> Vec<(u32, u32)> {
        self.store
            .messages
            .iter()
            .filter(|message| {
                message.account_id == account_id
                    && message.location == model::types::MessageLocation::Mailbox(mailbox)
                    && include(message)
            })
            .filter_map(Self::imap_server_target)
            .filter(|target| target.mailbox == mailbox)
            .map(|target| (target.uid_validity, target.uid))
            .collect()
    }

    pub(crate) fn complete_sync_candidate(
        &self,
        generation: u64,
        batch: backend::curl_backend::SyncBatch,
    ) -> Result<MailboxStore, &'static str> {
        let backend::curl_backend::SyncBatch {
            older_than_uid,
            missing_older_uids,
            retained,
            account_id,
            mailbox,
            uid_validity,
            sync_generation,
            coverage,
            messages: fetched_messages,
        } = batch;
        if sync_generation != generation {
            return Err("a fetched mailbox carried a stale synchronization generation");
        }
        if let backend::curl_backend::SyncCoverage::Capped { total, .. } = coverage
            && fetched_messages.len() < total
        {
            return Err("an incomplete mailbox response cannot replace local state");
        }
        let protected = self
            .pending_server_mutations
            .iter()
            .flat_map(|mutation| mutation.server_targets.iter())
            .map(|target| {
                (
                    target.account_id.clone(),
                    target.mailbox,
                    target.uid_validity,
                    target.uid,
                )
            })
            .collect::<HashSet<_>>();
        let mut population = HashSet::new();
        let retained_flags = retained
            .iter()
            .map(|kept| (kept.uid, (kept.seen, kept.flagged)))
            .collect::<std::collections::HashMap<_, _>>();
        population.extend(retained_flags.keys().copied());
        for fetched in &fetched_messages {
            let message = &fetched.message;
            let identity = Self::imap_server_target(message)
                .ok_or("a fetched message has no exact IMAP identity")?;
            if message.location != model::types::MessageLocation::Mailbox(mailbox)
                || identity.account_id != account_id
                || identity.mailbox != mailbox
                || identity.uid_validity != uid_validity
                || !population.insert(identity.uid)
            {
                return Err("a fetched message crossed or duplicated its mailbox identity");
            }
            let completion_matches = |completion: &backend::curl_backend::ImapContentIdentity| {
                completion.account_id == identity.account_id
                    && completion.mailbox == identity.mailbox
                    && completion.uid_validity == identity.uid_validity
                    && completion.uid == identity.uid
                    && completion.sync_generation == generation
                    && !completion.part.is_empty()
            };
            if !completion_matches(&fetched.body_completion)
                || fetched.attachment_completions.len() != message.attachments.len()
                || fetched
                    .attachment_completions
                    .iter()
                    .zip(&message.attachments)
                    .any(|(completion, attachment)| {
                        !completion_matches(&completion.identity)
                            || completion.payload_id != attachment.payload_id
                            || completion.payload_identity != attachment.payload_identity
                            || !completion.decoded_bytes.is_empty()
                    })
            {
                return Err("a MIME completion crossed its exact message or part identity");
            }
            let mut part_ids = vec![fetched.body_completion.part.as_str()];
            part_ids.extend(
                fetched
                    .attachment_completions
                    .iter()
                    .map(|completion| completion.identity.part.as_str()),
            );
            part_ids.sort_unstable();
            if part_ids.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err("a MIME completion duplicated its part identity");
            }
        }
        let messages = fetched_messages
            .into_iter()
            .map(|fetched| fetched.message)
            .collect::<Vec<_>>();
        let mut candidate = self.store.clone();
        candidate.messages.retain(|message| {
            if message.account_id != account_id
                || message.location != model::types::MessageLocation::Mailbox(mailbox)
            {
                return true;
            }
            let Some(identity) = Self::imap_server_target(message) else {
                return true;
            };
            let exact = (
                identity.account_id,
                identity.mailbox,
                identity.uid_validity,
                identity.uid,
            );
            protected.contains(&exact)
                || (identity.uid_validity == uid_validity
                    && identity.mailbox == mailbox
                    && !missing_older_uids.contains(&identity.uid)
                    && (self.server_search_ids.contains(&message.id)
                        || population.contains(&identity.uid)
                        || older_than_uid.is_some_and(|start| identity.uid < start)))
        });
        // A local Sent copy gives way to the server copy APPEND stored.
        if mailbox == MailboxKind::Sent {
            let fetched_ids = messages
                .iter()
                .filter_map(|message| message.message_id.as_deref())
                .collect::<HashSet<_>>();
            candidate.messages.retain(|message| {
                message.account_id != account_id
                    || message.location != model::types::MessageLocation::Mailbox(mailbox)
                    || Self::imap_server_target(message).is_some()
                    || message
                        .message_id
                        .as_deref()
                        .is_none_or(|id| !fetched_ids.contains(id))
            });
        }
        // A kept message takes the server's flags unless a local change to it
        // is still on its way there.
        for message in &mut candidate.messages {
            if message.account_id != account_id
                || message.location != model::types::MessageLocation::Mailbox(mailbox)
            {
                continue;
            }
            let Some(identity) = Self::imap_server_target(message) else {
                continue;
            };
            if identity.mailbox != mailbox
                || identity.uid_validity != uid_validity
                || protected.contains(&(
                    identity.account_id.clone(),
                    identity.mailbox,
                    identity.uid_validity,
                    identity.uid,
                ))
            {
                continue;
            }
            if let Some(&(seen, flagged)) = retained_flags.get(&identity.uid) {
                message.unread = !seen;
                message.flagged = flagged;
            }
        }
        let positions: HashMap<_, _> = candidate
            .messages
            .iter()
            .enumerate()
            .map(|(index, item)| (item.id.clone(), index))
            .collect();
        for mut message in messages {
            let identity = Self::imap_server_target(&message)
                .ok_or("a fetched message has no exact IMAP identity")?;
            let exact = (
                identity.account_id,
                identity.mailbox,
                identity.uid_validity,
                identity.uid,
            );
            if protected.contains(&exact) {
                continue;
            }
            if let Some(&index) = positions.get(&message.id) {
                let existing = &mut candidate.messages[index];
                message.snoozed_until = existing.snoozed_until;
                message.send_at = existing.send_at;
                *existing = message;
            } else {
                candidate.messages.push(message);
            }
        }
        candidate.mark_dirty();
        Ok(candidate)
    }

    pub(crate) fn stage_sync_adoption(
        &mut self,
        generation: u64,
        config: backend::AccountConfig,
        batch: backend::curl_backend::SyncBatch,
    ) -> Task<Message> {
        // A message larger than the sync's probe arrives marked incomplete, so a batch
        // holding every message of its population is adopted; missing messages never
        // authorize their absence.
        if let backend::curl_backend::SyncCoverage::Capped { completed, total } = batch.coverage
            && batch.messages.len() < total
        {
            let stale_payloads = Self::sync_payloads(&batch);
            self.mail_notice = Some(MailNotice {
                title: crate::l10n::tr("Mailbox synchronization incomplete"),
                body: crate::l10n::message(
                    "mail-notice-the-server-advertised-total-messages-the-bounded-fetch-completed-complet",
                    &[
                        ("total", crate::l10n::number(total)),
                        ("completed", crate::l10n::number(completed)),
                    ],
                ),
                retryable: false,
                can_cancel_outbox: false,
            });
            let cleanup = if stale_payloads.is_empty() {
                Task::none()
            } else {
                self.remove_payloads_task(stale_payloads)
            };
            let next = self.start_next_mail_operation();
            return Task::batch([cleanup, next]);
        }
        let announce = batch.older_than_uid.is_none()
            && self
                .store
                .messages
                .iter()
                .filter(|message| {
                    message.account_id == batch.account_id
                        && message.location == model::types::MessageLocation::Mailbox(batch.mailbox)
                })
                .filter_map(Self::imap_server_target)
                .all(|target| target.uid_validity == batch.uid_validity);
        let mailbox = batch.mailbox;
        let exhausted = batch.older_than_uid.is_none_or(|start| {
            self.older_mailboxes_exhausted
                .contains(&(batch.account_id.clone(), mailbox))
                && batch.retained.iter().any(|kept| kept.uid >= start)
        });
        let promoted = batch
            .messages
            .iter()
            .map(|fetched| &fetched.message.id)
            .filter(|id| self.server_search_ids.contains(*id))
            .cloned()
            .collect();
        let fetched_payloads = Self::sync_payloads(&batch);
        let candidate_store = match self.complete_sync_candidate(generation, batch) {
            Ok(candidate) => candidate,
            Err(body) => {
                self.retain_mailbox_sync_retry(
                    MailIntent::SyncMailbox {
                        config,
                        mailbox,
                        refresh_generation: self.mailbox_sync_generation,
                    },
                    Instant::now(),
                );
                self.mail_notice = Some(MailNotice {
                    title: crate::l10n::tr("Mailbox synchronization not adopted"),
                    body: body.to_owned(),
                    retryable: true,
                    can_cancel_outbox: false,
                });
                return if fetched_payloads.is_empty() {
                    Task::none()
                } else {
                    self.remove_payloads_task(fetched_payloads)
                };
            }
        };
        let base_token = self.local_state_token();
        let Some(candidate_revision) = self.sync_adoption_revision.checked_add(1) else {
            self.mail_notice = Some(MailNotice {
                title: crate::l10n::tr("Mailbox synchronization needs restart"),
                body: "The synchronization adoption counter is exhausted; the last-good mailbox was retained."
                    .to_owned(),
                retryable: false,
                can_cancel_outbox: false,
            });
            return if fetched_payloads.is_empty() {
                Task::none()
            } else {
                self.remove_payloads_task(fetched_payloads)
            };
        };
        let candidate_token =
            self.local_state_token_for_revision(&candidate_store, candidate_revision);
        let candidate_state = local_state::LocalState::snapshot(
            &candidate_store,
            self.pending_send.as_ref(),
            &self.pending_server_mutations,
            local_state::LocalStateMetadata {
                next_message_ordinal: self.next_ordinal,
                next_account_ordinal: self.next_account_ordinal,
                active_account_id: &self.active_account_id,
                send_generation: self.send_generation,
                next_mutation_ordinal: self.next_server_mutation_ordinal,
                credential_journal: self.credential_mutations.journal(),
            },
        );
        self.pending_sync_adoption = Some(PendingSyncAdoption {
            exhausted,
            promoted,
            announce,
            generation,
            account_id: config.id,
            mailbox,
            base_token,
            candidate_token,
            candidate_revision,
            candidate_store,
            candidate_state,
            fetched_payloads,
        });
        if self.mail_retry.is_none() && self.mailbox_sync_retry.is_none() {
            self.mail_notice = None;
        }
        self.save_sync_adoption()
    }

    pub(crate) fn save_sync_adoption(&mut self) -> Task<Message> {
        let Some(pending) = self.pending_sync_adoption.as_ref() else {
            return Task::none();
        };
        if pending.base_token != self.local_state_token() {
            let Some(pending) = self.pending_sync_adoption.take() else {
                return Task::none();
            };
            let account_id = pending.account_id.clone();
            let mailbox = pending.mailbox;
            if let Some(config) = self
                .store
                .account(&account_id)
                .and_then(|account| account.config.clone())
            {
                self.retain_mailbox_sync_retry(
                    MailIntent::SyncMailbox {
                        config,
                        mailbox,
                        refresh_generation: self.mailbox_sync_generation,
                    },
                    Instant::now(),
                );
            }
            let retryable = self.mailbox_sync_retry.is_some();
            self.mail_notice = Some(MailNotice {
                title: crate::l10n::tr("Mailbox synchronization needs retry"),
                body: "Local mail changed before the synchronized snapshot became durable; the last-good view was retained."
                    .to_owned(),
                retryable,
                can_cancel_outbox: false,
            });
            return if pending.fetched_payloads.is_empty() {
                Task::none()
            } else {
                self.remove_payloads_task(pending.fetched_payloads)
            };
        }
        let generation = pending.generation;
        let token = pending.candidate_token.clone();
        let state = pending.candidate_state.clone();
        let Some(plan) = self.local_state_gate.reserve_save_if_changed(token.clone()) else {
            return Task::none();
        };
        self.local_state_error = None;
        Task::perform(
            self.submit_blocking(move || plan.prepare_and_execute(move || state)),
            move |settlement| {
                if settlement.result().err()
                    == Some(enzui_iced_core::blocking_task::BlockingTaskError::Busy)
                {
                    Message::PersistenceBusy(PersistenceDebt::SyncAdoption(generation))
                } else {
                    Message::SyncAdoptionSaved(
                        generation,
                        token,
                        Self::persist_settlement(settlement),
                    )
                }
            },
        )
    }

    // Search results are added, never adopted as a snapshot: they say nothing
    // about the rest of the mailbox. Attachment bytes are not staged; a found
    // message lists its attachments until a sync fetches it in full.
    fn complete_server_search(
        &mut self,
        query: String,
        result: Result<
            backend::curl_backend::MailOperationOutput,
            backend::curl_backend::MailFailure,
        >,
    ) -> Task<Message> {
        let older_page = query.is_empty();
        let current = self.search_query.trim() == query;
        match result {
            Ok(backend::curl_backend::MailOperationOutput::Search(batch))
                if older_page || current =>
            {
                if older_page && batch.messages.is_empty() {
                    self.older_mailboxes_exhausted
                        .insert((batch.account_id.clone(), batch.mailbox));
                }
                let mut count = 0;
                for fetched in batch.messages {
                    let mut message = fetched.message;
                    if older_page {
                        self.server_search_ids.remove(&message.id);
                    }
                    if let Some(existing) = self
                        .store
                        .messages
                        .iter_mut()
                        .find(|item| item.id == message.id)
                    {
                        if existing.body_state.is_deferred() && message.body_state.is_complete() {
                            existing.body_state = message.body_state;
                            existing.body = message.body;
                            existing.body_html = message.body_html;
                            existing.preview = message.preview;
                            existing.has_remote_content = message.has_remote_content;
                            existing.has_inline_image = message.has_inline_image;
                            existing.attachments = message.attachments;
                            existing.has_attachment = message.has_attachment;
                            existing.unsubscribe = message.unsubscribe;
                            count += 1;
                        }
                        continue;
                    }
                    for attachment in &mut message.attachments {
                        attachment.payload_id = None;
                        attachment.payload_identity = None;
                    }
                    if !older_page {
                        self.server_search_ids.insert(message.id.clone());
                    }
                    self.store.messages.push(message);
                    count += 1;
                }
                if count > 0 {
                    self.store.mark_dirty();
                    self.reconcile_after_mutation();
                }
                if current {
                    self.server_search = ServerSearch::Found { query, count };
                }
            }
            Ok(_) => {}
            Err(_) if current => {
                self.server_search = ServerSearch::Failed {
                    query,
                    reason: "The server could not be searched. Check the connection and try again."
                        .to_owned(),
                };
            }
            Err(_) => {}
        }
        self.start_next_mail_operation()
    }

    // Nothing reached the server, which still holds the messages in their
    // source mailbox, so the local move is reverted rather than retried.
    fn restore_unplaceable_move(
        &mut self,
        intent: &MailIntent,
        mutation: &local_state::PendingServerMutation,
    ) -> Task<Message> {
        self.pending_server_mutations
            .retain(|pending| pending.id != mutation.id);
        let mut restored = false;
        for target in &mutation.server_targets {
            if let Some(message) = self
                .store
                .messages
                .iter_mut()
                .find(|message| message.id == target.message_id)
            {
                message.location = model::types::MessageLocation::Mailbox(target.mailbox);
                restored = true;
            }
        }
        if restored {
            self.store.mark_dirty();
            self.reconcile_after_mutation();
        }
        self.mail_retry = None;
        self.mail_notice = Some(MailNotice {
            title: crate::l10n::tr("Mailbox not found on server"),
            body: "The server has no mailbox to receive this move. The messages remain in their original mailbox."
                .to_owned(),
            retryable: false,
            can_cancel_outbox: false,
        });
        match mutation.server_targets.first() {
            Some(target) => self.queue_mailbox_sync(intent.config().clone(), target.mailbox),
            None => self.start_next_mail_operation(),
        }
    }

    pub(crate) fn complete_mail_operation(
        &mut self,
        generation: u64,
        result: Result<
            backend::curl_backend::MailOperationOutput,
            backend::curl_backend::MailFailure,
        >,
    ) -> Task<Message> {
        if self
            .mail_cancel
            .as_ref()
            .is_none_or(|(active, _)| *active != generation)
        {
            let stale_payloads = match &result {
                Ok(backend::curl_backend::MailOperationOutput::Inbox(batch)) => {
                    Self::sync_payloads(batch)
                }
                _ => Vec::new(),
            };
            return if stale_payloads.is_empty() {
                Task::none()
            } else {
                self.remove_payloads_task(stale_payloads)
            };
        }
        self.mail_cancel = None;
        let Some(intent) = self.mail_intent.take() else {
            return self.start_next_mail_operation();
        };
        if matches!(&intent, MailIntent::ProbeAccountEdit(_)) {
            return self.complete_edit_authentication(generation, result);
        }
        let discard = self.mail_discard_generation.take() == Some(generation);
        if discard {
            match (&intent, &result) {
                (
                    MailIntent::SubmitOutbox { .. },
                    Ok(backend::curl_backend::MailOperationOutput::Submitted),
                ) => {}
                (MailIntent::SubmitOutbox { .. }, Err(error))
                    if error.kind == backend::curl_backend::MailFailureKind::DeliveryUncertain => {}
                (MailIntent::SubmitOutbox { .. }, _) => {
                    self.mail_notice = None;
                    return self.restore_cancelled_outbox();
                }
                (MailIntent::ProbeAccount(config), _) => {
                    let config = config.clone();
                    self.mail_intent = None;
                    return self.delete_account_credential(generation, &config);
                }
                (MailIntent::SyncMailbox { .. } | MailIntent::AppendSent { .. }, _) => {
                    return self.start_next_mail_operation();
                }
                (MailIntent::ReconcileServerMutation { .. }, _) => {
                    self.mail_retry = Some(intent.clone());
                    self.mail_notice = Some(MailNotice {
                        title: crate::l10n::tr("Server mutation reconciliation pending"),
                        body: "Cancellation did not discard the durable mutation. Retry will confirm the recorded UID identity before another command is issued."
                            .to_owned(),
                        retryable: true,
                        can_cancel_outbox: false,
                    });
                    return Task::none();
                }
                (MailIntent::ProbeAccountEdit(_), _) => return Task::none(),
                (MailIntent::SearchServer { .. }, _) => {
                    self.server_search = ServerSearch::Idle;
                    return self.start_next_mail_operation();
                }
            }
        }
        if let MailIntent::SearchServer { query, .. } = &intent {
            let query = query.clone();
            return self.complete_server_search(query, result);
        }
        match result {
            Ok(backend::curl_backend::MailOperationOutput::Authenticated)
                if matches!(&intent, MailIntent::ProbeAccount(_)) =>
            {
                let MailIntent::ProbeAccount(config) = intent else {
                    return Task::none();
                };
                let id = match commit_account_config(
                    &mut self.store,
                    &mut self.next_account_ordinal,
                    config.clone(),
                ) {
                    Ok(id) => id,
                    Err(error) => {
                        self.settings.add_account.error =
                            Some(crate::l10n::tr(error.user_message()));
                        self.mail_notice = Some(MailNotice {
                            title: crate::l10n::tr("Account not added"),
                            body: crate::l10n::tr(error.user_message()),
                            retryable: false,
                            can_cancel_outbox: false,
                        });
                        return self.delete_account_credential(generation, &config);
                    }
                };
                self.store.mark_dirty();
                self.settings.add_account.reset();
                if self.active_account_id.is_empty() {
                    self.active_account_id = id;
                }
                let Some((record_generation, record_account)) = self
                    .credential_mutations
                    .journal()
                    .active()
                    .filter(|record| {
                        record.kind == credential_mutation::CredentialMutationKind::Add
                    })
                    .map(|record| (record.sequence, record.account_id.clone()))
                else {
                    return Task::none();
                };
                if record_account != config.id
                    || !self.credential_mutations.mark_public(record_generation)
                {
                    return Task::none();
                }
                self.mail_notice = Some(MailNotice {
                    title: crate::l10n::tr("Configuration saved; credential reconciliation pending"),
                    body: "Authentication succeeded. The account configuration is being published before the credential journal is cleared."
                        .to_owned(),
                    retryable: false,
                    can_cancel_outbox: false,
                });
                Task::none()
            }
            Ok(backend::curl_backend::MailOperationOutput::Inbox(batch))
                if matches!(
                    &intent,
                    MailIntent::SyncMailbox { config, mailbox, .. }
                        if config.id == batch.account_id && *mailbox == batch.mailbox
                ) =>
            {
                let MailIntent::SyncMailbox {
                    config,
                    refresh_generation,
                    ..
                } = intent
                else {
                    return Task::none();
                };
                if refresh_generation != self.mailbox_sync_generation {
                    return self.start_next_mail_operation();
                }
                self.clear_mailbox_sync_retry(&config.id);
                self.start_inbound_content_staging(generation, refresh_generation, config, batch)
            }
            Ok(backend::curl_backend::MailOperationOutput::Mutation(outcome))
                if matches!(
                    &intent,
                    MailIntent::ReconcileServerMutation { mutation_id, .. }
                        if *mutation_id == outcome.mutation_id
                ) =>
            {
                let Some(mutation) = self
                    .pending_server_mutations
                    .iter()
                    .find(|mutation| mutation.id == outcome.mutation_id)
                    .cloned()
                else {
                    return self.start_next_mail_operation();
                };
                if outcome.disposition
                    == backend::curl_backend::MutationDisposition::DestinationMissing
                {
                    return self.restore_unplaceable_move(&intent, &mutation);
                }
                let stale_identity = outcome.disposition
                    == backend::curl_backend::MutationDisposition::StaleIdentity;
                // A moved message keeps its local copy in the destination until
                // that mailbox's sync below replaces it with the server's copy.
                let remove_ids = if stale_identity
                    || matches!(
                        &mutation.kind,
                        local_state::ServerMutationKind::EmptyMailbox(_)
                    ) {
                    mutation.target_ids.iter().cloned().collect::<HashSet<_>>()
                } else {
                    outcome
                        .missing_target_ids
                        .iter()
                        .cloned()
                        .collect::<HashSet<_>>()
                };
                if !remove_ids.is_empty() {
                    self.store
                        .messages
                        .retain(|message| !remove_ids.contains(&message.id));
                    self.store.mark_dirty();
                    self.reconcile_after_mutation();
                }
                self.pending_server_mutations
                    .retain(|pending| pending.id != outcome.mutation_id);
                self.mail_retry = None;
                self.mail_retry_at = None;
                self.mail_retry_attempt = 0;
                self.mail_notice = stale_identity.then(|| MailNotice {
                    title: crate::l10n::tr("Mailbox identity changed"),
                    body: "The saved UIDVALIDITY no longer matches the server. No mutation command was sent; stale local messages were removed for synchronization."
                        .to_owned(),
                    retryable: false,
                    can_cancel_outbox: false,
                });
                let config = intent.config().clone();
                let mut mailboxes = mutation
                    .server_targets
                    .first()
                    .map(|target| vec![target.mailbox])
                    .unwrap_or_default();
                if let local_state::ServerMutationKind::Move(destination) = mutation.kind
                    && !mailboxes.contains(&destination)
                {
                    mailboxes.push(destination);
                }
                Task::batch(
                    mailboxes
                        .into_iter()
                        .map(|mailbox| self.queue_mailbox_sync(config.clone(), mailbox)),
                )
            }
            Ok(backend::curl_backend::MailOperationOutput::Submitted)
                if matches!(&intent, MailIntent::SubmitOutbox { .. }) =>
            {
                let MailIntent::SubmitOutbox { pending_id, .. } = &intent else {
                    return Task::none();
                };
                if self
                    .pending_send
                    .as_ref()
                    .is_none_or(|pending| pending.id != *pending_id)
                {
                    self.mail_notice = Some(MailNotice {
                        title: crate::l10n::tr("Mail completion ignored"),
                        body: "The accepted message no longer matches the current Outbox item."
                            .to_owned(),
                        retryable: false,
                        can_cancel_outbox: false,
                    });
                    return self.start_next_mail_operation();
                }
                self.send_attempt = None;
                self.send_retry_attempt = 0;
                if self.commit_pending_send() {
                    self.mail_notice = Some(MailNotice {
                        title: crate::l10n::tr("Sent"),
                        body: String::new(),
                        retryable: false,
                        can_cancel_outbox: false,
                    });
                } else {
                    self.mail_notice = Some(MailNotice {
                        title: crate::l10n::tr("Message accepted; local copy pending"),
                        body: crate::l10n::tr(
                            "The server accepted the message, but the local Sent copy still needs a valid local timestamp.",
                        ),
                        retryable: false,
                        can_cancel_outbox: false,
                    });
                }
                if let Some((submitted_id, mime)) = self.sent_copy_mime.take()
                    && submitted_id == *pending_id
                {
                    self.mail_queue.push_back(MailIntent::AppendSent {
                        config: intent.config().clone(),
                        mime,
                    });
                }
                self.start_next_mail_operation()
            }
            Ok(
                backend::curl_backend::MailOperationOutput::SentAppended
                | backend::curl_backend::MailOperationOutput::SentFiledByServer,
            ) if matches!(&intent, MailIntent::AppendSent { .. }) => {
                self.start_next_mail_operation()
            }
            Ok(_) => {
                let notice = MailNotice {
                    title: crate::l10n::tr("Mail protocol mismatch"),
                    body: crate::l10n::tr("The mail worker returned an unexpected completion."),
                    retryable: true,
                    can_cancel_outbox: matches!(&intent, MailIntent::SubmitOutbox { .. }),
                };
                if matches!(&intent, MailIntent::SubmitOutbox { .. }) {
                    self.hold_send(notice, true);
                    return self.start_next_mail_operation();
                }
                self.mail_notice = Some(notice);
                if matches!(&intent, MailIntent::SyncMailbox { .. }) {
                    self.retain_mailbox_sync_retry(intent, Instant::now());
                } else {
                    self.mail_retry = Some(intent);
                }
                Task::none()
            }
            Err(_) if matches!(&intent, MailIntent::AppendSent { .. }) => {
                // SMTP already accepted the message; it is never resubmitted.
                self.mail_notice = Some(Self::sent_copy_failure_notice());
                self.start_next_mail_operation()
            }
            Err(error) => {
                if matches!(&intent, MailIntent::ProbeAccount(_)) {
                    self.settings.add_account.error = Some(crate::l10n::tr(error.user_message()));
                }
                if let MailIntent::SyncMailbox {
                    refresh_generation, ..
                } = &intent
                {
                    if *refresh_generation != self.mailbox_sync_generation {
                        return self.start_next_mail_operation();
                    }
                    let progress =
                        error
                            .sync_progress()
                            .map_or_else(String::new, |(done, total)| {
                                crate::l10n::message("mail-notice-the-bounded-fetch-stopped-after-done-of-total-messages", &[("done", crate::l10n::number(done)), ("total", crate::l10n::number(total))])
                            });
                    let automatic = matches!(
                        error.kind,
                        backend::curl_backend::MailFailureKind::Busy
                            | backend::curl_backend::MailFailureKind::Network
                            | backend::curl_backend::MailFailureKind::Timeout
                            | backend::curl_backend::MailFailureKind::Tls
                            | backend::curl_backend::MailFailureKind::Protocol
                            | backend::curl_backend::MailFailureKind::Worker
                    );
                    let continuation = if automatic {
                        "a bounded retry is scheduled"
                    } else {
                        "Refresh can retry the bounded synchronization"
                    };
                    self.mail_notice = Some(MailNotice {
                        title: self.account_notice_title(
                            crate::l10n::tr("Mailbox synchronization paused"),
                            intent.config(),
                        ),
                        body: crate::l10n::message(
                            "mail-notice-the-last-good-mailbox-remains-visible-continuation",
                            &[
                                ("value1", (error.user_message()).to_owned()),
                                ("value2", (progress)),
                                ("continuation", (continuation).to_owned()),
                            ],
                        ),
                        retryable: true,
                        can_cancel_outbox: false,
                    });
                    if matches!(
                        error.kind,
                        backend::curl_backend::MailFailureKind::Authentication
                            | backend::curl_backend::MailFailureKind::SignInExpired
                    ) {
                        // Shown again later, it has no failed sync to retry.
                        let later = self.mail_notice.clone().map(|notice| MailNotice {
                            retryable: false,
                            ..notice
                        });
                        self.sign_in_refused
                            .insert(intent.config().id.clone(), later);
                    }
                    if automatic {
                        self.retain_mailbox_sync_retry(intent, Instant::now());
                    } else {
                        self.mailbox_sync_retry = Some(intent);
                        self.mailbox_sync_retry_at = None;
                    }
                    // Other accounts go on.
                    return self.start_next_mail_operation();
                }
                let retry_when_owner_drains =
                    error.kind == backend::curl_backend::MailFailureKind::Busy;
                let uncertain = matches!(
                    error.kind,
                    backend::curl_backend::MailFailureKind::DeliveryUncertain
                        | backend::curl_backend::MailFailureKind::MutationUncertain
                );
                let unreachable = matches!(
                    error.kind,
                    backend::curl_backend::MailFailureKind::Network
                        | backend::curl_backend::MailFailureKind::Timeout
                );
                let change_unconfirmed =
                    error.kind == backend::curl_backend::MailFailureKind::MutationUncertain;
                let notice = if uncertain {
                    // The durable Outbox or IMAP journal remains authoritative
                    // when cancellation or transport failure races the wire.
                    MailNotice {
                        title: if matches!(&intent, MailIntent::SubmitOutbox { .. }) {
                            crate::l10n::tr("The message may have been sent")
                        } else {
                            crate::l10n::tr("Server change not confirmed")
                        },
                        body: crate::l10n::tr(error.user_message()),
                        retryable: true,
                        can_cancel_outbox: matches!(&intent, MailIntent::SubmitOutbox { .. }),
                    }
                } else {
                    MailNotice {
                        title: crate::l10n::message(
                            "mail-notice-could-not-complete",
                            &[("value1", crate::l10n::tr(intent.label()))],
                        ),
                        body: crate::l10n::tr(error.user_message()),
                        retryable: error.kind != backend::curl_backend::MailFailureKind::Cancelled,
                        can_cancel_outbox: matches!(&intent, MailIntent::SubmitOutbox { .. }),
                    }
                };
                if matches!(&intent, MailIntent::SubmitOutbox { .. }) {
                    let uncertain = matches!(
                        error.kind,
                        backend::curl_backend::MailFailureKind::DeliveryUncertain
                            | backend::curl_backend::MailFailureKind::WorkerShutdown
                            | backend::curl_backend::MailFailureKind::WorkerPanicked
                    );
                    self.hold_send(notice, uncertain);
                    if retry_when_owner_drains {
                        self.retry_send_when_idle();
                    } else if unreachable {
                        self.retry_send_later(Instant::now());
                    }
                    return self.start_next_mail_operation();
                }
                self.mail_notice = Some(notice);
                let change = matches!(&intent, MailIntent::ReconcileServerMutation { .. });
                self.mail_retry = Some(intent);
                if unreachable || change_unconfirmed {
                    self.retry_change_later(Instant::now());
                }
                // `mail_busy` is the auto-retry gate for `Busy` alone.
                self.mail_busy = retry_when_owner_drains;
                if change && !retry_when_owner_drains {
                    return self.start_next_mail_operation();
                }
                Task::none()
            }
        }
    }
}
