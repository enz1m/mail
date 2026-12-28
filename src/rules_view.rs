use iced::advanced::widget::Id;
use iced::widget::{Space, column, row};
use iced::{Alignment, Element, Padding};

use enzui_iced_widgets::button::{ButtonKind, enz_button};
use enzui_iced_widgets::combo_box::enz_combo_box;
use enzui_iced_widgets::confirm_dialog::enz_confirm_dialog;
use enzui_iced_widgets::dialog_actions::dialog_action;
use enzui_iced_widgets::enz_text::{TextSize, enz_text};
use enzui_iced_widgets::form::{enz_form, form_break, form_field, form_row};
use enzui_iced_widgets::preferences_row::enz_preferences_row;
use enzui_iced_widgets::reorder_list::enz_reorder_list;
use enzui_iced_widgets::semantics_container::SemanticsContainer;
use enzui_iced_widgets::surface::{SurfaceTone, enz_surface};
use enzui_iced_widgets::surface_stack::SpaceToken;
use enzui_iced_widgets::task_dialog::enz_task_dialog;
use enzui_iced_widgets::text_field::enz_text_field;
use enzui_iced_widgets::toolbar_icon::enz_toolbar_icon;

use enzui_iced_core::live_region::Announcement;
use enzui_iced_core::semantics::{Role, Semantics};

use crate::model::layout::LayoutMode;
use crate::model::rules::{
    Action, ConditionCombinator, ConditionField, ConditionMatch, Rule, RuleDraft, action_kind_index,
};
use crate::model::types::MailboxKind;
use crate::theme as t;
use crate::{Message as Msg, State};

const DIALOG_WIDTH: f32 = 560.0;

pub(crate) const APPLY_STATUS_ID: &str = "mail-rules-apply-status";
pub(crate) const RULE_IDENTITY_NOTICE_ID: &str = "mail-rules-identity-notice";
pub(crate) const EDITOR_IDENTITY_NOTICE_ID: &str = "mail-rule-editor-identity-notice";
pub(crate) const APPLY_ACTION_ID: &str = "mail-rules-apply-action";

pub(crate) fn new_rule_invoker_id() -> Id {
    Id::new("mail-new-rule")
}

pub(crate) fn edit_rule_invoker_id(id: &str) -> Id {
    Id::from(format!("mail-edit-rule-{id}"))
}

pub(crate) fn with_rules<'a>(s: &'a State, base: Element<'a, Msg>) -> Element<'a, Msg> {
    use crate::modal_focus::RuleDialog;
    let with_editor = s.rule_dialogs.view_with(
        base,
        |key| match key {
            RuleDialog::List => rules_list_dialog(s),
            RuleDialog::Editor => s
                .rules_ui
                .draft
                .as_ref()
                .map_or_else(|| Space::new().into(), |draft| rule_editor_dialog(s, draft)),
        },
        Msg::RulesHostEvent,
        |key, host| {
            let label = match key {
                RuleDialog::List => crate::l10n::tr("Rules"),
                RuleDialog::Editor => s
                    .rules_ui
                    .draft
                    .as_ref()
                    .map_or_else(String::new, |draft| crate::l10n::tr(draft.title())),
            };
            host.label(label)
        },
    );

    let dialog = s.rules_ui.pending_delete.as_ref().map(|id| {
        // `Tracked::get` shadows `RuleSet::get`, so name the inner type.
        let rules: &crate::model::rules::RuleSet = &s.rules;
        let name = rules
            .get(id)
            .map_or_else(|| "this rule".to_owned(), |r| r.name.clone());
        enz_confirm_dialog(
            crate::l10n::tr("Delete rule"),
            crate::l10n::message("mail-rule-delete", &[("name", name)]),
            &s.confirm_delete_rule,
            Msg::ConfirmDeleteRuleEvent,
        )
        .confirm_label(crate::l10n::tr("Delete rule"))
        .cancel_label(crate::l10n::tr("Cancel"))
        .destructive(true)
        .alert(true)
        .id_prefix("mail-delete-rule")
    });
    enzui_iced_widgets::confirm_dialog::confirm_dialog_host(
        with_editor,
        dialog,
        Msg::ConfirmDeleteRuleEvent,
    )
}

fn rule_identity_notice<'a>(s: &'a State, id: &'static str) -> Element<'a, Msg> {
    let Some(text) = &s.rule_identity_notice else {
        return Space::new().height(0).into();
    };
    let label: Element<Msg> = enz_text(crate::l10n::tr(text))
        .size(TextSize::Caption)
        .color(t::text_primary(s.theme_ref()))
        .into();
    SemanticsContainer::leaf(label, Announcement::Alert.region(crate::l10n::tr(text)))
        .id(Id::new(id))
        .into()
}

fn rules_list_dialog(s: &State) -> Element<'_, Msg> {
    let enz = s.theme_ref();
    let sp = &enz.spacing;

    let body: Element<Msg> = if s.rules.is_empty() {
        column![
            enz_text(crate::l10n::tr("No rules yet"))
                .size(TextSize::Body)
                .color(t::text_primary(enz)),
            enz_text(crate::l10n::tr(
                "Rules run top-to-bottom over your mailbox."
            ))
            .size(TextSize::Footnote)
            .color(t::text_secondary(enz)),
        ]
        .spacing(sp.xs())
        .into()
    } else {
        let n = s.rules.len();
        let rows: Vec<(String, Element<Msg>)> = s
            .rules
            .rules
            .iter()
            .enumerate()
            .map(|(i, r)| (r.id.clone(), rule_row(r, i, n)))
            .collect();
        enz_reorder_list(rows, Msg::RuleDropped)
            .spacing(sp.xs())
            .collection_id("mail-rules")
            .into()
    };

    let notice = s
        .rule_identity_notice
        .is_some()
        .then(|| rule_identity_notice(s, RULE_IDENTITY_NOTICE_ID));
    let mut content = column![].push(notice).push(body);
    if let Some(text) = &s.last_rules_result {
        let label = enz_text(text.clone())
            .size(TextSize::Footnote)
            .color(t::text_secondary(enz));
        content = content.push(
            SemanticsContainer::leaf(label, Announcement::Status.region(text.clone()))
                .id(Id::new(APPLY_STATUS_ID)),
        );
    }
    // Rule mutations share the preferences write; a refused load or write is
    // reported in the bottom-right corner.
    enz_task_dialog(crate::l10n::tr("Rules"))
        .width(DIALOG_WIDTH)
        .content(content.spacing(sp.sm()))
        .action(
            dialog_action(crate::l10n::tr("Apply rules"), Msg::ApplyRules)
                .id(Id::new(APPLY_ACTION_ID))
                .enabled(!s.rules.is_empty())
                .leading(),
        )
        .action(
            dialog_action(crate::l10n::tr("New rule"), Msg::NewRule)
                .kind(ButtonKind::Accent)
                .id(new_rule_invoker_id()),
        )
        .on_close(Msg::CloseRules)
        .into_surface()
}

fn rule_row<'a>(r: &'a Rule, index: usize, total: usize) -> Element<'a, Msg> {
    let verb = |icon: &'static str, label: &str, key: &str, message: fn(String) -> Msg| {
        enz_toolbar_icon(icon, message(r.id.clone()))
            .aria_label(crate::l10n::tr(label))
            .tooltip("")
            .id(Id::from(format!("mail-rule-{key}-{}", r.id)))
    };
    let verbs = row![
        verb("chevron-up", "Move up", "up", Msg::MoveRuleUp).enabled(index > 0),
        verb("chevron-down", "Move down", "down", Msg::MoveRuleDown).enabled(index + 1 < total),
        verb("pencil", "Edit rule", "edit", Msg::EditRule).id(edit_rule_invoker_id(&r.id)),
        verb("trash-2", "Delete rule", "delete", Msg::RequestDeleteRule),
    ]
    .mirrored(crate::l10n::rtl())
    .padding(Padding::ZERO.right(SpaceToken::Sm.px()));
    let surface = enz_surface(
        enz_preferences_row(r.name.clone())
            .subtitle(r.summary())
            .trailing(verbs),
    )
    .tone(SurfaceTone::SurfaceAlt)
    .fill_width();
    SemanticsContainer::new(
        surface,
        Semantics::new(Role::Group).label(crate::l10n::message(
            "mail-rule-accessible-name",
            &[("name", r.name.clone())],
        )),
    )
    .into()
}

fn rule_editor_dialog<'a>(s: &'a State, draft: &'a RuleDraft) -> Element<'a, Msg> {
    let narrow = s.mode() == LayoutMode::Narrow;
    let name = enz_text_field("", "", &draft.rule.name, Msg::RuleNameEdited)
        .aria_label(crate::l10n::tr("Rule name"))
        .id_prefix("rule-name");
    let mut rows = Vec::new();
    if s.rule_identity_notice.is_some() {
        rows.push(form_row(rule_identity_notice(s, EDITOR_IDENTITY_NOTICE_ID)));
    }
    rows.extend([
        form_field(crate::l10n::tr("Rule name"), name),
        form_field(
            crate::l10n::tr("Match"),
            picker(
                "mail-rule-combinator",
                "Match",
                ConditionCombinator::ALL.iter().map(|c| c.label()),
                draft.rule.combinator.label(),
                Msg::RuleCombinatorSelected,
            ),
        ),
        form_break(),
        form_row(section("Conditions")),
    ]);
    let conditions = &draft.rule.conditions;
    rows.extend(
        conditions
            .iter()
            .enumerate()
            .map(|(i, c)| form_row(condition_row(i, c, narrow))),
    );
    rows.extend([
        form_row(add_button(
            "Add condition",
            "mail-rule-add-condition",
            Msg::RuleAddCondition,
        )),
        form_break(),
        form_row(section("Actions")),
    ]);
    let actions = &draft.rule.actions;
    rows.extend(
        actions
            .iter()
            .enumerate()
            .map(|(i, a)| form_row(action_row(i, a))),
    );
    rows.push(form_row(add_button(
        "Add action",
        "mail-rule-add-action",
        Msg::RuleAddAction,
    )));
    rows.push(form_row(
        enz_text(crate::l10n::current().text("mail-rule-requirements")).size(TextSize::Footnote),
    ));
    enz_task_dialog(crate::l10n::tr(draft.title()))
        .width(DIALOG_WIDTH)
        .content(enz_form(rows).inset(SpaceToken::None))
        .action(
            dialog_action(crate::l10n::tr("Cancel"), Msg::CancelRuleEdit)
                .id(Id::new("mail-rule-cancel")),
        )
        .action(
            dialog_action(crate::l10n::tr("Save rule"), Msg::SaveRule)
                .enabled(draft.rule.is_complete())
                .kind(ButtonKind::Accent)
                .id(Id::new("mail-rule-save")),
        )
        .into_surface()
}

fn section<'a>(title: &str) -> Element<'a, Msg> {
    enz_text(crate::l10n::tr(title))
        .size(TextSize::Headline)
        .into()
}

fn add_button<'a>(label: &str, id: &'static str, message: Msg) -> Element<'a, Msg> {
    enz_button(crate::l10n::tr(label), message)
        .id(Id::new(id))
        .icon("plus")
        .into()
}

fn remove_button<'a>(label: &str, id: String, message: Msg) -> Element<'a, Msg> {
    enz_toolbar_icon("trash-2", message)
        .aria_label(crate::l10n::tr(label))
        .tooltip("")
        .id(Id::from(id))
        .into()
}

/// One condition: its field, its test and the value, over two lines when
/// narrow.
fn condition_row<'a>(
    i: usize,
    c: &'a crate::model::rules::Condition,
    narrow: bool,
) -> Element<'a, Msg> {
    let field = picker(
        &format!("mail-rule-field-{i}"),
        "Conditions",
        ConditionField::ALL.iter().map(|f| f.label()),
        c.field.label(),
        move |idx| Msg::RuleConditionFieldSelected(i, idx),
    );
    let op = picker(
        &format!("mail-rule-match-{i}"),
        "Conditions",
        ConditionMatch::ALL.iter().map(|m| m.label()),
        c.op.label(),
        move |idx| Msg::RuleConditionMatchSelected(i, idx),
    );
    let value = enz_text_field("", crate::l10n::tr("value"), &c.value, move |v| {
        Msg::RuleConditionValueEdited(i, v)
    })
    .id_prefix(format!("mail-rule-condition-value-{i}"));
    let remove = remove_button(
        "Remove condition",
        format!("mail-rule-condition-remove-{i}"),
        Msg::RuleRemoveCondition(i),
    );
    let gap = SpaceToken::Sm.px();
    let line = |children: Vec<Element<'a, Msg>>| {
        row(children)
            .mirrored(crate::l10n::rtl())
            .spacing(gap)
            .align_y(Alignment::Center)
    };
    if narrow {
        column![line(vec![field, op]), line(vec![value.into(), remove])]
            .spacing(gap)
            .into()
    } else {
        line(vec![field, op, value.into(), remove]).into()
    }
}

fn action_row<'a>(i: usize, a: &'a Action) -> Element<'a, Msg> {
    let kind = picker(
        &format!("mail-rule-action-{i}"),
        "Actions",
        Action::ALL_KINDS.iter().copied(),
        Action::ALL_KINDS[action_kind_index(a)],
        move |idx| Msg::RuleActionKindSelected(i, idx),
    );
    // Only `Move to` takes a mailbox; the others are complete.
    let mailbox = match a {
        Action::MoveTo(mailbox) => Some(picker(
            &format!("mail-rule-mailbox-{i}"),
            "Actions",
            crate::model::rules::ACTION_MAILBOXES
                .iter()
                .map(|k| k.label()),
            MailboxKind::label(*mailbox),
            move |idx| Msg::RuleActionMailboxSelected(i, idx),
        )),
        _ => None,
    };
    let remove = remove_button(
        "Remove action",
        format!("mail-rule-action-remove-{i}"),
        Msg::RuleRemoveAction(i),
    );
    row![kind]
        .push(mailbox)
        .push(remove)
        .mirrored(crate::l10n::rtl())
        .spacing(SpaceToken::Sm.px())
        .align_y(Alignment::Center)
        .into()
}

fn picker<'a, I>(
    key: &str,
    label: &str,
    options: I,
    selected: &str,
    on_select: impl Fn(usize) -> Msg + Clone + 'a,
) -> Element<'a, Msg>
where
    I: IntoIterator<Item = &'static str>,
{
    let options: Vec<_> = options.into_iter().collect();
    let selected_index = options.iter().position(|option| *option == selected);
    let unchanged = on_select.clone();
    enz_combo_box(
        "",
        options
            .iter()
            .map(|option| crate::l10n::tr(option))
            .collect(),
        None,
        move |_| unchanged(selected_index.unwrap_or(0)),
    )
    .aria_label(crate::l10n::tr(label))
    .id(Id::from(key.to_owned()))
    .selected_index(selected_index)
    .on_select_index(on_select)
    .into_element()
}
