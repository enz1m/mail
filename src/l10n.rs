use enzui_iced_core::localization::{CatalogBuilder, Localizer};

#[path = "l10n_keys.rs"]
mod keys;

pub(crate) fn localizer() -> Localizer {
    #[cfg(test)]
    let preferred = vec!["en-US".parse().expect("bundled test locale")];
    #[cfg(not(test))]
    let preferred = enzui_iced_core::localization::preferred_locales();
    let localizer = Localizer::new(
        catalog(),
        preferred,
        "en-US".parse().expect("valid fallback locale"),
    );
    #[cfg(not(test))]
    for category in enzui_iced_core::localization::LocaleCategory::ALL {
        let locale = enzui_iced_core::localization::category_locale_from_env(category, |key| {
            std::env::var(key).ok()
        });
        let _ = localizer.set_category_locale(category, locale);
    }
    localizer
}

fn catalog() -> enzui_iced_core::localization::Catalog {
    let mut catalog = CatalogBuilder::new();
    for (locale, source) in [
        ("en-US", include_str!("../assets/locales/en-US.ftl")),
        ("en-GB", include_str!("../assets/locales/en-GB.ftl")),
        ("ar", include_str!("../assets/locales/ar.ftl")),
        ("de", include_str!("../assets/locales/de.ftl")),
        ("es", include_str!("../assets/locales/es.ftl")),
        ("fr", include_str!("../assets/locales/fr.ftl")),
        ("hu", include_str!("../assets/locales/hu.ftl")),
        ("it", include_str!("../assets/locales/it.ftl")),
        ("nl", include_str!("../assets/locales/nl.ftl")),
        ("pl", include_str!("../assets/locales/pl.ftl")),
        ("pt-BR", include_str!("../assets/locales/pt-BR.ftl")),
        ("sv", include_str!("../assets/locales/sv.ftl")),
    ] {
        catalog
            .add_resource(locale, source)
            .expect("valid bundled translations");
    }
    catalog.build()
}

pub(crate) fn current() -> Localizer {
    #[cfg(not(test))]
    {
        enzui_iced_core::localization::current()
    }
    #[cfg(test)]
    {
        enzui_iced_core::localization::scoped().unwrap_or_else(|| TEST_LOCALIZER.with(Clone::clone))
    }
}

// English labels address stable application message keys; they are never stored translations.
pub(crate) fn tr(source: &str) -> String {
    keys::key(source).map_or_else(|| source.to_owned(), |key| current().text(key))
}

pub(crate) fn rtl() -> bool {
    current().locale().direction() == enzui_iced_core::placement::Direction::RightToLeft
}

pub(crate) fn count(key: &str, count: usize) -> String {
    let mut arguments = enzui_iced_core::localization::Arguments::new();
    arguments.set("count", count);
    current().text_with(key, &arguments)
}

pub(crate) fn relative_time(key: &str, time: String) -> String {
    let mut arguments = enzui_iced_core::localization::Arguments::new();
    arguments.set("time", time);
    current().text_with(key, &arguments)
}

pub(crate) fn date_time(date: String, time: String) -> String {
    let mut arguments = enzui_iced_core::localization::Arguments::new();
    arguments.set("date", date);
    arguments.set("time", time);
    current().text_with("mail-date-time", &arguments)
}

pub(crate) fn message(key: &str, values: &[(&str, String)]) -> String {
    let mut arguments = enzui_iced_core::localization::Arguments::new();
    for (name, value) in values {
        arguments.set(*name, value.clone());
    }
    current().text_with(key, &arguments)
}

pub(crate) fn number(value: usize) -> String {
    let canonical = value.to_string();
    canonical
        .parse::<enzui_iced_core::localization::Decimal>()
        .ok()
        .and_then(|decimal| {
            current()
                .locale_for(enzui_iced_core::localization::LocaleCategory::Numeric)
                .format_decimal(&decimal)
                .ok()
        })
        .unwrap_or(canonical)
}

#[cfg(test)]
thread_local! { static TEST_LOCALIZER: Localizer = localizer(); }

#[cfg(test)]
mod tests {
    use super::*;

    fn text_in(locale: &str, key: &str) -> String {
        Localizer::new(
            catalog(),
            vec![locale.parse().expect("bundled locale")],
            "en-US".parse().expect("valid fallback locale"),
        )
        .text(key)
    }

    #[test]
    fn summarize_thread_resolves_to_each_localized_label() {
        let english = "Summarize thread";
        let key = keys::key(english).expect("catalog key");
        for locale in [
            "ar", "de", "es", "fr", "hu", "it", "nl", "pl", "pt-BR", "sv",
        ] {
            assert_ne!(text_in(locale, key), english, "{locale}: {key}");
        }
        assert_eq!(text_in("en-GB", key), "Summarise thread");
        assert_eq!(text_in("de", key), "Unterhaltung zusammenfassen");
    }

    #[test]
    fn mail_operation_names_and_queued_send_cancel_are_translated() {
        let sources = [
            "account authentication",
            "updated account authentication",
            "mailbox synchronization",
            "server mutation reconciliation",
            "message delivery",
            "saving the sent copy",
            "server search",
            "Cancel queued send",
        ];
        for locale in [
            "ar", "de", "es", "fr", "hu", "it", "nl", "pl", "pt-BR", "sv",
        ] {
            for source in sources {
                let key = keys::key(source).expect("catalog key");
                assert_ne!(text_in(locale, key), source, "{locale}: {key}");
            }
        }
        assert_eq!(
            text_in("de", "mail-operation-message-delivery"),
            "Nachrichtenversand"
        );
    }
}
