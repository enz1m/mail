//! Phone-only views: the bottom bar of mailboxes under the list.

use super::*;

/// Phone: Inbox, Unread, Flagged, Sent, Drafts in a bottom bar under the list
pub(crate) fn with_nav_bar<'a>(s: &'a State, shell: Element<'a, Msg>) -> Element<'a, Msg> {
    use crate::model::sidebar_layout::SmartMailboxKind;
    use crate::model::{FavoriteKind, SidebarSelection};
    use enzui_iced_widgets::phone::{NavItem, enz_nav_pages};
    let item = |icon: &'static str, label: &str, sel: SidebarSelection| {
        NavItem::new(
            icon,
            crate::l10n::tr(label),
            s.selection == sel,
            Msg::SelectSidebar(sel),
        )
    };
    let items = vec![
        item(
            "inbox",
            "Inbox",
            SidebarSelection::Favorite(FavoriteKind::Inbox),
        ),
        item(
            "mail-open",
            "Unread",
            SidebarSelection::SmartMailbox(SmartMailboxKind::Unread),
        ),
        item(
            "flag",
            "Flagged",
            SidebarSelection::Favorite(FavoriteKind::Flagged),
        ),
        item(
            "send",
            "Sent",
            SidebarSelection::Favorite(FavoriteKind::Sent),
        ),
        item(
            "file-pen",
            "Drafts",
            SidebarSelection::Favorite(FavoriteKind::Drafts),
        ),
    ];
    // the mailboxes swipe sideways too
    enz_nav_pages(shell, items)
}
