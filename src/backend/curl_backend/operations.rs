use super::fetch::{
    UidPopulation, bounded_sync_coverage, bounded_uid_population, fetch_uid_pages,
    parse_message_count, parse_responses, parse_search_uids, parse_uid_validity,
    window_search_command,
};
use super::mailboxes::{
    forget_mailbox_names, imap_quoted, resolved_mailbox_name, session_mailbox_names,
};
use super::transport::{
    IdleOutcome, ImapSession, imap_endpoint_url, perform_imap, submit_message, uid_set,
    validate_submission_config, validate_supported_config,
};
use super::types::{
    AppendRequest, MailBackend, MailFailure, MailFailureKind, MailOperation, MailOperationInner,
    MailOperationOutput, MailResult, MutationDisposition, MutationRequest, MutationResult,
    OperationCancel, RetainedMessage, SendRequest, SmtpWireState, SyncBatch, SyncCoverage,
    SyncRequest,
};
use super::{
    AccountConfig, Encryption, MAX_CONTROL_RESPONSE_BYTES, MAX_FETCH_RESPONSE_BYTES,
    MAX_MESSAGE_BODY_BYTES, MAX_MESSAGES_PER_SYNC, SYNC_WINDOW_MESSAGES,
};
use crate::model::types::MailboxKind;
use enzui_iced_core::blocking_task::{BlockingTaskDispatcher, BlockingTaskOwner};
use enzui_services::credential_store::Secret;
use imap_proto::{AttributeValue, Response};
use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

// Workers of the self-contained transport pool used without an external
// dispatcher. One worker runs libcurl serially, with up to
// [`MAIL_TRANSPORT_QUEUE`] queued behind it; since the reducer keeps one mail
// intent in flight, the slack absorbs a tight cancel-and-reissue window.
const MAIL_TRANSPORT_WORKERS: NonZeroUsize = NonZeroUsize::new(1).unwrap();
const MAIL_TRANSPORT_QUEUE: NonZeroUsize = NonZeroUsize::new(2).unwrap();

#[derive(Clone, Debug)]
pub(crate) struct CurlMailBackend {
    protocols: Arc<[String]>,
    checkpoint: Arc<Mutex<Option<FlagCheckpoint>>>,
    dispatcher: BlockingTaskDispatcher,
    // Present only for a self-contained backend, keeping its internal pool alive.
    _owner: Option<Arc<BlockingTaskOwner>>,
}

fn detected_protocols() -> Arc<[String]> {
    curl::Version::get()
        .protocols()
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .into()
}

pub(super) fn internal_owner() -> (BlockingTaskDispatcher, Arc<BlockingTaskOwner>) {
    let owner = BlockingTaskOwner::new(
        "mail-transport",
        MAIL_TRANSPORT_WORKERS,
        MAIL_TRANSPORT_QUEUE,
    )
    .unwrap_or_else(|_| BlockingTaskOwner::unavailable(MAIL_TRANSPORT_QUEUE));
    let dispatcher = owner.dispatcher();
    (dispatcher, Arc::new(owner))
}

impl Default for CurlMailBackend {
    fn default() -> Self {
        let (dispatcher, owner) = internal_owner();
        Self {
            protocols: detected_protocols(),
            dispatcher,
            checkpoint: Default::default(),
            _owner: Some(owner),
        }
    }
}

impl CurlMailBackend {
    // Builds a backend that submits to `dispatcher` rather than an internal
    // pool.
    //
    // The caller owns the pool lifetime so shell shutdown can drain queued
    // work through its own close settlement rather than through the backend's
    // drop timing.
    #[must_use]
    pub(crate) fn with_dispatcher(dispatcher: BlockingTaskDispatcher) -> Self {
        Self {
            protocols: detected_protocols(),
            dispatcher,
            checkpoint: Default::default(),
            _owner: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_protocols(protocols: &[&str]) -> Self {
        let (dispatcher, owner) = internal_owner();
        Self {
            protocols: protocols
                .iter()
                .map(|protocol| protocol.to_ascii_lowercase())
                .collect::<Vec<_>>()
                .into(),
            dispatcher,
            checkpoint: Default::default(),
            _owner: Some(owner),
        }
    }

    fn required_incoming_protocol(config: &AccountConfig) -> &'static str {
        if config.incoming.encryption == Encryption::Tls {
            "imaps"
        } else {
            "imap"
        }
    }

    fn required_outgoing_protocol(config: &AccountConfig) -> &'static str {
        if config.smtp.encryption == Encryption::Tls {
            "smtps"
        } else {
            "smtp"
        }
    }
}

impl MailBackend for CurlMailBackend {
    fn validate_configuration(&self, config: &AccountConfig) -> MailResult<()> {
        validate_supported_config(config)?;
        let required = Self::required_incoming_protocol(config);
        if !self.protocols.iter().any(|protocol| protocol == required) {
            return Err(MailFailure::new(
                MailFailureKind::Unavailable,
                format!("libcurl protocol unavailable: {required}"),
            ));
        }
        Ok(())
    }

    fn validate_submission(&self, config: &AccountConfig) -> MailResult<()> {
        validate_submission_config(config)?;
        let required = Self::required_outgoing_protocol(config);
        if !self.protocols.iter().any(|protocol| protocol == required) {
            return Err(MailFailure::new(
                MailFailureKind::Unavailable,
                format!("libcurl protocol unavailable: {required}"),
            ));
        }
        Ok(())
    }

    fn probe(&self, generation: u64, request: SyncRequest) -> MailOperation {
        let validation = self.validate_configuration(&request.config);
        submit_operation(&self.dispatcher, generation, move |cancel| {
            validation?;
            probe_account(&request.config, &request.secret, &cancel)?;
            Ok(MailOperationOutput::Authenticated)
        })
    }

    fn sync_mailbox(
        &self,
        generation: u64,
        request: SyncRequest,
        mailbox: MailboxKind,
    ) -> MailOperation {
        let validation = self.validate_configuration(&request.config);
        let checkpoint = Arc::clone(&self.checkpoint);
        submit_operation(&self.dispatcher, generation, move |cancel| {
            validation?;
            sync_mailbox(generation, &request, &cancel, mailbox, &checkpoint)
                .map(MailOperationOutput::Inbox)
        })
    }

    fn mutate(&self, generation: u64, request: MutationRequest) -> MailOperation {
        let validation = self.validate_configuration(&request.config);
        submit_operation(&self.dispatcher, generation, move |cancel| {
            validation?;
            reconcile_and_apply_mutation(request, &cancel).map(MailOperationOutput::Mutation)
        })
    }

    fn search_mailbox(
        &self,
        generation: u64,
        request: SyncRequest,
        mailbox: MailboxKind,
        criteria: String,
    ) -> MailOperation {
        let validation = self.validate_configuration(&request.config);
        submit_operation(&self.dispatcher, generation, move |cancel| {
            validation?;
            search_mailbox(
                generation,
                &request.config,
                &request.secret,
                &cancel,
                mailbox,
                &request.known,
                &criteria,
            )
            .map(MailOperationOutput::Search)
        })
    }

    fn submit(&self, generation: u64, request: SendRequest) -> MailOperation {
        let validation = self.validate_submission(&request.config);
        submit_smtp_operation(&self.dispatcher, generation, move |cancel, smtp_wire| {
            validation?;
            submit_message(&request, cancel, smtp_wire)?;
            Ok(MailOperationOutput::Submitted)
        })
    }

    fn append_sent(&self, generation: u64, request: AppendRequest) -> MailOperation {
        submit_operation(&self.dispatcher, generation, move |cancel| {
            append_sent_copy(&request, &cancel)
        })
    }

    fn watch_inbox(
        &self,
        config: &AccountConfig,
        secret: Secret,
    ) -> Option<crate::backend::inbox_watch::InboxWatch> {
        crate::backend::inbox_watch::InboxWatch::spawn(config.clone(), secret).ok()
    }
}

#[cfg(test)]
pub(crate) fn ready_operation(
    generation: u64,
    result: MailResult<MailOperationOutput>,
) -> MailOperation {
    MailOperation {
        generation,
        cancel: OperationCancel {
            cancelled: Arc::new(AtomicBool::new(false)),
            smtp_wire: None,
            task_cancel: None,
        },
        inner: MailOperationInner::Settled(result),
    }
}

// Dispatches one libcurl transport call onto `dispatcher`.
//
// The returned [`MailOperation`] settles exactly once per generation. `run`
// receives the flag [`OperationCancel::cancel`] sets, and a dispatcher
// shutdown sets it too, so a cancelled or queued call aborts or never opens a
// socket.
pub(super) fn submit_operation(
    dispatcher: &BlockingTaskDispatcher,
    generation: u64,
    run: impl FnOnce(Arc<AtomicBool>) -> MailResult<MailOperationOutput> + Send + 'static,
) -> MailOperation {
    submit_operation_with_smtp_wire(dispatcher, generation, None, run)
}

pub(super) fn submit_smtp_operation(
    dispatcher: &BlockingTaskDispatcher,
    generation: u64,
    run: impl FnOnce(Arc<AtomicBool>, Arc<SmtpWireState>) -> MailResult<MailOperationOutput>
    + Send
    + 'static,
) -> MailOperation {
    let smtp_wire = Arc::new(SmtpWireState::new());
    let closure_wire = Arc::clone(&smtp_wire);
    submit_operation_with_smtp_wire(dispatcher, generation, Some(smtp_wire), move |cancel| {
        run(cancel, closure_wire)
    })
}

fn submit_operation_with_smtp_wire(
    dispatcher: &BlockingTaskDispatcher,
    generation: u64,
    smtp_wire: Option<Arc<SmtpWireState>>,
    run: impl FnOnce(Arc<AtomicBool>) -> MailResult<MailOperationOutput> + Send + 'static,
) -> MailOperation {
    let cancelled = Arc::new(AtomicBool::new(false));
    let closure_cancelled = Arc::clone(&cancelled);
    let task = dispatcher.submit(generation, move |ctx| {
        if ctx.is_cancelled() {
            closure_cancelled.store(true, Ordering::Release);
        }
        run(closure_cancelled)
    });
    let task_cancel = task.cancellation();
    MailOperation {
        generation,
        cancel: OperationCancel {
            cancelled,
            smtp_wire,
            task_cancel: Some(task_cancel),
        },
        inner: MailOperationInner::Dispatched(task),
    }
}

fn probe_account(config: &AccountConfig, secret: &Secret, cancel: &AtomicBool) -> MailResult<()> {
    validate_supported_config(config)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(MailFailure::new(
            MailFailureKind::Cancelled,
            "operation cancelled before IMAP probe",
        ));
    }
    let url = imap_endpoint_url(
        &config.incoming.server,
        config.incoming.port,
        config.incoming.encryption,
        "INBOX",
    )?;
    let _ = perform_imap(
        config,
        secret,
        cancel,
        &url,
        Some("NOOP"),
        MAX_CONTROL_RESPONSE_BYTES,
    )?;
    Ok(())
}

const INITIAL_BODY_BYTES: u32 = 8192;

fn verify_selection(selected: &[u8], expected: u32) -> MailResult<()> {
    if expected == 0 || parse_uid_validity(selected)? != expected {
        return Err(MailFailure::new(
            MailFailureKind::Protocol,
            "IMAP mailbox changed before selection",
        ));
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub(super) struct FlagCheckpoint {
    config: AccountConfig,
    name: String,
    validity: u32,
    modseq: u64,
    flags: HashMap<u32, RetainedMessage>,
}

fn highest_modseq(selected: &[u8]) -> MailResult<Option<u64>> {
    Ok(parse_responses(selected)?
        .into_iter()
        .find_map(|r| match r {
            Response::Data {
                outcome:
                    imap_proto::Outcome {
                        code: Some(imap_proto::ResponseCode::HighestModSeq(value)),
                        ..
                    },
                ..
            } if value > 0 => Some(value),
            _ => None,
        }))
}

pub(super) fn sync_mailbox(
    sync_generation: u64,
    request: &SyncRequest,
    cancel: &AtomicBool,
    mailbox: MailboxKind,
    checkpoint: &Mutex<Option<FlagCheckpoint>>,
) -> MailResult<SyncBatch> {
    let SyncRequest {
        config,
        secret,
        known,
        check_older,
        bodies,
    } = request;
    validate_supported_config(config)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(MailFailure::new(
            MailFailureKind::Cancelled,
            "operation cancelled before IMAP sync",
        ));
    }
    let root_url = imap_endpoint_url(
        &config.incoming.server,
        config.incoming.port,
        config.incoming.encryption,
        "",
    )?;
    // One connection and one login for the whole sync, and one command per
    // page of messages rather than one per message.
    let mut session = ImapSession::open(config, secret, cancel, &root_url)?;
    let mailbox_name = imap_quoted(&session_mailbox_name(&mut session, config, mailbox)?);
    let status_command = format!("STATUS {mailbox_name} (MESSAGES UIDVALIDITY)");
    let status = session
        .run(&status_command, MAX_CONTROL_RESPONSE_BYTES)
        .inspect_err(|_| forget_mailbox_names(config))?;
    let uid_validity = parse_uid_validity(&status)?;
    let message_count = parse_message_count(&status)?;
    let window_search = window_search_command(message_count, SYNC_WINDOW_MESSAGES);
    let capabilities = session.run("CAPABILITY", MAX_CONTROL_RESPONSE_BYTES)?;
    let option = if capabilities
        .split(u8::is_ascii_whitespace)
        .any(|word| word.eq_ignore_ascii_case(b"CONDSTORE"))
    {
        " (CONDSTORE)"
    } else {
        ""
    };
    let selected = session.run(
        &format!("EXAMINE {mailbox_name}{option}"),
        MAX_CONTROL_RESPONSE_BYTES,
    )?;
    verify_selection(&selected, uid_validity)?;
    let search_window = |session: &mut ImapSession<'_>| -> MailResult<UidPopulation> {
        let Some(command) = window_search.as_deref() else {
            return bounded_uid_population(Vec::new());
        };
        let search = session.run(command, MAX_CONTROL_RESPONSE_BYTES)?;
        bounded_uid_population(parse_search_uids(&search)?)
    };
    let population = search_window(&mut session)?;
    if population.uids.len() != message_count.min(SYNC_WINDOW_MESSAGES) as usize {
        return Err(MailFailure::new(
            MailFailureKind::Protocol,
            "incomplete IMAP search window",
        ));
    }
    // Keep ordinary short messages available offline. A larger literal must
    // never be decoded as a complete MIME part merely because the prefix parses.
    let items = format!(
        "(UID FLAGS INTERNALDATE ENVELOPE RFC822.SIZE BODY.PEEK[]<0.{INITIAL_BODY_BYTES}>)"
    );
    let known: std::collections::HashSet<u32> = known
        .iter()
        .filter(|(validity, _)| *validity == uid_validity)
        .map(|(_, uid)| *uid)
        .collect();
    let mut requested: Vec<_> = bodies
        .iter()
        .filter_map(|&(validity, uid)| {
            (validity == uid_validity && known.contains(&uid)).then_some(uid)
        })
        .take(8)
        .collect();
    requested.sort_unstable();
    requested.dedup();
    let (kept, fresh): (Vec<u32>, Vec<u32>) =
        population.uids.iter().partition(|uid| known.contains(uid));
    let kept: Vec<_> = kept
        .into_iter()
        .filter(|uid| !requested.contains(uid))
        .collect();
    // A mod-sequence covers flags, not membership. Always check the UID
    // window, even when no cached flag has changed.
    let modseq = highest_modseq(&selected)?;
    let previous = checkpoint.lock().ok().and_then(|guard| {
        guard
            .as_ref()
            .filter(|last| {
                last.config == *config
                    && last.name == mailbox_name
                    && last.validity == uid_validity
                    && modseq.is_some_and(|value| value >= last.modseq)
                    && kept.iter().all(|uid| last.flags.contains_key(uid))
            })
            .cloned()
    });
    let retained = if kept.is_empty() {
        Vec::new()
    } else if let Some(mut last) = previous {
        if Some(last.modseq) != modseq {
            let response = session.run(
                &format!(
                    "UID FETCH {} (UID FLAGS) (CHANGEDSINCE {})",
                    uid_set(&kept),
                    last.modseq
                ),
                MAX_CONTROL_RESPONSE_BYTES,
            )?;
            for (uid, seen, flagged) in parse_uid_flags(&response, &kept)? {
                last.flags
                    .insert(uid, RetainedMessage { uid, seen, flagged });
            }
        }
        kept.iter().map(|uid| last.flags[uid]).collect()
    } else {
        let flags = fetch_uid_flags(&mut session, &kept)?;
        if flags.len() != kept.len() {
            return Err(MailFailure::new(
                MailFailureKind::Protocol,
                "IMAP flags response missed a message",
            ));
        }
        flags
            .into_iter()
            .map(|(uid, seen, flagged)| RetainedMessage { uid, seen, flagged })
            .collect()
    };
    let fresh = UidPopulation { uids: fresh };
    let mut messages = fetch_uid_pages(
        sync_generation,
        &config.id,
        mailbox,
        uid_validity,
        &fresh,
        |uids| {
            session.run(
                &format!("UID FETCH {} {items}", uid_set(uids)),
                MAX_FETCH_RESPONSE_BYTES,
            )
        },
    )?;
    let older_than_uid = (message_count > SYNC_WINDOW_MESSAGES)
        .then(|| population.uids.first().copied())
        .flatten();
    let mut missing_older_uids = HashSet::new();
    if let Some(first) = older_than_uid
        && (!check_older.is_empty() || !requested.is_empty())
    {
        let mut uids: Vec<_> = check_older
            .iter()
            .filter_map(|&(validity, uid)| (validity == uid_validity && uid < first).then_some(uid))
            .collect();
        uids.extend(requested.iter().copied().filter(|uid| *uid < first));
        uids.sort_unstable();
        uids.dedup();
        for page in uids.chunks(500) {
            let response = session.run(
                &format!("UID SEARCH UID {}", uid_set(page)),
                MAX_CONTROL_RESPONSE_BYTES,
            )?;
            let present = bounded_uid_population(parse_search_uids(&response)?)?;
            if !present
                .uids
                .iter()
                .all(|uid| page.binary_search(uid).is_ok())
            {
                return Err(MailFailure::new(
                    MailFailureKind::Protocol,
                    "IMAP search returned a UID outside the requested set",
                ));
            }
            missing_older_uids.extend(
                page.iter()
                    .copied()
                    .filter(|uid| present.uids.binary_search(uid).is_err()),
            );
        }
    }
    requested.retain(|uid| {
        population.uids.binary_search(uid).is_ok()
            || (older_than_uid.is_some_and(|first| *uid < first)
                && !missing_older_uids.contains(uid))
    });
    if !requested.is_empty() {
        let probe = MAX_MESSAGE_BODY_BYTES + 1;
        messages.extend(fetch_uid_pages(
            sync_generation,
            &config.id,
            mailbox,
            uid_validity,
            &UidPopulation { uids: requested },
            |uids| {
                session.run(
                    &format!(
                        "UID FETCH {} (UID FLAGS INTERNALDATE ENVELOPE RFC822.SIZE BODY.PEEK[]<0.{probe}>)",
                        uid_set(uids)
                    ),
                    MAX_FETCH_RESPONSE_BYTES,
                )
            },
        )?);
    }
    let verified = search_window(&mut session)?;
    let final_status = session.run(&status_command, MAX_CONTROL_RESPONSE_BYTES)?;
    if verified.uids != population.uids
        || parse_message_count(&final_status)? != message_count
        || parse_uid_validity(&final_status)? != uid_validity
    {
        return Err(MailFailure::new(
            MailFailureKind::Protocol,
            "IMAP mailbox identity changed during synchronization",
        ));
    }
    if let Ok(mut guard) = checkpoint.lock() {
        *guard = modseq.map(|modseq| FlagCheckpoint {
            config: config.clone(),
            name: mailbox_name,
            validity: uid_validity,
            modseq,
            flags: retained
                .iter()
                .copied()
                .chain(messages.iter().map(|m| RetainedMessage {
                    uid: m.body_completion.uid,
                    seen: !m.message.unread,
                    flagged: m.message.flagged,
                }))
                .map(|entry| (entry.uid, entry))
                .collect(),
        });
    }
    let coverage = bounded_sync_coverage(SyncCoverage::Complete, messages.len(), &messages);
    Ok(SyncBatch {
        older_than_uid,
        missing_older_uids,
        retained,
        account_id: config.id.clone(),
        mailbox,
        uid_validity,
        sync_generation,
        coverage,
        messages,
    })
}

// Waits before each look for a copy the submission server filed in Sent
// itself; such servers file asynchronously, shortly after accepting it.
pub(super) const SENT_COPY_CHECKS: [std::time::Duration; 3] = [
    std::time::Duration::ZERO,
    std::time::Duration::from_secs(1),
    std::time::Duration::from_secs(2),
];

const GOOGLE_SMTP_HOSTS: [&str; 2] = ["smtp.gmail.com", "smtp.googlemail.com"];
const MICROSOFT_SMTP_HOSTS: [&str; 2] = ["smtp.office365.com", "smtp-mail.outlook.com"];
const MICROSOFT_IMAP_HOSTS: [&str; 2] = ["outlook.office365.com", "imap-mail.outlook.com"];

fn host_in(host: &str, hosts: &[&str]) -> bool {
    let host = host.trim().trim_end_matches('.');
    hosts.iter().any(|known| host.eq_ignore_ascii_case(known))
}

// Stores an accepted message in the account's Sent mailbox, marked read,
// unless the submission server already filed its own copy there.
pub(super) fn append_sent_copy(
    request: &AppendRequest,
    cancel: &AtomicBool,
) -> MailResult<MailOperationOutput> {
    append_sent_copy_with_checks(request, cancel, &SENT_COPY_CHECKS)
}

pub(super) fn append_sent_copy_with_checks(
    request: &AppendRequest,
    cancel: &AtomicBool,
    checks: &[std::time::Duration],
) -> MailResult<MailOperationOutput> {
    let config = &request.config;
    validate_supported_config(config)?;
    let root_url = imap_endpoint_url(
        &config.incoming.server,
        config.incoming.port,
        config.incoming.encryption,
        "",
    )?;
    // Microsoft 365 and Outlook.com file authenticated SMTP submissions in
    // Sent Items; Gmail files mail sent through its SMTP server in Sent Mail.
    if host_in(&config.smtp.server, &MICROSOFT_SMTP_HOSTS)
        && host_in(&config.incoming.server, &MICROSOFT_IMAP_HOSTS)
    {
        return Ok(MailOperationOutput::SentFiledByServer);
    }
    let mut session = ImapSession::open(config, &request.secret, cancel, &root_url)?;
    if host_in(&config.smtp.server, &GOOGLE_SMTP_HOSTS) {
        let capabilities = session.run("CAPABILITY", MAX_CONTROL_RESPONSE_BYTES)?;
        if capabilities
            .split(u8::is_ascii_whitespace)
            .any(|word| word.eq_ignore_ascii_case(b"X-GM-EXT-1"))
        {
            return Ok(MailOperationOutput::SentFiledByServer);
        }
    }
    let mailbox = imap_quoted(&session_mailbox_name(
        &mut session,
        config,
        MailboxKind::Sent,
    )?);
    if let Some(message_id) = searchable_message_id(&request.mime)
        && filed_by_server(&mut session, &mailbox, &message_id, cancel, checks)?
    {
        return Ok(MailOperationOutput::SentFiledByServer);
    }
    session.append(&mailbox, "(\\Seen)", &request.mime)?;
    Ok(MailOperationOutput::SentAppended)
}

// Whether `mailbox` holds a message with `message_id` within the check
// schedule. A server that refuses the search gets the client's copy.
fn filed_by_server(
    session: &mut ImapSession<'_>,
    mailbox: &str,
    message_id: &str,
    cancel: &AtomicBool,
    checks: &[std::time::Duration],
) -> MailResult<bool> {
    if session
        .run(&format!("EXAMINE {mailbox}"), MAX_CONTROL_RESPONSE_BYTES)
        .is_err()
    {
        return Ok(false);
    }
    let search = format!("UID SEARCH HEADER Message-ID {}", imap_quoted(message_id));
    for (index, wait) in checks.iter().enumerate() {
        pause(*wait, cancel)?;
        if index > 0 && session.run("NOOP", MAX_CONTROL_RESPONSE_BYTES).is_err() {
            return Ok(false);
        }
        let Ok(found) = session
            .run(&search, MAX_CONTROL_RESPONSE_BYTES)
            .and_then(|response| parse_search_uids(&response))
        else {
            return Ok(false);
        };
        if !found.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn pause(wait: std::time::Duration, cancel: &AtomicBool) -> MailResult<()> {
    let until = std::time::Instant::now() + wait;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(MailFailure::new(
                MailFailureKind::Cancelled,
                "operation cancelled before saving the sent copy",
            ));
        }
        let left = until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        std::thread::sleep(left.min(std::time::Duration::from_millis(50)));
    }
}

// The message's own `Message-ID`, when it can be searched for as a plain
// ASCII quoted string.
pub(super) fn searchable_message_id(mime: &[u8]) -> Option<String> {
    let end = mime
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap_or(mime.len());
    let head = std::str::from_utf8(&mime[..end]).ok()?;
    let mut value: Option<String> = None;
    for line in head.split("\r\n") {
        if line.starts_with([' ', '\t']) {
            if let Some(value) = value.as_mut() {
                value.push_str(line);
            }
            continue;
        }
        if value.is_some() {
            break;
        }
        if let Some((name, rest)) = line.split_once(':')
            && name.eq_ignore_ascii_case("Message-ID")
        {
            value = Some(rest.to_owned());
        }
    }
    crate::model::address::message_ids(&value?)
        .into_iter()
        .next()
        .filter(|id| {
            id.bytes()
                .all(|byte| byte.is_ascii_graphic() && byte != b'"' && byte != b'\\')
        })
}

pub(crate) const SERVER_SEARCH_LIMIT: usize = 50;

fn session_mailbox_name(
    session: &mut ImapSession<'_>,
    config: &AccountConfig,
    mailbox: MailboxKind,
) -> MailResult<String> {
    let names = if mailbox == MailboxKind::Inbox {
        None
    } else {
        session_mailbox_names(session, config)?
    };
    resolved_mailbox_name(names.as_ref(), mailbox)
}

pub(crate) fn search_needs_body(criteria: &str) -> bool {
    criteria
        .split_ascii_whitespace()
        .any(|key| key.eq_ignore_ascii_case("TEXT") || key.eq_ignore_ascii_case("BODY"))
}

pub(super) fn search_mailbox(
    sync_generation: u64,
    config: &AccountConfig,
    secret: &Secret,
    cancel: &AtomicBool,
    mailbox: MailboxKind,
    known: &[(u32, u32)],
    criteria: &str,
) -> MailResult<SyncBatch> {
    validate_supported_config(config)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(MailFailure::new(
            MailFailureKind::Cancelled,
            "operation cancelled before IMAP search",
        ));
    }
    if criteria.is_empty()
        || criteria
            .chars()
            .any(|c| !c.is_ascii() || c.is_ascii_control())
    {
        return Err(MailFailure::new(
            MailFailureKind::Configuration,
            "IMAP search criteria must be plain ASCII",
        ));
    }
    let root_url = imap_endpoint_url(
        &config.incoming.server,
        config.incoming.port,
        config.incoming.encryption,
        "",
    )?;
    let mut session = ImapSession::open(config, secret, cancel, &root_url)?;
    let mailbox_name = imap_quoted(&session_mailbox_name(&mut session, config, mailbox)?);
    // EXAMINE already supplies both values for the selected mailbox. A
    // separate STATUS costs a round trip and can race a new delivery.
    let selected = session
        .run(
            &format!("EXAMINE {mailbox_name}"),
            MAX_CONTROL_RESPONSE_BYTES,
        )
        .inspect_err(|_| forget_mailbox_names(config))?;
    let uid_validity = parse_uid_validity(&selected)?;
    if uid_validity == 0 {
        return Err(MailFailure::new(
            MailFailureKind::Protocol,
            "invalid mailbox UIDVALIDITY",
        ));
    }
    let mut end = parse_responses(&selected)?
        .into_iter()
        .rev()
        .find_map(|response| match response {
            Response::MailboxData(imap_proto::MailboxDatum::Exists(count)) => Some(count),
            _ => None,
        })
        .ok_or_else(|| {
            MailFailure::new(MailFailureKind::Protocol, "IMAP EXAMINE omitted EXISTS")
        })?;
    let cursor = criteria.strip_prefix("X-MAIL-OLDER ");
    let criteria = if let Some(before) = cursor {
        let uid = before
            .parse::<u32>()
            .ok()
            .filter(|uid| *uid > 0)
            .ok_or_else(|| {
                MailFailure::new(MailFailureKind::Configuration, "invalid older-page cursor")
            })?;
        let position = session.run(
            &format!("UID FETCH {uid} (UID)"),
            MAX_CONTROL_RESPONSE_BYTES,
        )?;
        let sequence = parse_responses(&position)?.into_iter().find_map(|response| match response {
            imap_proto::Response::Fetch(sequence, attributes) if attributes.iter().any(|attribute| matches!(attribute, imap_proto::AttributeValue::Uid(value) if *value == uid)) => Some(sequence),
            _ => None,
        }).ok_or_else(|| MailFailure::new(MailFailureKind::Protocol, "older-page cursor was removed; refresh the mailbox"))?;
        if sequence <= 1 {
            return Ok(SyncBatch {
                older_than_uid: None,
                missing_older_uids: Default::default(),
                retained: Vec::new(),
                account_id: config.id.clone(),
                mailbox,
                uid_validity,
                sync_generation,
                coverage: SyncCoverage::Complete,
                messages: Vec::new(),
            });
        } else {
            format!(
                "{}:{}",
                sequence.saturating_sub(SYNC_WINDOW_MESSAGES).max(1),
                sequence - 1
            )
        }
    } else {
        criteria.to_owned()
    };
    let mut excluded: HashSet<u32> = known
        .iter()
        .filter(|(validity, _)| *validity == uid_validity)
        .map(|(_, uid)| *uid)
        .collect();
    let mut newest = Vec::new();
    // A selective search can skip many empty ranges. Allow up to 64K
    // sequence numbers per command, reserving eleven bytes per possible
    // decimal UID and separator. ALL needs only a small recent window.
    let page = if criteria.eq_ignore_ascii_case("ALL") {
        8192u32
    } else {
        65536
    };
    let limit = MAX_CONTROL_RESPONSE_BYTES.max(11 * page as usize + 4096);
    let paged = cursor.is_none() && end > page;
    while end != 0 {
        let start = end.saturating_sub(page - 1).max(1);
        let command = if paged {
            format!("UID SEARCH {start}:{end} {criteria}")
        } else {
            format!("UID SEARCH {criteria}")
        };
        let found = session.run(&command, limit)?;
        let mut matches = parse_search_uids(&found)?;
        matches.sort_unstable();
        newest.extend(
            matches
                .into_iter()
                .rev()
                .filter(|uid| excluded.insert(*uid))
                .take(SERVER_SEARCH_LIMIT - newest.len()),
        );
        if !paged || newest.len() == SERVER_SEARCH_LIMIT {
            break;
        }
        end = start - 1;
    }
    newest.sort_unstable();
    let population = bounded_uid_population(newest)?;
    let probe = if search_needs_body(&criteria) {
        MAX_MESSAGE_BODY_BYTES + 1
    } else {
        INITIAL_BODY_BYTES
    };
    let items = format!("(UID FLAGS INTERNALDATE ENVELOPE RFC822.SIZE BODY.PEEK[]<0.{probe}>)");
    let messages = fetch_uid_pages(
        sync_generation,
        &config.id,
        mailbox,
        uid_validity,
        &population,
        |uids| {
            session.run(
                &format!("UID FETCH {} {items}", uid_set(uids)),
                MAX_FETCH_RESPONSE_BYTES,
            )
        },
    )?;
    let coverage = bounded_sync_coverage(SyncCoverage::Complete, population.uids.len(), &messages);
    Ok(SyncBatch {
        older_than_uid: None,
        missing_older_uids: Default::default(),
        retained: Vec::new(),
        account_id: config.id.clone(),
        mailbox,
        uid_validity,
        sync_generation,
        coverage,
        messages,
    })
}

fn reconcile_and_apply_mutation(
    request: MutationRequest,
    cancel: &AtomicBool,
) -> MailResult<MutationResult> {
    use crate::local_state::ServerMutationKind;

    let MutationRequest {
        config,
        mutation,
        secret,
    } = request;
    let first = mutation.server_targets.first().ok_or_else(|| {
        MailFailure::new(
            MailFailureKind::Configuration,
            "IMAP mutation has no exact server targets",
        )
    })?;
    if mutation.server_targets.len() > MAX_MESSAGES_PER_SYNC {
        return Err(MailFailure::new(
            MailFailureKind::Configuration,
            "IMAP mutation exceeds the bounded target count",
        ));
    }
    if mutation.server_targets.iter().any(|target| {
        target.account_id != config.id
            || target.account_id != first.account_id
            || target.mailbox != first.mailbox
            || target.uid_validity != first.uid_validity
            || target.uid == 0
    }) {
        return Err(MailFailure::new(
            MailFailureKind::Configuration,
            "IMAP mutation targets cross an identity boundary",
        ));
    }
    let root_url = imap_endpoint_url(
        &config.incoming.server,
        config.incoming.port,
        config.incoming.encryption,
        "",
    )?;
    let destination = match &mutation.kind {
        ServerMutationKind::Move(destination) => Some(*destination),
        _ => None,
    };
    let mut session = ImapSession::open(&config, &secret, cancel, &root_url)?;
    let names = if first.mailbox == MailboxKind::Inbox
        && destination.is_none_or(|destination| destination == MailboxKind::Inbox)
    {
        None
    } else {
        session_mailbox_names(&mut session, &config)?
    };
    let mailbox_name = resolved_mailbox_name(names.as_ref(), first.mailbox)?;
    let destination_name = match destination {
        Some(destination) => match resolved_mailbox_name(names.as_ref(), destination) {
            Ok(name) => Some(name),
            Err(error) if error.kind == MailFailureKind::Unavailable => {
                return Ok(MutationResult {
                    mutation_id: mutation.id,
                    disposition: MutationDisposition::DestinationMissing,
                    missing_target_ids: Vec::new(),
                });
            }
            Err(error) => return Err(error),
        },
        None => None,
    };
    // A UID is meaningful only in the selected mailbox. Keep the selection,
    // comparison and write on one connection, including post-write checks.
    let selected = session
        .run(
            &format!("SELECT {}", imap_quoted(&mailbox_name)),
            MAX_CONTROL_RESPONSE_BYTES,
        )
        .inspect_err(|_| forget_mailbox_names(&config))?;
    if parse_uid_validity(&selected)? != first.uid_validity {
        return Ok(MutationResult {
            mutation_id: mutation.id,
            disposition: MutationDisposition::StaleIdentity,
            missing_target_ids: mutation.target_ids,
        });
    }
    let requested_uids = mutation
        .server_targets
        .iter()
        .map(|target| target.uid)
        .collect::<Vec<_>>();
    let before = fetch_uid_flags(&mut session, &requested_uids)?;
    let mut missing_target_ids = mutation
        .server_targets
        .iter()
        .filter(|target| !before.iter().any(|(uid, _, _)| *uid == target.uid))
        .map(|target| target.message_id.clone())
        .collect::<Vec<_>>();
    let present = requested_uids
        .iter()
        .copied()
        .filter(|uid| before.iter().any(|(present, _, _)| present == uid))
        .collect::<Vec<_>>();
    if present.is_empty() {
        return Ok(MutationResult {
            mutation_id: mutation.id,
            disposition: MutationDisposition::AlreadyApplied,
            missing_target_ids,
        });
    }

    let present_set = present
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let command = match &mutation.kind {
        ServerMutationKind::SetUnread(unread) => {
            let flag = "\\Seen";
            let all_match = present.iter().all(|uid| {
                before
                    .iter()
                    .find(|(candidate, _, _)| candidate == uid)
                    .is_some_and(|(_, seen, _)| *seen == !*unread)
            });
            if all_match {
                return Ok(MutationResult {
                    mutation_id: mutation.id,
                    disposition: MutationDisposition::AlreadyApplied,
                    missing_target_ids,
                });
            }
            format!(
                "UID STORE {present_set} {}FLAGS.SILENT ({flag})",
                if *unread { "-" } else { "+" }
            )
        }
        ServerMutationKind::SetFlagged(flagged) => {
            let flag = "\\Flagged";
            let all_match = present.iter().all(|uid| {
                before
                    .iter()
                    .find(|(candidate, _, _)| candidate == uid)
                    .is_some_and(|(_, _, current)| *current == *flagged)
            });
            if all_match {
                return Ok(MutationResult {
                    mutation_id: mutation.id,
                    disposition: MutationDisposition::AlreadyApplied,
                    missing_target_ids,
                });
            }
            format!(
                "UID STORE {present_set} {}FLAGS.SILENT ({flag})",
                if *flagged { "+" } else { "-" }
            )
        }
        ServerMutationKind::Move(destination) => {
            let Some(destination_name) = destination_name.filter(|_| *destination != first.mailbox)
            else {
                return Ok(MutationResult {
                    mutation_id: mutation.id,
                    disposition: MutationDisposition::AlreadyApplied,
                    missing_target_ids,
                });
            };
            format!("UID MOVE {present_set} {}", imap_quoted(&destination_name))
        }
        ServerMutationKind::EmptyMailbox(MailboxKind::Trash)
            if first.mailbox == MailboxKind::Trash =>
        {
            format!("UID STORE {present_set} +FLAGS.SILENT (\\Deleted)")
        }
        _ => {
            return Err(MailFailure::new(
                MailFailureKind::Configuration,
                "unsupported or mismatched IMAP mutation kind",
            ));
        }
    };
    if cancel.load(Ordering::Relaxed) {
        return Err(MailFailure::new(
            MailFailureKind::Cancelled,
            "operation cancelled before IMAP mutation",
        ));
    }
    session
        .run(&command, MAX_CONTROL_RESPONSE_BYTES)
        .inspect_err(|_| forget_mailbox_names(&config))
        .map_err(mutation_uncertain)?;
    if matches!(&mutation.kind, ServerMutationKind::EmptyMailbox(_)) {
        let expunge = format!("UID EXPUNGE {present_set}");
        session
            .run(&expunge, MAX_CONTROL_RESPONSE_BYTES)
            .map_err(mutation_uncertain)?;
    }
    let after = fetch_uid_flags(&mut session, &present).map_err(mutation_uncertain)?;
    if matches!(
        &mutation.kind,
        ServerMutationKind::SetUnread(_) | ServerMutationKind::SetFlagged(_)
    ) {
        for target in &mutation.server_targets {
            if !after.iter().any(|(uid, _, _)| *uid == target.uid)
                && !missing_target_ids.contains(&target.message_id)
            {
                missing_target_ids.push(target.message_id.clone());
            }
        }
    }
    let confirmed = match &mutation.kind {
        ServerMutationKind::SetUnread(unread) => after.iter().all(|(_, seen, _)| *seen == !*unread),
        ServerMutationKind::SetFlagged(flagged) => {
            after.iter().all(|(_, _, current)| *current == *flagged)
        }
        ServerMutationKind::Move(_) | ServerMutationKind::EmptyMailbox(_) => after.is_empty(),
        _ => false,
    };
    if !confirmed {
        return Err(MailFailure::new(
            MailFailureKind::MutationUncertain,
            "IMAP mutation could not be confirmed after the command",
        ));
    }
    Ok(MutationResult {
        mutation_id: mutation.id,
        disposition: MutationDisposition::Applied,
        missing_target_ids,
    })
}

fn fetch_uid_flags(
    session: &mut ImapSession<'_>,
    uids: &[u32],
) -> MailResult<Vec<(u32, bool, bool)>> {
    let response = session.run(
        &format!("UID FETCH {} (UID FLAGS)", uid_set(uids)),
        MAX_CONTROL_RESPONSE_BYTES,
    )?;
    parse_uid_flags(&response, uids)
}

fn parse_uid_flags(response: &[u8], requested: &[u32]) -> MailResult<Vec<(u32, bool, bool)>> {
    let requested: HashSet<_> = requested.iter().copied().collect();
    let mut received = HashSet::new();
    let mut found = Vec::new();
    for response in parse_responses(response)? {
        let Response::Fetch(_, attributes) = response else {
            continue;
        };
        let mut uid = None;
        let mut flags = None;
        for attribute in attributes {
            match attribute {
                AttributeValue::Uid(value) if uid.is_none() => uid = Some(value),
                AttributeValue::Flags(values) if flags.is_none() => flags = Some(values),
                AttributeValue::Uid(_) | AttributeValue::Flags(_) => {
                    return Err(MailFailure::new(
                        MailFailureKind::Protocol,
                        "duplicate IMAP flag attributes",
                    ));
                }
                _ => {}
            }
        }
        {
            let uid = uid.ok_or_else(|| {
                MailFailure::new(MailFailureKind::Protocol, "IMAP flag UID missing")
            })?;
            if !requested.contains(&uid) || !received.insert(uid) {
                return Err(MailFailure::new(
                    MailFailureKind::Protocol,
                    "unexpected or duplicate IMAP flag identity",
                ));
            }
            let flags = flags
                .ok_or_else(|| MailFailure::new(MailFailureKind::Protocol, "IMAP FLAGS missing"))?;
            let seen = flags.iter().any(|flag| flag.eq_ignore_ascii_case("\\Seen"));
            let flagged = flags
                .iter()
                .any(|flag| flag.eq_ignore_ascii_case("\\Flagged"));
            found.push((uid, seen, flagged));
        }
    }
    Ok(found)
}

fn mutation_uncertain(error: MailFailure) -> MailFailure {
    MailFailure::new(
        MailFailureKind::MutationUncertain,
        format!("{} after IMAP mutation began", error.diagnostic()),
    )
}

// How long one `IDLE` waits before it is renewed: under the 29 minutes RFC
// 2177 allows, and under the ten minutes after which some providers drop a
// silent connection.
const IDLE_RENEWAL: std::time::Duration = std::time::Duration::from_secs(9 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WatchProgress {
    Ready,
    Changed,
}

// IDLE blocks until server activity, renewal or wake.
// Connection/authentication failures and unsupported IDLE return a MailFailure.
pub(crate) fn watch_inbox(
    config: &AccountConfig,
    secret: &Secret,
    cancel: &AtomicBool,
    wake: &std::os::unix::net::UnixStream,
    mut progress: impl FnMut(WatchProgress),
) -> MailResult<()> {
    validate_supported_config(config)?;
    let root_url = imap_endpoint_url(
        &config.incoming.server,
        config.incoming.port,
        config.incoming.encryption,
        "",
    )?;
    let mut session = ImapSession::open(config, secret, cancel, &root_url)?;
    let capabilities = session.run("CAPABILITY", MAX_CONTROL_RESPONSE_BYTES)?;
    let offers_idle = capabilities
        .split(u8::is_ascii_whitespace)
        .any(|word| word.eq_ignore_ascii_case(b"IDLE"));
    if !offers_idle {
        return Err(MailFailure::new(
            MailFailureKind::Unavailable,
            "the IMAP server does not offer IDLE",
        ));
    }
    session.run("EXAMINE INBOX", MAX_CONTROL_RESPONSE_BYTES)?;
    progress(WatchProgress::Ready);
    loop {
        match session.idle(wake, IDLE_RENEWAL)? {
            IdleOutcome::Changed => progress(WatchProgress::Changed),
            IdleOutcome::Quiet => {}
            IdleOutcome::Stopped => return Ok(()),
        }
    }
}
