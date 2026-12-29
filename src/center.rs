//! Mailbox navigation and bounded message queries.
//! Message access requires consent. Prepared mail opens an unsent composer and
//! remains bound to its source account and review identity. No API sends mail.

use enzui_iced_agent::center::{
    AppFunction, AppFunctionRegistry, AppMetadata, CenterFailure, CenterHost, CenterOutcome,
    CenterProvision, CenterTurn, ConnectorEvent, ConsentScope, FunctionRisk, FunctionSpec,
    object_schema,
};
use serde::Deserialize;
use serde_json::{Value, json};

mod read;

use super::*;
use crate::model::{FavoriteKind, MailboxKind, MessageLocation, SidebarSelection};

// The app id the center credential is enrolled under.
pub(crate) const CENTER_APP_ID: &str = "dev.enzim.Mail";
pub(crate) const LIST_LIMIT_MAX: usize = 50;

const MAILBOXES: [(&str, FavoriteKind); 4] = [
    ("inbox", FavoriteKind::Inbox),
    ("flagged", FavoriteKind::Flagged),
    ("drafts", FavoriteKind::Drafts),
    ("sent", FavoriteKind::Sent),
];

pub(crate) const PREPARE_RECIPIENTS_MAX: usize = 20;
pub(crate) const PREPARE_BODY_MAX: usize = 64 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CenterCall {
    ListMailboxes,
    SearchMessages {
        query: Option<String>,
        mailbox: Option<FavoriteKind>,
        limit: usize,
        offset: usize,
    },
    ReadMessage(read::ReadArgs),
    MarkRead {
        message_id: String,
        read: bool,
    },
    MoveMessage {
        message_id: String,
        destination: MailboxKind,
    },
    DeleteMessage {
        message_id: String,
    },
    PrepareSend(PreparedMessage),
    ReviewStatus {
        review_id: String,
        account: String,
    },
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct PreparedMessage {
    #[serde(default)]
    account: Option<String>,
    to: Vec<String>,
    #[serde(default)]
    cc: Vec<String>,
    subject: String,
    body: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StatusArgs {
    review_id: String,
    account: String,
}

#[derive(Debug)]
pub(crate) struct AgentReview {
    pub(crate) id: enzui_iced_agent::center::review::ReviewId,
    pub(crate) account: String,
    pub(crate) key: String,
    pub(crate) prepared: u64,
    pub(crate) sent_id: Option<String>,
    pub(crate) sent_account: Option<String>,
    pub(crate) sent_revision: Option<u64>,
}

#[derive(Debug, Default)]
pub(crate) struct ReviewOutcomes(std::collections::VecDeque<(String, bool)>);

impl ReviewOutcomes {
    const CAPACITY: usize = 64;

    fn record(&mut self, id: &str, sent_as_prepared: bool) {
        if self.0.len() == Self::CAPACITY {
            self.0.pop_front();
        }
        self.0.push_back((id.to_owned(), sent_as_prepared));
    }

    fn sent_as_prepared(&self, id: &str) -> Option<bool> {
        self.0
            .iter()
            .find(|(known, _)| known == id)
            .map(|(_, same)| *same)
    }
}

// The content a review is bound to: account, recipients, subject and body, as
// meaning rather than formatting, so field normalisation (a trailing newline,
// recipient separators) is not mistaken for the person's edits.
pub(crate) fn content_revision(
    account: &str,
    to: &str,
    cc: &str,
    bcc: &str,
    subject: &str,
    body: &str,
) -> u64 {
    use std::hash::{Hash, Hasher};
    fn recipients(line: &str) -> Vec<&str> {
        line.split([',', ';'])
            .map(str::trim)
            .filter(|address| !address.is_empty())
            .collect()
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    account.hash(&mut hasher);
    for line in [to, cc, bcc] {
        recipients(line).hash(&mut hasher);
    }
    subject.trim().hash(&mut hasher);
    body.trim_end().hash(&mut hasher);
    hasher.finish()
}

fn valid_address(address: &str) -> bool {
    let address = address.trim();
    !address.is_empty()
        && address.len() <= 254
        && address.contains('@')
        && !address
            .chars()
            .any(|c| c.is_control() || c == ',' || c == ';')
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum MailboxName {
    Inbox,
    Flagged,
    Drafts,
    Sent,
}

impl MailboxName {
    fn kind(&self) -> FavoriteKind {
        match self {
            Self::Inbox => FavoriteKind::Inbox,
            Self::Flagged => FavoriteKind::Flagged,
            Self::Drafts => FavoriteKind::Drafts,
            Self::Sent => FavoriteKind::Sent,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    mailbox: Option<MailboxName>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MarkReadArgs {
    message_id: String,
    read: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum MoveDestination {
    Inbox,
    Archive,
    Junk,
    Drafts,
}

impl MoveDestination {
    fn kind(&self) -> MailboxKind {
        match self {
            Self::Inbox => MailboxKind::Inbox,
            Self::Archive => MailboxKind::Archive,
            Self::Junk => MailboxKind::Junk,
            Self::Drafts => MailboxKind::Drafts,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MoveArgs {
    message_id: String,
    destination: MoveDestination,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MessageIdArgs {
    message_id: String,
}

fn mailbox_schema() -> Value {
    json!({"type": "string", "enum": ["inbox", "flagged", "drafts", "sent"]})
}

fn destination_schema() -> Value {
    json!({"type": "string", "enum": ["inbox", "archive", "junk", "drafts"]})
}

pub(crate) fn registry() -> AppFunctionRegistry<CenterCall> {
    let mailboxes = FunctionSpec::new(
        "list_mailboxes",
        "List mailboxes",
        "Lists the favourite mailboxes across accounts with their message and unread counts.",
        object_schema(json!({}), &[]),
        object_schema(
            json!({"mailboxes": {"type": "array", "items": object_schema(json!({
                "mailbox": mailbox_schema(),
                "messages": {"type": "integer"},
                "unread": {"type": "integer"}
            }), &["mailbox", "messages", "unread"])}}),
            &["mailboxes"],
        ),
        FunctionRisk::SensitiveRead,
        vec![
            ConsentScope::Once,
            ConsentScope::Session,
            ConsentScope::Always,
        ],
    );
    let address = json!({"type": "string", "minLength": 3, "maxLength": 254});
    let prepare = FunctionSpec::new(
        "prepare_send",
        "Prepare a message for the person to send",
        "Opens Mail's compose window with this message for the person to review. It \
         does not send: only the person's own Send does, and they may edit or discard \
         it. Returns a review id with state awaiting_user; read review_status for the \
         outcome instead of waiting. Plain text only. The account defaults to the \
         active one. Refused while the person is already writing a message.",
        object_schema(
            json!({
                "account": {"type": "string", "minLength": 1, "maxLength": 128},
                "to": {"type": "array", "items": address, "minItems": 1,
                       "maxItems": PREPARE_RECIPIENTS_MAX},
                "cc": {"type": "array", "items": address, "maxItems": PREPARE_RECIPIENTS_MAX},
                "subject": {"type": "string", "maxLength": 998},
                "body": {"type": "string", "maxLength": PREPARE_BODY_MAX}
            }),
            &["to", "subject", "body"],
        ),
        object_schema(
            json!({
                "review_id": {"type": "string"},
                "state": {"type": "string", "enum": ["awaiting_user"]},
                "account": {"type": "string"},
                "from": {"type": "string"}
            }),
            &["review_id", "state", "account", "from"],
        ),
        FunctionRisk::ExternalSideEffect,
        vec![ConsentScope::Once],
    )
    .required_capabilities(vec![
        enzui_iced_agent::center::review::USER_REVIEW_CAPABILITY.to_owned(),
    ]);
    let status = FunctionSpec::new(
        "review_status",
        "Status of a prepared message",
        "Reports what the person did with a message prepared by prepare_send: \
         awaiting_user, sending, committed (sent), discarded or superseded. \
         sent_as_prepared says whether the sent text was the prepared text.",
        object_schema(
            json!({
                "review_id": {"type": "string", "minLength": 1, "maxLength": 64},
                "account": {"type": "string", "minLength": 1, "maxLength": 128}
            }),
            &["review_id", "account"],
        ),
        object_schema(
            json!({
                "review_id": {"type": "string"},
                "state": {"type": "string", "enum": [
                    "awaiting_user", "sending", "committed", "discarded", "superseded"
                ]},
                "sent_as_prepared": {"type": ["boolean", "null"]}
            }),
            &["review_id", "state", "sent_as_prepared"],
        ),
        FunctionRisk::SensitiveRead,
        vec![
            ConsentScope::Once,
            ConsentScope::Session,
            ConsentScope::Always,
        ],
    );
    let search = FunctionSpec::new(
        "search_messages",
        "Search or list emails",
        "Search emails by sender or subject in Mail (optional mailbox filter), returning message_ids.",
        object_schema(
            json!({
                "query": {"type": "string", "maxLength": 200},
                "mailbox": mailbox_schema(),
                "limit": {"type": "integer", "minimum": 1, "maximum": LIST_LIMIT_MAX},
                "offset": {"type": "integer", "minimum": 0, "maximum": 4294967295_u64}
            }),
            &[],
        ),
        object_schema(
            json!({
                "messages": {"type": "array", "items": object_schema(json!({
                    "message_id": {"type": "string"},
                    "sender": {"type": "string"},
                    "subject": {"type": "string"},
                    "date": {"type": "string"},
                    "unread": {"type": "boolean"}
                }), &["message_id", "sender", "subject", "date", "unread"])},
                "total": {"type": "integer"},
                "next_offset": {"type": ["integer", "null"]}
            }),
            &["messages", "total", "next_offset"],
        ),
        FunctionRisk::SensitiveRead,
        vec![
            ConsentScope::Once,
            ConsentScope::Session,
            ConsentScope::Always,
        ],
    );
    let mark_read = FunctionSpec::new(
        "mark_read",
        "Mark message read or unread",
        "Marks a message (by message_id from search_messages) as read (true) or unread (false).",
        object_schema(
            json!({
                "message_id": {"type": "string", "minLength": 1, "maxLength": 256},
                "read": {"type": "boolean"}
            }),
            &["message_id", "read"],
        ),
        object_schema(
            json!({
                "message_id": {"type": "string"},
                "read": {"type": "boolean"}
            }),
            &["message_id", "read"],
        ),
        FunctionRisk::Mutating,
        vec![
            ConsentScope::Once,
            ConsentScope::Session,
            ConsentScope::Always,
        ],
    );
    let move_msg = FunctionSpec::new(
        "move_message",
        "Move a message",
        "Moves a message (by message_id from search_messages) to inbox, archive, junk, or drafts. Use delete_message for Trash.",
        object_schema(
            json!({
                "message_id": {"type": "string", "minLength": 1, "maxLength": 256},
                "destination": destination_schema()
            }),
            &["message_id", "destination"],
        ),
        object_schema(
            json!({
                "message_id": {"type": "string"},
                "destination": destination_schema()
            }),
            &["message_id", "destination"],
        ),
        FunctionRisk::Mutating,
        vec![ConsentScope::Once],
    );
    let delete_msg = FunctionSpec::new(
        "delete_message",
        "Delete a message",
        "Moves a message (by message_id from search_messages) to Trash.",
        object_schema(
            json!({
                "message_id": {"type": "string", "minLength": 1, "maxLength": 256}
            }),
            &["message_id"],
        ),
        object_schema(
            json!({
                "deleted_message_id": {"type": "string"},
                "destination": {"type": "string"}
            }),
            &["deleted_message_id", "destination"],
        ),
        FunctionRisk::Destructive,
        vec![ConsentScope::Once],
    );
    AppFunctionRegistry::from_functions(vec![
        AppFunction::new(mailboxes, |_| CenterCall::ListMailboxes).expect("list_mailboxes spec"),
        AppFunction::typed(search, |args: SearchArgs| CenterCall::SearchMessages {
            query: args.query.filter(|q| !q.trim().is_empty()),
            mailbox: args.mailbox.map(|m| m.kind()),
            limit: args.limit.unwrap_or(20).clamp(1, LIST_LIMIT_MAX),
            offset: args.offset,
        })
        .expect("search_messages spec"),
        read::function(),
        AppFunction::typed(mark_read, |args: MarkReadArgs| CenterCall::MarkRead {
            message_id: args.message_id,
            read: args.read,
        })
        .expect("mark_read spec"),
        AppFunction::typed(move_msg, |args: MoveArgs| CenterCall::MoveMessage {
            message_id: args.message_id,
            destination: args.destination.kind(),
        })
        .expect("move_message spec"),
        AppFunction::typed(delete_msg, |args: MessageIdArgs| {
            CenterCall::DeleteMessage {
                message_id: args.message_id,
            }
        })
        .expect("delete_message spec"),
        AppFunction::typed(prepare, CenterCall::PrepareSend).expect("prepare_send spec"),
        AppFunction::typed(status, |args: StatusArgs| CenterCall::ReviewStatus {
            review_id: args.review_id,
            account: args.account,
        })
        .expect("review_status spec"),
    ])
    .expect("the mail registry is valid")
}

pub(crate) fn metadata() -> AppMetadata {
    AppMetadata {
        id: CENTER_APP_ID.into(),
        name: "Mail".into(),
        description: "IMAP mail reader".into(),
        version: env!("CARGO_PKG_VERSION").into(),
    }
}

impl State {
    // Connect to enzui-center when this build opted in and a credential is
    // enrolled for [`CENTER_APP_ID`]; otherwise stay unexposed.
    pub(crate) fn start_center(&mut self) {
        let Some(provision) = CenterProvision::discover(CENTER_APP_ID) else {
            return;
        };
        match CenterHost::spawn(provision, metadata(), registry()) {
            Ok(host) => self.center = Some(host),
            Err(error) => eprintln!("enzim-mail: center connector disabled: {error}"),
        }
    }

    pub(crate) fn center_subscription(&self) -> Subscription<Message> {
        let Some(host) = self.center.as_ref() else {
            return Subscription::none();
        };
        let deadline = host
            .next_deadline()
            .map_or_else(Subscription::none, |deadline| {
                Subscription::run_with(deadline, |deadline| {
                    let deadline = *deadline;
                    iced::futures::stream::once(async move {
                        let wait = deadline
                            .duration_since(std::time::SystemTime::now())
                            .unwrap_or_default();
                        tokio::time::sleep(wait).await;
                        Message::CenterDeadline
                    })
                })
            });
        Subscription::batch([host.subscription(Message::Center), deadline])
    }

    // Final shutdown: refuse new calls, cancel live ones, join the connector.
    pub(crate) fn shutdown_center(&mut self) {
        if let Some(host) = self.center.take() {
            host.shutdown();
        }
    }

    pub(crate) fn center_event(&mut self, event: ConnectorEvent) -> Task<Message> {
        let Some(host) = self.center.as_mut() else {
            return Task::none();
        };
        let update = host.receive_with_ends(event);
        self.waiting_center_calls.retain(|(call, _)| {
            !update
                .ended
                .iter()
                .any(|ended| ended.call == call.reference())
        });
        let CenterTurn::Call(call, request) = update.turn else {
            return Task::none();
        };
        // A cold-started worker registers before mail loads, so the first call waits,
        // bounded by its deadline, instead of failing.
        if self.startup.pending() {
            if self.waiting_center_calls.len() >= WAITING_CALLS_MAX {
                host.fail(call, "busy", "too many calls are waiting for mail to load");
            } else {
                self.waiting_center_calls.push((call, request));
            }
            return Task::none();
        }
        if self.close_committed || self.close_settlement.is_some() {
            host.fail(call, "unavailable", "mail is closing");
            return Task::none();
        }
        let (task, outcome) = self.apply_center_call(request);
        if let Some(host) = self.center.as_mut() {
            host.answer(call, outcome);
        }
        task
    }

    fn apply_center_call(&mut self, request: CenterCall) -> (Task<Message>, CenterOutcome) {
        match request {
            CenterCall::ListMailboxes => {
                let mailboxes: Vec<Value> = MAILBOXES
                    .iter()
                    .map(|(name, kind)| {
                        let selection = SidebarSelection::Favorite(*kind);
                        json!({
                            "mailbox": name,
                            "messages": self.store.message_count(&selection),
                            "unread": self.store.unread_count(&selection),
                        })
                    })
                    .collect();
                (Task::none(), Ok(json!({ "mailboxes": mailboxes })))
            }
            CenterCall::SearchMessages {
                query,
                mailbox,
                limit,
                offset,
            } => {
                if offset > u32::MAX as usize {
                    return (
                        Task::none(),
                        Err(CenterFailure::new(
                            "invalid_arguments",
                            "offset is out of bounds",
                        )),
                    );
                }
                let needle = query
                    .as_deref()
                    .map(|q| q.trim().to_lowercase())
                    .filter(|q| !q.is_empty());
                let kinds: Vec<FavoriteKind> = match mailbox {
                    Some(kind) => vec![kind],
                    None => MAILBOXES.iter().map(|(_, kind)| *kind).collect(),
                };
                let mut seen = std::collections::HashSet::new();
                let mut matched = Vec::new();
                for kind in kinds {
                    let selection = SidebarSelection::Favorite(kind);
                    for message in self.store.sorted_messages(&selection) {
                        if !seen.insert(message.id.clone()) {
                            continue;
                        }
                        let matches_query = needle.as_deref().is_none_or(|q| {
                            message.subject.to_lowercase().contains(q)
                                || message.sender_name.to_lowercase().contains(q)
                                || message.sender_email.to_lowercase().contains(q)
                        });
                        if matches_query {
                            matched.push(json!({
                                "message_id": message.id,
                                "sender": if message.sender_name.is_empty() {
                                    message.sender_email.clone()
                                } else {
                                    message.sender_name.clone()
                                },
                                "subject": message.subject,
                                "date": format!(
                                    "{:04}-{:02}-{:02}",
                                    message.date.year, message.date.month, message.date.day
                                ),
                                "unread": message.unread,
                            }));
                        }
                    }
                }
                let total = matched.len();
                let page: Vec<Value> = matched.into_iter().skip(offset).take(limit).collect();
                let next = offset.saturating_add(page.len());
                let next_offset = if next < total {
                    json!(next)
                } else {
                    Value::Null
                };
                (
                    Task::none(),
                    Ok(json!({
                        "messages": page,
                        "total": total,
                        "next_offset": next_offset,
                    })),
                )
            }
            CenterCall::ReadMessage(args) => (Task::none(), read::message(&self.store, args)),
            CenterCall::MarkRead { message_id, read } => {
                let Some(already) = self.store.message(&message_id).map(|m| m.unread == !read)
                else {
                    return (
                        Task::none(),
                        Err(CenterFailure::new("not_found", "no message has that id")),
                    );
                };
                self.perform_set_unread(std::slice::from_ref(&message_id), !read);
                let applied = already
                    || self
                        .store
                        .message(&message_id)
                        .is_some_and(|m| m.unread == !read);
                if !applied {
                    return (
                        Task::none(),
                        Err(CenterFailure::new(
                            "unavailable",
                            "could not queue read-status change for this message",
                        )),
                    );
                }
                let task = self.start_next_mail_operation();
                (task, Ok(json!({ "message_id": message_id, "read": read })))
            }
            CenterCall::MoveMessage {
                message_id,
                destination,
            } => {
                let target_loc = MessageLocation::Mailbox(destination);
                let Some(already) = self
                    .store
                    .message(&message_id)
                    .map(|m| m.location == target_loc)
                else {
                    return (
                        Task::none(),
                        Err(CenterFailure::new("not_found", "no message has that id")),
                    );
                };
                self.perform_move(std::slice::from_ref(&message_id), destination);
                let applied = already
                    || self
                        .store
                        .message(&message_id)
                        .is_some_and(|m| m.location == target_loc);
                if !applied {
                    return (
                        Task::none(),
                        Err(CenterFailure::new(
                            "unavailable",
                            "could not queue message move",
                        )),
                    );
                }
                let task = self.start_next_mail_operation();
                let dest_name = match destination {
                    MailboxKind::Inbox => "inbox",
                    MailboxKind::Archive => "archive",
                    MailboxKind::Junk => "junk",
                    MailboxKind::Trash => "trash",
                    MailboxKind::Drafts => "drafts",
                    MailboxKind::Sent => "sent",
                };
                (
                    task,
                    Ok(json!({ "message_id": message_id, "destination": dest_name })),
                )
            }
            CenterCall::DeleteMessage { message_id } => {
                let target_loc = MessageLocation::Mailbox(MailboxKind::Trash);
                let Some(already) = self
                    .store
                    .message(&message_id)
                    .map(|m| m.location == target_loc)
                else {
                    return (
                        Task::none(),
                        Err(CenterFailure::new("not_found", "no message has that id")),
                    );
                };
                self.perform_move(std::slice::from_ref(&message_id), MailboxKind::Trash);
                let applied = already
                    || self
                        .store
                        .message(&message_id)
                        .is_some_and(|m| m.location == target_loc);
                if !applied {
                    return (
                        Task::none(),
                        Err(CenterFailure::new(
                            "unavailable",
                            "could not queue message deletion",
                        )),
                    );
                }
                let task = self.start_next_mail_operation();
                (
                    task,
                    Ok(json!({
                        "deleted_message_id": message_id,
                        "destination": "trash"
                    })),
                )
            }
            CenterCall::PrepareSend(message) => self.prepare_send(message),
            CenterCall::ReviewStatus { review_id, account } => {
                (Task::none(), self.review_status(&review_id, &account))
            }
        }
    }
}

pub(crate) const WAITING_CALLS_MAX: usize = 16;

impl State {
    pub(crate) fn answer_waiting_center_calls(&mut self) -> Task<Message> {
        if self.startup.pending() || self.waiting_center_calls.is_empty() {
            return Task::none();
        }
        let waiting = std::mem::take(&mut self.waiting_center_calls);
        let mut tasks = Vec::new();
        for (call, request) in waiting {
            let Some(host) = self.center.as_ref() else {
                break;
            };
            // A call whose deadline passed, or whose connection went away,
            // while it waited is already answered by the host.
            if !host.is_live(&call) {
                continue;
            }
            if self.close_committed || self.close_settlement.is_some() {
                if let Some(host) = self.center.as_mut() {
                    host.fail(call, "unavailable", "mail is closing");
                }
                continue;
            }
            let (task, outcome) = self.apply_center_call(request);
            if let Some(host) = self.center.as_mut() {
                host.answer(call, outcome);
            }
            tasks.push(task);
        }
        Task::batch(tasks)
    }

    fn prepare_send(&mut self, message: PreparedMessage) -> (Task<Message>, CenterOutcome) {
        let refuse = |code: &'static str, text: &str| {
            (Task::none(), Err(CenterFailure::new(code, text.to_owned())))
        };
        if message.to.is_empty()
            || message.to.len() > PREPARE_RECIPIENTS_MAX
            || message.cc.len() > PREPARE_RECIPIENTS_MAX
            || !message
                .to
                .iter()
                .chain(&message.cc)
                .all(|a| valid_address(a))
        {
            return refuse(
                "invalid_arguments",
                "every recipient must be one email address",
            );
        }
        if message.subject.len() > 998
            || message.subject.contains(['\r', '\n'])
            || message.body.len() > PREPARE_BODY_MAX
        {
            return refuse("invalid_arguments", "subject or body is out of bounds");
        }
        let account = message
            .account
            .clone()
            .unwrap_or_else(|| self.active_account_id.clone());
        let Some(from) = self.store.account(&account).map(|a| a.email.clone()) else {
            return refuse("not_found", "no such account");
        };
        if self.pending_send.is_some() {
            return refuse("send_pending", "a message is already waiting to send");
        }
        // The person's own writing is never replaced; an untouched earlier agent
        // message may be, superseding its review.
        if self.compose.open {
            let untouched_agent_draft = self.agent_review.as_ref().is_some_and(|review| {
                self.compose.review_key.as_deref() == Some(review.key.as_str())
                    && self.compose_revision() == review.prepared
            });
            if !untouched_agent_draft {
                return refuse("compose_busy", "the person is writing a message");
            }
        }

        if let Some(previous) = self.agent_review.take() {
            self.reviews.supersede(&previous.account, &previous.key);
        }
        let mut task = self.update(Message::OpenCompose(model::compose::ComposeMode::New));
        if !self.compose.open {
            return (
                task,
                Err(CenterFailure::new("unavailable", "compose could not open")),
            );
        }
        self.compose.from_account_id.clone_from(&account);
        self.compose.to = message.to.join(", ");
        self.compose.cc = message.cc.join(", ");
        self.compose.subject = message.subject;
        self.compose.body = message.body;
        self.compose.format = model::compose::ComposeFormat::Plain;
        self.compose.body_html = None;
        self.sync_body_editor();

        self.review_serial = self.review_serial.wrapping_add(1);
        let key = format!("agent-compose-{}", self.review_serial);
        self.compose.review_key = Some(key.clone());
        let prepared = self.compose_revision();
        let id = self.reviews.open(account.clone(), key.clone(), prepared);
        self.agent_review = Some(AgentReview {
            id: id.clone(),
            account: account.clone(),
            key,
            prepared,
            sent_id: None,
            sent_account: None,
            sent_revision: None,
        });
        task = Task::batch([task, self.present_for_review()]);
        (
            task,
            Ok(json!({
                "review_id": id.as_str(),
                "state": "awaiting_user",
                "account": account,
                "from": from,
            })),
        )
    }

    fn compose_revision(&self) -> u64 {
        content_revision(
            &self.compose.from_account_id,
            &self.compose.to,
            &self.compose.cc,
            &self.compose.bcc,
            &self.compose.subject,
            &self.compose.body,
        )
    }

    fn review_status(&self, review_id: &str, account: &str) -> CenterOutcome {
        let Some(state) = self.reviews.status(&account.to_owned(), review_id) else {
            return Err(CenterFailure::new(
                "not_found",
                "no such review for this account",
            ));
        };
        let sending = state.is_open()
            && self
                .agent_review
                .as_ref()
                .is_some_and(|review| review.id.as_str() == review_id && review.sent_id.is_some());
        let label = if sending { "sending" } else { state.as_str() };
        Ok(json!({
            "review_id": review_id,
            "state": label,
            "sent_as_prepared": self.review_outcomes.sent_as_prepared(review_id),
        }))
    }

    // Review tracking must never initiate submission.
    pub(crate) fn reconcile_review(&mut self) {
        let Some(review) = self.agent_review.as_mut() else {
            return;
        };
        if self.compose.open && self.compose.review_key.as_deref() == Some(review.key.as_str()) {
            review.sent_id = None;
            review.sent_account = None;
            review.sent_revision = None;
            return;
        }
        if let Some(pending) = self.pending_send.as_ref()
            && pending.review_key.as_deref() == Some(review.key.as_str())
        {
            review.sent_id = Some(pending.id.clone());
            review.sent_account = Some(pending.account_id.clone());
            review.sent_revision = Some(content_revision(
                &pending.account_id,
                &pending.to_raw,
                &pending.cc_raw,
                &pending.bcc_raw,
                &pending.subject,
                &pending.body,
            ));
            return;
        }
        let review = self.agent_review.take().expect("tracked review");
        let landed = review.sent_id.as_deref().is_some_and(|id| {
            self.store.message(id).is_some_and(|message| {
                message.location == MessageLocation::Mailbox(MailboxKind::Sent)
            })
        });
        let same_account = review.sent_account.as_deref() == Some(review.account.as_str());
        if landed && same_account {
            if self
                .reviews
                .commit(&review.account, &review.key, review.prepared)
                .is_ok()
            {
                self.review_outcomes.record(
                    review.id.as_str(),
                    review.sent_revision == Some(review.prepared),
                );
            }
        } else {
            self.reviews.discard(&review.account, &review.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_crud_specs_are_flat_and_delete_is_destructive_once() {
        let reg = registry();
        for id in [
            "list_mailboxes",
            "search_messages",
            "read_message",
            "mark_read",
            "move_message",
            "delete_message",
            "prepare_send",
            "review_status",
        ] {
            let desc = reg.descriptor(id).expect("registered");
            assert!(desc.input_schema.get("oneOf").is_none());
        }
        assert!(reg.descriptor("select_mailbox").is_none());
        assert!(reg.descriptor("list_messages").is_none());
        let move_desc = reg.descriptor("move_message").expect("move_message");
        assert_eq!(
            move_desc.input_schema["properties"]["destination"]["enum"],
            json!(["inbox", "archive", "junk", "drafts"])
        );
        let del = reg.descriptor("delete_message").expect("delete_message");
        assert_eq!(del.risk, FunctionRisk::Destructive);
        assert_eq!(del.allowed_consent, vec![ConsentScope::Once]);
    }
}
