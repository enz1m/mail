//! Adding and editing an account: task windows over Settings.

use super::accounts::{
    app_password_banner, email_step_help, microsoft_unsupported_banner, picker,
    server_lookup_status,
};
use super::*;
use crate::backend::SignInRoute;
use crate::model::settings::{AddAccountState, AddAccountStep, OAuthSignInStatus};
use enzui_iced_widgets::dialog_actions::dialog_action;
use enzui_iced_widgets::expander::ExpanderVariant;
use enzui_iced_widgets::form::{
    FormRow, enz_form, form_break, form_field, form_multi_field, form_row,
};
use enzui_iced_widgets::task_dialog::enz_task_dialog;
use enzui_iced_widgets::text::TextTone;
use iced::advanced::input_method::Purpose;
use iced::advanced::widget::Id;
use iced::widget::{column, container};

const WIDTH: f32 = 460.0;
const PORT_WIDTH: f32 = 72.0;

pub(crate) const NAME_ID: &str = "mail-add-account-name";
pub(crate) const SERVER_ID: &str = "mail-add-incoming-server";

pub(crate) fn add_account_dialog(s: &State) -> Element<'_, Msg> {
    match s.settings.add_account.step {
        AddAccountStep::Email => address_step(s),
        AddAccountStep::Configure => server_step(s),
    }
}

fn address_step(s: &State) -> Element<'_, Msg> {
    let add = &s.settings.add_account;
    let invalid = !add.email.trim().is_empty() && add.parsed().is_none();
    let mut rows = fixture_warning(s, "mail-add-account-connection");
    rows.push(field(
        "Your name",
        "Full name",
        &add.name,
        NAME_ID,
        true,
        Msg::AddAccountNameEdited,
    ));
    let mut email = enz_text_field(
        "",
        "you@example.com",
        &add.email,
        Msg::AddAccountEmailEdited,
    )
    .aria_label(crate::l10n::tr("Email"))
    .id(Id::new("mail-add-account-email"))
    .input_purpose(Purpose::Email);
    if invalid {
        email = email.error(crate::l10n::message(
            "mail-account-email-example",
            &[("example", "you@example.com".to_owned())],
        ));
    }
    rows.push(form_field(crate::l10n::tr("Email"), email));
    if let Some(label) = add.detected_label() {
        rows.push(form_field(
            "",
            enz_badge(&label)
                .tone(BadgeTone::Success)
                .size(BadgeSize::Sm)
                .icon("check"),
        ));
    }
    match add.email_step_route() {
        Some(SignInRoute::Browser(_)) => {
            if let Some(help) = email_step_help(s) {
                rows.push(form_field("", help));
            }
        }
        Some(SignInRoute::Unsupported) => rows.push(form_row(microsoft_unsupported_banner())),
        route => {
            let app_password = route == Some(SignInRoute::AppPassword);
            if app_password {
                rows.push(form_row(app_password_banner()));
            }
            rows.push(password_field(s, add, app_password));
        }
    }
    enz_task_dialog(crate::l10n::tr("Add Account"))
        .subtitle(crate::l10n::tr(
            "Mail looks up your provider's server settings from your address.",
        ))
        .width(WIDTH)
        .content(enz_form(rows).inset(SpaceToken::None))
        .action(dialog_action(
            crate::l10n::tr("Cancel"),
            Msg::CancelAddAccount,
        ))
        .action(
            dialog_action(crate::l10n::tr("Continue"), Msg::AddAccountContinue)
                .kind(ButtonKind::Accent)
                .enabled(add.can_continue()),
        )
        .into_surface()
}

fn server_step(s: &State) -> Element<'_, Msg> {
    let add = &s.settings.add_account;
    let d = &add.draft;
    let edited = |field| move |value| Msg::AddAccountFieldEdited(field, value);
    let mut rows = fixture_warning(s, "mail-add-account-connection-configure");
    if let Some(status) = server_lookup_status(s) {
        rows.push(form_row(status));
        rows.push(form_break());
    }
    rows.push(field(
        "Your name",
        "Full name",
        &d.display_name,
        "mail-add-display-name",
        true,
        edited(DraftField::DisplayName),
    ));
    rows.extend([
        form_break(),
        section(crate::l10n::message(
            "mail-incoming-protocol",
            &[("value", crate::l10n::tr(d.protocol.label()))],
        )),
        field(
            "Server",
            "imap.example.com",
            &d.imap_server,
            SERVER_ID,
            true,
            edited(DraftField::IncomingServer),
        ),
        field(
            "Username",
            "you@example.com",
            &d.imap_username,
            "mail-add-incoming-username",
            true,
            edited(DraftField::IncomingUsername),
        ),
        form_break(),
    ]);
    // JMAP and Exchange have their own outgoing transport.
    if d.protocol.uses_smtp() {
        rows.extend([
            section(crate::l10n::tr("SMTP (Outgoing)")),
            field(
                "Server",
                "smtp.example.com",
                &d.smtp_server,
                "mail-add-smtp-server",
                true,
                edited(DraftField::SmtpServer),
            ),
            field(
                "Username",
                "you@example.com",
                &d.smtp_username,
                "mail-add-smtp-username",
                true,
                edited(DraftField::SmtpUsername),
            ),
        ]);
    } else {
        rows.push(section(crate::l10n::tr(
            "SMTP (Outgoing) \u{2014} optional for this protocol",
        )));
    }
    if let Some(sign_in) = server_step_sign_in(s) {
        rows.push(form_break());
        rows.extend(sign_in);
    }
    rows.push(form_break());
    rows.push(form_row(
        enz_expander(
            crate::l10n::tr("Advanced"),
            add.advanced_expanded,
            Msg::ToggleAddAccountAdvanced,
        )
        .variant(ExpanderVariant::Card)
        .subtitle(crate::l10n::tr("Ports, encryption and authentication"))
        .content(
            enz_form(vec![
                port_row(
                    "Incoming port",
                    &d.imap_port,
                    "mail-add-incoming-port",
                    true,
                    edited(DraftField::IncomingPort),
                    incoming_encryption(d.imap_encryption, Msg::SetAddAccountIncomingEncryption),
                ),
                port_row(
                    "Outgoing port",
                    &d.smtp_port,
                    "mail-add-smtp-port",
                    true,
                    edited(DraftField::SmtpPort),
                    outgoing_encryption(d.smtp_encryption, Msg::SetAddAccountSmtpEncryption),
                ),
                form_field(
                    crate::l10n::tr("Authentication"),
                    picker(
                        "Authentication",
                        AuthMethod::ALL.iter().map(|a| a.label()),
                        d.auth.label(),
                        |label| {
                            Msg::SetAddAccountAuth(
                                AuthMethod::from_label(&label).unwrap_or_default(),
                            )
                        },
                    ),
                ),
            ])
            .inset(SpaceToken::None)
            .into_element(),
        )
        .into_element(),
    ));
    if let Some(error) = &add.error {
        rows.push(form_row(error_banner(error, "mail-add-account-error")));
    }
    enz_task_dialog(crate::l10n::tr("Server settings"))
        .subtitle(d.email.clone())
        .width(WIDTH)
        .content(enz_form(rows).inset(SpaceToken::None))
        .action(dialog_action(crate::l10n::tr("Back"), Msg::AddAccountBack).leading())
        .action(dialog_action(
            crate::l10n::tr("Cancel"),
            Msg::CancelAddAccount,
        ))
        .action(
            dialog_action(crate::l10n::tr("Add Account"), Msg::CommitAddAccount)
                .kind(ButtonKind::Accent)
                .enabled(add.can_commit()),
        )
        .into_surface()
}

pub(crate) fn edit_account_dialog(s: &State) -> Element<'_, Msg> {
    let edit = &s.settings.edit_account;
    let Some(acct) = edit
        .account_id
        .as_deref()
        .and_then(|id| s.store.account(id))
    else {
        return Space::new().into();
    };
    let d = &edit.draft;
    let status = s.account_edit_status(&acct.id);
    let enabled = status.is_none();
    let edited = |field| move |value| Msg::EditAccountFieldEdited(field, value);
    let mut rows = fixture_warning(s, "mail-edit-account-connection");
    rows.extend([
        section(crate::l10n::tr("IMAP (Incoming)")),
        field(
            "Server",
            "imap.example.com",
            &d.imap_server,
            "mail-edit-incoming-server",
            enabled,
            edited(DraftField::IncomingServer),
        ),
        port_row(
            "Incoming port",
            &d.imap_port,
            "mail-edit-incoming-port",
            enabled,
            edited(DraftField::IncomingPort),
            incoming_encryption(d.imap_encryption, Msg::SetEditAccountIncomingEncryption)
                .enabled(enabled),
        ),
        field(
            "Username",
            "you@example.com",
            &d.imap_username,
            "mail-edit-incoming-username",
            enabled,
            edited(DraftField::IncomingUsername),
        ),
        form_break(),
        section(crate::l10n::tr("SMTP (Outgoing)")),
        field(
            "Server",
            "smtp.example.com",
            &d.smtp_server,
            "mail-edit-smtp-server",
            enabled,
            edited(DraftField::SmtpServer),
        ),
        port_row(
            "Outgoing port",
            &d.smtp_port,
            "mail-edit-smtp-port",
            enabled,
            edited(DraftField::SmtpPort),
            outgoing_encryption(d.smtp_encryption, Msg::SetEditAccountSmtpEncryption)
                .enabled(enabled),
        ),
        field(
            "Username",
            "you@example.com",
            &d.smtp_username,
            "mail-edit-smtp-username",
            enabled,
            edited(DraftField::SmtpUsername),
        ),
        form_break(),
    ]);
    // An OAuth account has no password to change; a new browser sign-in
    // replaces its grant, for instance after the provider revoked it.
    match edit.oauth_provider() {
        Some(provider) if provider.has_client() => {
            rows.extend(browser_sign_in(
                provider.label(),
                &edit.oauth,
                Msg::EditAccountOAuthSignIn,
            ));
        }
        _ => rows.push(form_field(
            crate::l10n::tr("New password"),
            enz_secure_field(
                &edit.password,
                Msg::EditAccountPasswordEdited,
                edit.password_revealed,
                Msg::ToggleEditAccountPasswordRevealed,
            )
            .aria_label(crate::l10n::tr("New password"))
            .placeholder(crate::l10n::tr("Leave blank to keep the current password"))
            .enabled(enabled)
            .id_prefix("mail-edit-account-password"),
        )),
    }
    let mut dialog = enz_task_dialog(crate::l10n::tr("Edit Account"))
        .subtitle(acct.email.clone())
        .width(WIDTH)
        .action(dialog_action(
            crate::l10n::tr("Cancel"),
            Msg::CancelEditAccount,
        ));
    match status {
        Some((title, body, retryable)) => {
            rows.push(form_row(
                enz_banner(title)
                    .body(body)
                    .tone(if retryable {
                        BannerTone::Danger
                    } else {
                        BannerTone::Info
                    })
                    .dismissible(false)
                    .id_prefix("mail-account-edit-status"),
            ));
            if retryable {
                dialog = dialog.action(
                    dialog_action(crate::l10n::tr("Retry"), Msg::RetryEditAccount)
                        .kind(ButtonKind::Accent),
                );
            }
        }
        None => {
            if let Some(error) = &edit.error {
                rows.push(form_row(error_banner(error, "mail-edit-account-error")));
            }
            dialog = dialog.action(
                dialog_action(crate::l10n::tr("Save Changes"), Msg::CommitEditAccount)
                    .kind(ButtonKind::Accent),
            );
        }
    }
    dialog
        .content(enz_form(rows).inset(SpaceToken::None))
        .into_surface()
}

fn section<'a>(title: String) -> FormRow<'a, Msg> {
    form_row(enz_text(title).size(TextSize::Headline))
}

fn field<'a>(
    label: &str,
    placeholder: &str,
    value: &'a str,
    id: &'static str,
    enabled: bool,
    on_edit: impl Fn(String) -> Msg + 'a,
) -> FormRow<'a, Msg> {
    let label = crate::l10n::tr(label);
    form_field(
        label.clone(),
        enz_text_field("", placeholder.to_owned(), value, on_edit)
            .aria_label(label)
            .id(Id::new(id))
            .enabled(enabled),
    )
}

fn port_row<'a>(
    label: &str,
    value: &'a str,
    id: &'static str,
    enabled: bool,
    on_edit: impl Fn(String) -> Msg + 'a,
    encryption: enzui_iced_widgets::combo_box::EnzComboBox<'a, Msg>,
) -> FormRow<'a, Msg> {
    let label = crate::l10n::tr(label);
    let port = enz_text_field("", "", value, on_edit)
        .aria_label(label.clone())
        .id(Id::new(id))
        .enabled(enabled)
        .input_purpose(Purpose::Digits);
    form_multi_field(
        label,
        vec![
            container(port)
                .width(enzui_iced_theme::text_scale::ui_px(PORT_WIDTH))
                .into(),
            encryption.width(Length::Fill).into(),
        ],
    )
}

fn incoming_encryption<'a>(
    selected: Encryption,
    on_select: fn(Encryption) -> Msg,
) -> enzui_iced_widgets::combo_box::EnzComboBox<'a, Msg> {
    picker(
        "Incoming encryption",
        [Encryption::Tls].into_iter().map(Encryption::label),
        selected.label(),
        move |label| on_select(Encryption::from_label(&label).unwrap_or_default()),
    )
}

fn outgoing_encryption<'a>(
    selected: Encryption,
    on_select: fn(Encryption) -> Msg,
) -> enzui_iced_widgets::combo_box::EnzComboBox<'a, Msg> {
    picker(
        "Outgoing encryption",
        [Encryption::Tls, Encryption::StartTls]
            .into_iter()
            .map(Encryption::label),
        selected.label(),
        move |label| on_select(Encryption::from_label(&label).unwrap_or_default()),
    )
}

/// The password with the note on where it is kept. The account file excludes
/// it; the reducer moves it to the keyring before the account is added.
fn password_field<'a>(
    s: &'a State,
    add: &'a AddAccountState,
    app_password: bool,
) -> FormRow<'a, Msg> {
    let label = crate::l10n::tr(if app_password {
        "App password"
    } else {
        "Password"
    });
    form_field(
        label.clone(),
        enz_secure_field(
            &add.password,
            Msg::AddAccountPasswordEdited,
            add.password_revealed,
            Msg::ToggleAddAccountPasswordRevealed,
        )
        .aria_label(label)
        .placeholder(crate::l10n::tr(if app_password {
            "16-character app password"
        } else {
            "Account password or app password"
        }))
        .description(crate::l10n::tr(if s.is_fixture_mode() {
            PASSWORD_FIXTURE_NOTICE
        } else {
            PASSWORD_STORAGE_NOTICE
        }))
        .id_prefix("mail-add-account-password"),
    )
}

/// How the configured account signs in: in the browser, with an app password,
/// or with a password when the first step had none.
fn server_step_sign_in(s: &State) -> Option<Vec<FormRow<'_, Msg>>> {
    let add = &s.settings.add_account;
    if add.draft.auth == AuthMethod::OAuth2 && add.oauth_provider().is_none() {
        return Some(vec![form_row(
            enz_banner(crate::l10n::tr(
                "Mail has no browser sign-in for this server. Choose Password under Advanced.",
            ))
            .tone(BannerTone::Warning)
            .dismissible(false)
            .id_prefix("mail-no-browser-sign-in"),
        )]);
    }
    let password = add.configure_step_asks_password();
    match add.route() {
        SignInRoute::Browser(provider) => Some(browser_sign_in(
            provider.label(),
            &add.oauth,
            Msg::AddAccountOAuthSignIn,
        )),
        SignInRoute::Unsupported => Some(vec![form_row(microsoft_unsupported_banner())]),
        SignInRoute::AppPassword => {
            let mut rows = vec![form_row(app_password_banner())];
            if password {
                rows.push(password_field(s, add, true));
            }
            Some(rows)
        }
        SignInRoute::Password => password.then(|| vec![password_field(s, add, false)]),
    }
}

fn browser_sign_in<'a>(
    provider: &str,
    oauth: &'a OAuthSignInStatus,
    sign_in: Msg,
) -> Vec<FormRow<'a, Msg>> {
    use enzui_iced_core::live_region::Announcement;
    let named = |key, name: &str| crate::l10n::message(key, &[("value", name.to_owned())]);
    let (status, tone, announced, label, message, kind) = match oauth {
        OAuthSignInStatus::NotStarted => (
            named("mail-provider-sign-in-info", provider),
            TextTone::Muted,
            None,
            named("mail-sign-in-with", provider),
            sign_in,
            ButtonKind::Secondary,
        ),
        OAuthSignInStatus::Waiting { provider } => (
            named("mail-waiting-provider", provider),
            TextTone::Muted,
            Some(named("mail-waiting-provider-announcement", provider)),
            crate::l10n::tr("Cancel sign-in"),
            Msg::AddAccountOAuthCancel,
            ButtonKind::Quiet,
        ),
        OAuthSignInStatus::SignedIn { provider } => {
            let text = named("mail-signed-in-with", provider);
            (
                text.clone(),
                TextTone::Success,
                Some(text),
                crate::l10n::tr("Sign in again"),
                sign_in,
                ButtonKind::Quiet,
            )
        }
        OAuthSignInStatus::Failed(error) => (
            error.clone(),
            TextTone::Danger,
            Some(error.clone()),
            crate::l10n::tr("Try again"),
            sign_in,
            ButtonKind::Secondary,
        ),
    };
    let status = enz_text(status).size(TextSize::Footnote).tone(tone);
    let status: Element<Msg> = match announced {
        Some(text) => enzui_iced_widgets::semantics_container::SemanticsContainer::new(
            status,
            Announcement::Status.region(text),
        )
        .into(),
        None => status.into(),
    };
    vec![form_field(
        crate::l10n::tr("Sign-in"),
        column![enz_button(label, message).kind(kind), status].spacing(SpaceToken::Xs.px()),
    )]
}

fn error_banner<'a>(text: &str, id_prefix: &str) -> Element<'a, Msg> {
    enz_banner(text.to_owned())
        .tone(BannerTone::Danger)
        .dismissible(false)
        .id_prefix(id_prefix.to_owned())
        .into_element()
}

fn fixture_warning<'a>(s: &State, id_prefix: &str) -> Vec<FormRow<'a, Msg>> {
    if !s.is_fixture_mode() {
        return Vec::new();
    }
    vec![
        form_row(
            enz_banner(crate::l10n::tr(ACCOUNT_LOCAL_ONLY_TITLE))
                .body(crate::l10n::tr(ACCOUNT_LOCAL_ONLY_BODY))
                .tone(BannerTone::Warning)
                .dismissible(false)
                .id_prefix(id_prefix.to_owned()),
        ),
        form_break(),
    ]
}
