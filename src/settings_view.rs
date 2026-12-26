//! Mail settings use shared navigation, modality and compact sheet placement.

use iced::widget::{Space, row};
use iced::{Alignment, Element, Length};

use enzui_iced_widgets::badge::{BadgeSize, BadgeTone, enz_badge};
use enzui_iced_widgets::banner::{BannerTone, enz_banner};
use enzui_iced_widgets::button::{ButtonKind, ButtonSize, enz_button};
use enzui_iced_widgets::checkbox::enz_checkbox;
use enzui_iced_widgets::combo_box::enz_combo_box;
use enzui_iced_widgets::divider::enz_divider;
use enzui_iced_widgets::editable_shortcuts::{
    EditableShortcutsEvent, editable_shortcuts_reset_all_action, enz_editable_shortcuts,
    shortcuts_settings_page,
};
use enzui_iced_widgets::enz_text::{TextSize, enz_text};
use enzui_iced_widgets::expander::enz_expander;
use enzui_iced_widgets::flow::enz_flow;
use enzui_iced_widgets::labeled_content::enz_labeled_content;
use enzui_iced_widgets::modal_host::{SurfacePlacement, enz_modal_host, presentation_scope_id};
use enzui_iced_widgets::preferences_group::enz_preferences_group;
use enzui_iced_widgets::preferences_row::enz_preferences_row;
use enzui_iced_widgets::radio_group::{RadioGroupSize, enz_radio_group_keyed};
use enzui_iced_widgets::reorder_list::enz_reorder_list;
use enzui_iced_widgets::row_card::{enz_row_card, enz_row_page, enz_row_section};
use enzui_iced_widgets::secure_field::enz_secure_field;
use enzui_iced_widgets::settings_dialog::{
    EnzSettingsPresentation, SettingsDialogEvent, SettingsPage as PresetSettingsPage,
    enz_settings_dialog, enz_settings_presentation_for,
};
use enzui_iced_widgets::surface_stack::SpaceToken;
use enzui_iced_widgets::text_area::{FieldSize, enz_text_area};
use enzui_iced_widgets::text_field::enz_text_field;

use crate::backend::config::{AuthMethod, Encryption};

use crate::model::settings::{DraftField, SettingsPage, SettingsTab, account_count_label};
use crate::theme as t;
use crate::{Message as Msg, State};

pub(crate) const DIALOG_TITLE: &str = "Mail Settings";

// Namespace for the per-page ids `enz_settings_dialog` derives, keeping them
// apart from mail's own `enz_view_switcher` ids in the shared focus scope.
pub(crate) const SETTINGS_ID_PREFIX: &str = "mail-settings";
pub(crate) const SETTINGS_SCOPE_KEY: &str = "mail-settings-presentation";

#[path = "settings_view_parts/notifications.rs"]
mod notifications;
#[path = "settings_view_parts/panes.rs"]
mod panes;
pub(crate) use panes::rules_count_label;
#[allow(
    unused_imports,
    reason = "The module facade serves production and feature-specific tests."
)]
pub(crate) use panes::{
    favorite_remove_button_id, rules_invoker_id, smart_add_button_id, smart_remove_button_id,
};
#[path = "settings_view_parts/accounts.rs"]
mod accounts;
use accounts::accounts_pane;
pub(crate) use accounts::{add_account_invoker_id, edit_account_invoker_id};
#[path = "settings_view_parts/account_dialogs.rs"]
mod account_dialogs;
pub(crate) use account_dialogs::{
    NAME_ID as ADD_ACCOUNT_NAME_ID, SERVER_ID as ADD_ACCOUNT_SERVER_ID,
};
use panes::{advanced_pane, general_pane, shortcuts_pane};

pub(crate) fn with_settings<'a>(s: &'a State, base: Element<'a, Msg>) -> Element<'a, Msg> {
    use crate::modal_focus::AccountDialog;
    s.account_dialogs.view_with(
        settings_host(s, base),
        |key| match key {
            AccountDialog::Add => account_dialogs::add_account_dialog(s),
            AccountDialog::Edit => account_dialogs::edit_account_dialog(s),
        },
        Msg::AccountDialog,
        |key, host| {
            host.label(crate::l10n::tr(match key {
                AccountDialog::Add => "Add Account",
                AccountDialog::Edit => "Edit Account",
            }))
        },
    )
}

fn settings_host<'a>(s: &'a State, base: Element<'a, Msg>) -> Element<'a, Msg> {
    // The empty host stays mounted at rest so the next open animates from hidden.
    // No page body is built while settings are neither open nor retained.
    if !s.settings.is_retained() {
        let placement = match enz_settings_presentation_for(s.window_size) {
            EnzSettingsPresentation::Sheet => SurfacePlacement::BottomEdge,
            EnzSettingsPresentation::Dialog => SurfacePlacement::Centred,
            EnzSettingsPresentation::Adaptive => unreachable!(),
        };
        return enz_modal_host(base, None, |event| {
            Msg::SettingsFocusEvent(SettingsDialogEvent::from_host(event))
        })
        .label(crate::l10n::tr(DIALOG_TITLE))
        .scope(presentation_scope_id(SETTINGS_SCOPE_KEY))
        .placement(placement)
        .presentation_open(false)
        .into();
    }
    let presentation_key = s
        .settings
        .presentation_key()
        .expect("a retained settings surface has a generation");

    let page = s.settings.page(&s.store);
    let subpage_drilled = matches!(page, SettingsPage::AccountDetail { .. });
    let subpage_back: Option<Msg> = settings_back_message(&page);

    // `.selected(..)` must match a `.page(..)` id; both are `SettingsTab::id()`.
    let selected_id = s.settings.tab.id();

    // Lazy page factories build only mounted Settings content; descriptors remain eager for stable navigation.
    let mut builder = enz_settings_dialog::<Msg>(true, s.window_size)
        .title(crate::l10n::tr(DIALOG_TITLE))
        .presentation(EnzSettingsPresentation::Adaptive)
        .page_sidebar()
        .page_lazy(
            PresetSettingsPage::new(
                SettingsTab::General.id(),
                crate::l10n::tr(SettingsTab::General.title()),
            )
            .icon(SettingsTab::General.icon()),
            move || general_pane(s),
        )
        .page_lazy(
            PresetSettingsPage::new(
                SettingsTab::Accounts.id(),
                crate::l10n::tr(SettingsTab::Accounts.title()),
            )
            .icon(SettingsTab::Accounts.icon()),
            move || accounts_pane(s),
        )
        .page_lazy(
            PresetSettingsPage::new(
                "notifications",
                crate::l10n::current().text("mail-notifications-title"),
            )
            .icon("bell"),
            move || notifications::pane(s),
        )
        .page_lazy(
            PresetSettingsPage::new(
                SettingsTab::Advanced.id(),
                crate::l10n::tr(SettingsTab::Advanced.title()),
            )
            .icon(SettingsTab::Advanced.icon()),
            move || advanced_pane(s),
        )
        .page_lazy(shortcuts_settings_page(), move || shortcuts_pane(s))
        .page_lazy(enzui_iced_widgets::about_dialog::about_page(), || {
            crate::about::INFO.page(Msg::AboutLink)
        })
        .selected(selected_id)
        .on_select(|id: String| Msg::SelectSettingsTab(SettingsTab::from_id(&id).index()))
        // The Reset-all footer belongs to the dialog so it does not scroll away with
        // the rows it resets, and shows only on the Shortcuts page.
        .page_id_prefix(SETTINGS_ID_PREFIX);
    if s.settings.tab == SettingsTab::Shortcuts {
        builder = builder.action(editable_shortcuts_reset_all_action(|| {
            Msg::Shortcuts(EditableShortcutsEvent::ResetAll)
        }));
    }

    builder = builder.drilled_in(subpage_drilled);
    if let Some(msg) = subpage_back {
        builder = builder.on_back(msg);
    }

    let presentation = builder.resolved_presentation();
    let surface = match presentation {
        EnzSettingsPresentation::Dialog => {
            builder.into_surface(Some(Box::new(|| Msg::CloseSettings)))
        }
        EnzSettingsPresentation::Sheet => {
            builder.into_sheet_surface(Some(Box::new(|| Msg::CloseSettings)))
        }
        EnzSettingsPresentation::Adaptive => {
            unreachable!("resolved_presentation never returns Adaptive")
        }
    };

    let placement = match presentation {
        EnzSettingsPresentation::Sheet => SurfacePlacement::BottomEdge,
        EnzSettingsPresentation::Dialog => SurfacePlacement::Centred,
        EnzSettingsPresentation::Adaptive => unreachable!(),
    };
    let mut host = enz_modal_host(base, Some(surface), |event| {
        Msg::SettingsFocusEvent(SettingsDialogEvent::from_host(event))
    })
    .label(crate::l10n::tr(DIALOG_TITLE))
    .placement(placement)
    .presentation_open(s.settings.open)
    .on_exit_settled_with(move || Msg::SettingsExitSettled(presentation_key));
    if s.settings.open {
        host = host.scoped_to(
            s.settings_focus
                .as_ref()
                .expect("open settings has no focus lifecycle"),
        );
    }
    host.into()
}

// A titled group of setting rows in one card.
fn section<'a>(title: &str, card: Element<'a, Msg>) -> Element<'a, Msg> {
    enz_row_section(card).title(title).into_element()
}

fn card(rows: Vec<Element<'_, Msg>>) -> Element<'_, Msg> {
    enz_row_card(rows.into_iter().enumerate())
}

// A row that picks one of a few values.
fn choice_row<'a>(
    title: String,
    icon: &'a str,
    id: iced::advanced::widget::Id,
    options: Vec<String>,
    selected: usize,
    on_select: impl Fn(usize) -> Msg + 'a,
) -> Element<'a, Msg> {
    enz_preferences_row(title.clone())
        .icon(icon)
        .control(
            enz_combo_box("", options, None, |_| Msg::DesktopActivated)
                .aria_label(title)
                .id(id)
                .size(enzui_iced_widgets::text_field::TextFieldSize::Sm)
                .selected_index(Some(selected))
                .on_select_index(on_select),
        )
        .label_min_width(110.0)
        .into_element()
}

pub(crate) const PASSWORD_STORAGE_NOTICE: &str =
    "Stored in the system keyring; never written into Mail's local state.";
pub(crate) const PASSWORD_FIXTURE_NOTICE: &str =
    "Not retained after this test or demo dialog closes.";
pub(crate) const ACCOUNT_LOCAL_ONLY_TITLE: &str = "Fixture account";
pub(crate) const ACCOUNT_LOCAL_ONLY_BODY: &str =
    "This test or demo account has no server configuration and cannot synchronize or send.";
pub(crate) const ACCOUNT_CONNECTED_TITLE: &str = "Mail transport settings";
pub(crate) const ACCOUNT_CONNECTED_BODY: &str = "IMAP synchronization and SMTP submission use the system keyring credential. Sent is published only after the SMTP server accepts the message.";
pub(crate) const REMOVE_ACCOUNT_LABEL: &str = "Remove Account";
pub(crate) const REMOVE_ACCOUNT_CONFIRM_TITLE: &str = "Remove account?";

pub(crate) fn settings_back_message(page: &SettingsPage) -> Option<Msg> {
    match page {
        SettingsPage::Root => None,
        SettingsPage::AccountDetail { account_id } => {
            Some(Msg::ToggleAccountExpanded(account_id.clone()))
        }
    }
}
