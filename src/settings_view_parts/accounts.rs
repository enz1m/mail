use super::*;
use crate::backend::SignInRoute;
use crate::model::settings::{MICROSOFT_UNSUPPORTED, ProviderHelp};
use iced::widget::column;

pub(crate) fn add_account_invoker_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("mail-add-account")
}

pub(crate) fn edit_account_invoker_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("mail-edit-account")
}

pub(crate) fn accounts_pane(s: &State) -> Element<'_, Msg> {
    if let Some(id) = s.settings.expanded_account.as_deref()
        && let Some(acct) = s.store.account(id)
    {
        return account_detail(s, acct);
    }

    let enz = s.theme_ref();
    let sp = &enz.spacing;

    let summary = if s.store.accounts.is_empty() {
        crate::l10n::tr("Add your email account to read and send mail here. Most accounts need only your name, address and password.").to_string()
    } else {
        account_count_label(s.store.accounts.len())
    };
    let header = row![
        iced::widget::container(
            enz_text(summary)
                .size(TextSize::Footnote)
                .color(t::text_secondary(enz)),
        )
        .width(Length::Fill),
        // The only entry point to `backend/config.rs`. The `…` marks that it opens a
        // further surface.
        enz_button(crate::l10n::tr("Add Account…"), Msg::BeginAddAccount)
            .kind(ButtonKind::Primary)
            .size(ButtonSize::Sm)
            .icon("plus")
            .id(add_account_invoker_id()),
    ]
    .mirrored(crate::l10n::rtl())
    .align_y(Alignment::Center)
    .spacing(sp.sm());

    let mut items: Vec<Element<Msg>> = vec![header.into()];
    if !s.store.accounts.is_empty() {
        items.push(card(
            s.store
                .accounts
                .iter()
                .map(|acct| account_row(s, acct))
                .collect(),
        ));
    }
    column(items).spacing(sp.md()).into()
}

fn account_row<'a>(s: &'a State, acct: &'a crate::model::types::Account) -> Element<'a, Msg> {
    let _ = s;
    let id = acct.id.clone();
    enz_preferences_row(&acct.display_name)
        .subtitle(&acct.email)
        .icon("user")
        .action(
            match &acct.config {
                Some(cfg) => cfg.protocol.label(),
                // A fixture account has no server config; say so rather than an em dash.
                None => "Fixture",
            },
            Msg::ToggleAccountExpanded(id),
        )
        .into_element()
}

pub(crate) fn account_detail<'a>(
    s: &'a State,
    acct: &'a crate::model::types::Account,
) -> Element<'a, Msg> {
    let enz = s.theme_ref();
    let sp = &enz.spacing;
    let id = acct.id.clone();
    let removal_status = s.account_removal_status(&acct.id);
    let account_fields_enabled = removal_status.is_none();

    let mut rows: Vec<Element<Msg>> = Vec::new();
    match &acct.config {
        Some(cfg) => {
            rows.push(
                enz_labeled_content(crate::l10n::tr("Protocol"))
                    .value(cfg.protocol.label())
                    .into_element(),
            );
            rows.push(
                enz_labeled_content(crate::l10n::tr("Incoming"))
                    .value(format!(
                        "{}:{} · {}",
                        cfg.incoming.server,
                        cfg.incoming.port,
                        cfg.incoming.encryption.label()
                    ))
                    .into_element(),
            );
            rows.push(
                enz_labeled_content(crate::l10n::tr("Outgoing"))
                    .value(format!(
                        "{}:{} · {}",
                        cfg.smtp.server,
                        cfg.smtp.port,
                        cfg.smtp.encryption.label()
                    ))
                    .into_element(),
            );
            rows.push(
                enz_labeled_content(crate::l10n::tr("Username"))
                    .value(cfg.incoming.username.clone())
                    .into_element(),
            );
            rows.push(
                enz_labeled_content(crate::l10n::tr("Authentication"))
                    .value(cfg.auth.label())
                    .into_element(),
            );
        }
        None => rows.push(
            enz_text(crate::l10n::tr(
                "No server details attached. Use Add Account to configure a new one.",
            ))
            .size(TextSize::Footnote)
            .color(t::text_secondary(enz))
            .into(),
        ),
    }

    let append_id = id.clone();
    let sig_id = id.clone();

    // The dialog header renders this subpage's Back, so the pane has none.
    // Fixture accounts have no server configuration; configured accounts use the
    // credential-backed transport and must not inherit that warning.
    let (transport_title, transport_body, transport_tone) =
        if acct.config.is_some() && !s.is_fixture_mode() {
            (
                ACCOUNT_CONNECTED_TITLE,
                ACCOUNT_CONNECTED_BODY,
                BannerTone::Info,
            )
        } else {
            (
                ACCOUNT_LOCAL_ONLY_TITLE,
                ACCOUNT_LOCAL_ONLY_BODY,
                BannerTone::Warning,
            )
        };
    let transport_banner: Element<Msg> = enz_banner(transport_title)
        .body(transport_body)
        .tone(transport_tone)
        .dismissible(false)
        .id_prefix("mail-account-detail-transport")
        .into_element();

    let mut items: Vec<Element<Msg>> = vec![
        heading(&acct.display_name, enz),
        enz_text(&acct.email)
            .size(TextSize::Footnote)
            .color(t::text_secondary(enz))
            .into(),
        transport_banner,
        enz_preferences_group(column(rows).spacing(sp.xs()))
            .spacing_scale(*sp)
            .into_element(),
        enz_checkbox(
            acct.append_signature,
            crate::l10n::tr("Append signature to new messages"),
            move |on| Msg::SetAccountAppendSignature(append_id.clone(), on),
        )
        .description(crate::l10n::tr(
            "When off, the signature is preserved but not auto-inserted.",
        ))
        .enabled(account_fields_enabled)
        .into_element(),
        enz_text_area(&s.signature_editor, move |a| {
            Msg::AccountSignatureAction(sig_id.clone(), a)
        })
        .label(crate::l10n::tr("Signature"))
        .placeholder(crate::l10n::tr("e.g.\n\nDanny\nHost of the Sunday lunches"))
        .size(FieldSize::Sm)
        .enabled(account_fields_enabled)
        .area_height(96.0)
        .into_element(),
    ];
    if !acct.append_signature {
        items.push(
            enz_text(crate::l10n::tr(
                "Signature will be stored but not auto-inserted.",
            ))
            .size(TextSize::Caption)
            .color(t::text_tertiary_on(enz, enz.palette.surface_elevated))
            .into(),
        );
    }
    if acct.config.is_some() && !s.is_fixture_mode() {
        items.push(enz_divider().into_element());
        if let Some((title, body, retryable)) = removal_status {
            items.push(
                enz_banner(title)
                    .body(body)
                    .tone(if retryable {
                        BannerTone::Danger
                    } else {
                        BannerTone::Info
                    })
                    .dismissible(false)
                    .id_prefix("mail-account-removal-status")
                    .into_element(),
            );
            let mut actions = row![]
                .mirrored(crate::l10n::rtl())
                .spacing(sp.sm())
                .align_y(Alignment::Center);
            if retryable {
                actions = actions.push(
                    enz_button(crate::l10n::tr("Retry"), Msg::RetryRemoveAccount)
                        .kind(ButtonKind::Primary),
                );
            }
            actions = actions.push(
                enz_button(crate::l10n::tr("Cancel"), Msg::CancelRemoveAccount)
                    .kind(ButtonKind::Secondary),
            );
            items.push(actions.into());
        } else {
            items.push(
                row![
                    enz_button(
                        crate::l10n::tr("Edit Account"),
                        Msg::BeginEditAccount(id.clone())
                    )
                    .kind(ButtonKind::Secondary)
                    .id(edit_account_invoker_id()),
                    enz_button(
                        crate::l10n::tr(REMOVE_ACCOUNT_LABEL),
                        Msg::RequestRemoveAccount(id)
                    )
                    .kind(ButtonKind::Destructive),
                ]
                .mirrored(crate::l10n::rtl())
                .spacing(sp.sm())
                .align_y(Alignment::Center)
                .into(),
            );
        }
    }
    column(items).spacing(sp.sm()).into()
}

/// What happens next for a browser sign-in.
pub(super) fn email_step_help(s: &State) -> Option<Element<'_, Msg>> {
    let Some(SignInRoute::Browser(provider)) = s.settings.add_account.email_step_route() else {
        return None;
    };
    Some(
        enz_text(crate::l10n::message(
            "mail-provider-sign-in-next",
            &[("value", provider.label().to_owned())],
        ))
        .size(TextSize::Footnote)
        .color(t::text_secondary(s.theme_ref()))
        .into(),
    )
}

pub(super) fn app_password_banner<'a>() -> Element<'a, Msg> {
    enz_banner(crate::l10n::tr("Gmail needs an app password"))
        .body(crate::l10n::tr(
            "Your Google password does not work in Mail. Turn on 2-Step Verification for your Google account, then create an app password and enter it here.",
        ))
        .tone(BannerTone::Info)
        .icon("key")
        .action_text(crate::l10n::tr("Create an app password"))
        .on_action(Msg::OpenProviderHelp(ProviderHelp::GoogleAppPasswords))
        .dismissible(false)
        .id_prefix("mail-app-password-help")
        .into_element()
}

pub(super) fn microsoft_unsupported_banner<'a>() -> Element<'a, Msg> {
    enz_banner(crate::l10n::tr("Microsoft sign-in is not available"))
        .body(crate::l10n::tr(MICROSOFT_UNSUPPORTED))
        .tone(BannerTone::Warning)
        .dismissible(false)
        .id_prefix("mail-microsoft-unsupported")
        .into_element()
}

pub(crate) fn heading<'a>(text: &'a str, enz: &enzui_iced_theme::EnzTheme) -> Element<'a, Msg> {
    enz_text(text)
        .size_px(enz.typography.section_size)
        .color(t::text_primary(enz))
        .into()
}

pub(super) fn server_lookup_status(s: &State) -> Option<Element<'_, Msg>> {
    use crate::model::settings::ServerLookup;
    Some(match &s.settings.add_account.lookup {
        ServerLookup::Idle => return None,
        ServerLookup::Looking { domain } => row![
            enzui_iced_widgets::spinner::enz_spinner()
                .size(14.0)
                .into_element(),
            enz_text(crate::l10n::message(
                "mail-looking-up",
                &[("domain", domain.clone())]
            ))
            .size(TextSize::Footnote)
            .color(t::text_secondary(s.theme_ref())),
        ]
        .mirrored(crate::l10n::rtl())
        .spacing(s.theme_ref().spacing.xs())
        .align_y(Alignment::Center)
        .into(),
        ServerLookup::Found(line) => enz_badge(line)
            .tone(BadgeTone::Success)
            .size(BadgeSize::Sm)
            .icon("check")
            .into_element(),
        ServerLookup::NotFound { domain } => enz_text(crate::l10n::message(
            "mail-settings-not-found",
            &[("value", domain.to_owned())],
        ))
        .size(TextSize::Footnote)
        .color(t::text_secondary(s.theme_ref()))
        .into(),
    })
}

pub(super) fn picker<'a, I>(
    label: &str,
    options: I,
    selected: &str,
    on_select: impl Fn(String) -> Msg + Clone + 'a,
) -> enzui_iced_widgets::combo_box::EnzComboBox<'a, Msg>
where
    I: IntoIterator<Item = &'static str>,
{
    let options: Vec<_> = options.into_iter().collect();
    let selected_index = options.iter().position(|option| *option == selected);
    let unchanged = on_select.clone();
    let canonical_selected = selected.to_owned();
    let invalid_index = canonical_selected.clone();
    enz_combo_box(
        "",
        options
            .iter()
            .map(|option| crate::l10n::tr(option))
            .collect(),
        None,
        move |_| unchanged(canonical_selected.clone()),
    )
    .aria_label(crate::l10n::tr(label))
    .id(enzui_iced_core::identity::derive_id(
        "mail-account-picker",
        label,
    ))
    .selected_index(selected_index)
    .on_select_index(move |index| {
        on_select(
            options
                .get(index)
                .map_or_else(|| invalid_index.clone(), |option| (*option).to_owned()),
        )
    })
}
