use super::*;
use crate::model::types::MessageLocation;
use crate::notification_settings::{Change, MailboxTarget, Preview};
use iced::widget::column;

pub(super) fn pane(s: &State) -> Element<'_, Msg> {
    let tr = |key| crate::l10n::current().text(key);
    let settings = s.notifications.get();
    let general = card(vec![
        enz_preferences_row(tr("mail-notifications-enabled"))
            .icon("bell")
            .switch(settings.enabled, |value| {
                Msg::SetNotificationSettings(Change::Enabled(value))
            })
            .id(iced::advanced::widget::Id::new(
                "mail-notifications-enabled",
            ))
            .into_element(),
        choice_row(
            tr("mail-notifications-default"),
            "inbox",
            iced::advanced::widget::Id::new("mail-notifications-default"),
            vec![tr("mail-notifications-inbox"), tr("mail-notifications-all")],
            usize::from(settings.all_mailboxes),
            |index| Msg::SetNotificationSettings(Change::Scope(index == 1)),
        ),
        choice_row(
            tr("mail-notifications-preview"),
            "eye",
            iced::advanced::widget::Id::new("mail-notifications-preview"),
            vec![
                tr("mail-notifications-preview-full"),
                tr("mail-notifications-preview-sender"),
                tr("mail-notifications-preview-private"),
            ],
            match settings.preview {
                Preview::Full => 0,
                Preview::Sender => 1,
                Preview::Private => 2,
            },
            |index| {
                Msg::SetNotificationSettings(Change::Preview(match index {
                    0 => Preview::Full,
                    1 => Preview::Sender,
                    _ => Preview::Private,
                }))
            },
        ),
    ]);
    let hint = |value: String| {
        enz_text(value)
            .size(TextSize::Footnote)
            .color(t::text_secondary(s.theme_ref()))
    };
    // Preferences load and save failures are reported in the bottom-right corner.
    let mut items: Vec<Element<'_, Msg>> = vec![
        enz_row_section(general)
            .note(tr("mail-notifications-desktop-policy"))
            .into_element(),
        column![
            enz_button(tr("mail-notifications-test"), Msg::TestNotification)
                .id(iced::advanced::widget::Id::new("mail-notifications-test"))
                .enabled(settings.enabled)
                .into_element(),
            hint(tr(if s.startup.preferences.publishable() {
                s.new_mail.status.unwrap_or("mail-notification-idle")
            } else {
                "mail-notification-paused"
            })),
        ]
        .spacing(8)
        .into(),
    ];
    for account in &s.store.accounts {
        let mut rows: Vec<Element<'_, Msg>> = Vec::new();
        for mailbox in &account.mailboxes {
            rows.push(mailbox_row(
                s,
                MailboxTarget {
                    account_id: account.id.clone(),
                    location: MessageLocation::Mailbox(*mailbox),
                },
                crate::l10n::tr(mailbox.label()),
            ));
        }
        items.push(section(&account.email, card(rows)));
    }
    if !s.store.accounts.is_empty() {
        items.push(hint(tr("mail-notifications-mailbox-help")).into());
    }
    enz_row_page(items)
}

fn mailbox_row(s: &State, target: MailboxTarget, label: String) -> Element<'_, Msg> {
    let tr = |key| crate::l10n::current().text(key);
    let settings = s.notifications.get();
    let index = settings
        .overrides
        .get(&target)
        .map_or(0, |value| if *value { 1 } else { 2 });
    let id = format!(
        "mail-notify-mailbox/{:?}/{:?}",
        target.account_id, target.location
    );
    choice_row(
        label,
        "",
        iced::advanced::widget::Id::from(id),
        vec![
            tr("mail-notifications-inherit"),
            tr("mail-notifications-on"),
            tr("mail-notifications-off"),
        ],
        index,
        move |index| {
            Msg::SetNotificationSettings(Change::Mailbox(
                target.clone(),
                match index {
                    1 => Some(true),
                    2 => Some(false),
                    _ => None,
                },
            ))
        },
    )
}
