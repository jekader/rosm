//! Localization of JOSM tagging-preset strings.
//!
//! The preset XML carries JOSM's translation contexts (`name_context`,
//! `text_context`, `values_context`) and language-prefixed overrides
//! (`de.name="…"`). [`PresetTr`] binds the current [`Language`] to the
//! preset translation tables in `lang/presets/` and to the UI catalog, and
//! implements the core's [`PresetTranslator`] so the model helpers in
//! `rosm_core::preset::xml` can produce localized names, labels and values.
//! Nothing is cached here: switching the language in Preferences changes every
//! preset string on the next frame.

use rosm_core::preset::xml::{
    PresetCatalog, PresetField, PresetGroup, PresetItem, PresetLink, PresetRole, PresetTranslator,
    fix_preset_string,
};

use crate::i18n::Language;

/// The preset localization for one display language.
#[derive(Clone, Copy, Debug, Default)]
pub struct PresetTr {
    pub language: Language,
}

impl PresetTr {
    pub fn new(language: Language) -> Self {
        Self { language }
    }

    /// JOSM's `tr` for a preset string (preset table, then the UI catalog,
    /// then English).
    pub fn t(&self, text: &str) -> String {
        self.language.preset_t(text).to_owned()
    }

    /// JOSM's `trc` for a preset string: the `_:context\ntext` key only.
    pub fn trc(&self, context: Option<&str>, text: &str) -> String {
        self.language.preset_text(context, text)
    }

    /// The localized preset name (JOSM's `getLocaleName`).
    pub fn item_name(&self, item: &PresetItem) -> String {
        item.localized_name(self)
    }

    /// `Name (Group)` with the group path localized.
    pub fn item_label(&self, catalog: &PresetCatalog, item: &PresetItem) -> String {
        item.localized_label(catalog, self)
    }

    /// The localized leaf name of one group.
    pub fn group_name(&self, group: &PresetGroup) -> String {
        group.localized_name(self)
    }

    /// The localized name of a group path.
    pub fn group_path(&self, catalog: &PresetCatalog, path: &str) -> String {
        catalog.localized_group_path(path, self)
    }

    /// The localized leaf name of a group path, for menu entries (JOSM's
    /// `TaggingPresetMenu.getName`).
    pub fn group_leaf_name(&self, catalog: &PresetCatalog, path: &str) -> String {
        match catalog.groups.iter().find(|group| group.path == path) {
            Some(group) => self.group_name(group),
            None => path.rsplit(" / ").next().unwrap_or(path).to_owned(),
        }
    }

    /// The localized label of a field (JOSM's `locale_text`).
    pub fn field_label(&self, field: &PresetField) -> String {
        field.localized_label(self)
    }

    /// The localized display value of a combo/multiselect entry.
    pub fn display_value(&self, field: &PresetField, value: &str) -> String {
        field.display_value_with(value, self)
    }

    /// The localized short description of a combo/multiselect entry.
    pub fn short_description(&self, field: &PresetField, value: &str) -> String {
        field.short_description_with(value, self)
    }

    /// The entries in JOSM's display order for the current language.
    pub fn entries(&self, field: &PresetField, sort_menu: bool) -> Vec<rosm_core::preset::xml::PresetListEntry> {
        field.entries_for_display(self, sort_menu)
    }

    /// The localized role label of the relation editor.
    pub fn role_label(&self, role: &PresetRole) -> String {
        role.localized_label(self)
    }

    /// The localized text of a `<preset_link>`.
    pub fn preset_link_text(&self, link: &PresetLink) -> String {
        link.localized_text(self)
    }

    /// The explicit text of a `<link>` help entry, when the preset declares
    /// one; an empty text keeps the UI's own label.
    pub fn link_text(&self, item: &PresetItem, index: usize) -> Option<String> {
        let info = item.link_info.get(index)?;
        if info.text.is_empty() {
            return None;
        }
        if let Some(text) = info.locale_texts.get(self.locale_for_overrides()) {
            return Some(text.to_owned());
        }
        Some(self.trc(info.text_context.as_deref(), &fix_preset_string(&info.text)))
    }

    /// The localized URL of a `<link>` (JOSM's `locale_href`).
    pub fn link_url(&self, item: &PresetItem, index: usize) -> Option<String> {
        item.localized_link(index, self)
    }

    /// JOSM's mixed-value marker (`<different>`).
    pub fn different(&self) -> String {
        self.t("<different>")
    }

    fn locale_for_overrides(&self) -> Option<&str> {
        Some(self.language.code())
    }
}

impl PresetTranslator for PresetTr {
    fn locale(&self) -> Option<&str> {
        self.locale_for_overrides()
    }

    fn translate(&self, text: &str) -> String {
        self.language.preset_t(text).to_owned()
    }

    fn translate_context(&self, context: &str, text: &str) -> String {
        self.language.preset_trc(context, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(xml: &str) -> PresetCatalog {
        let catalog = PresetCatalog::parse(xml);
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        catalog
    }

    #[test]
    fn german_preset_names_and_labels_are_localized() {
        let catalog = item(
            r#"<presets><group name="Highway"><item name="Residential" name_context="Highway">
                 <text key="name" text="Name" />
               </item></group></presets>"#,
        );
        let de = PresetTr::new(Language::from_code("de").unwrap());
        let preset = &catalog.items[0];
        assert_eq!(de.item_name(preset), "Ortsstraße");
        assert_eq!(de.group_name(&catalog.groups[0]), "Straße");
        assert_eq!(de.field_label(&preset.fields[0]), "Name");
        // English is the untouched source.
        let en = PresetTr::new(Language::english());
        assert_eq!(en.item_name(preset), "Residential");
        assert_eq!(en.group_name(&catalog.groups[0]), "Highway");
    }

    #[test]
    fn switching_the_language_changes_the_same_preset() {
        let catalog = item(
            r#"<presets><item name="Parking" name_context="car" /></presets>"#,
        );
        let preset = &catalog.items[0];
        let de = PresetTr::new(Language::from_code("de").unwrap());
        let ja = PresetTr::new(Language::from_code("ja").unwrap());
        assert_eq!(de.item_name(preset), "Parken");
        assert_ne!(ja.item_name(preset), "Parking");
        assert_eq!(PresetTr::new(Language::english()).item_name(preset), "Parking");
    }

    #[test]
    fn rtl_preset_names_keep_their_script() {
        let catalog = item(
            r#"<presets><item name="Parking" name_context="car" /></presets>"#,
        );
        let ar = PresetTr::new(Language::from_code("ar").unwrap());
        let name = ar.item_name(&catalog.items[0]);
        assert_ne!(name, "Parking");
        assert!(name.chars().any(|ch| ('\u{0600}'..='\u{06FF}').contains(&ch)), "{name}");
    }

    #[test]
    fn mixed_value_marker_comes_from_the_catalog() {
        let de = PresetTr::new(Language::from_code("de").unwrap());
        assert_eq!(de.different(), "<unterschiedlich>");
        let en = PresetTr::new(Language::english());
        assert_eq!(en.different(), "<different>");
    }

    #[test]
    fn language_prefixed_xml_overrides_win_over_the_catalog() {
        let catalog = item(
            r#"<presets><item name="Parking" name_context="car" de.name="Parken (XML)">
                 <combo key="kind" text="Kind" values="a" display_values="Alpha" de.text="Art" />
               </item></presets>"#,
        );
        let de = PresetTr::new(Language::from_code("de").unwrap());
        assert_eq!(de.item_name(&catalog.items[0]), "Parken (XML)");
        assert_eq!(de.field_label(&catalog.items[0].fields[0]), "Art");
        let en = PresetTr::new(Language::english());
        assert_eq!(en.item_name(&catalog.items[0]), "Parking");
        assert_eq!(en.field_label(&catalog.items[0].fields[0]), "Kind");
    }

    #[test]
    fn values_no_i18n_shows_the_raw_value_in_every_language() {
        let catalog = item(
            r#"<presets><item name="X">
                 <combo key="kind" values="yes,no" display_values="Yes,No" values_no_i18n="true" />
               </item></presets>"#,
        );
        let field = &catalog.items[0].fields[0];
        for code in ["de", "ar", "ja"] {
            let tr = PresetTr::new(Language::from_code(code).unwrap());
            assert_eq!(tr.display_value(field, "yes"), "yes", "{code}");
            assert_eq!(tr.display_value(field, "no"), "no", "{code}");
        }
    }
}
