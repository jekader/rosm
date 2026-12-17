//! Audits the vendored JOSM preset catalogue against a reference checkout.
//!
//! `cargo run --example preset_audit -- [reference-defaultpresets.xml]`
//!
//! Without an argument it audits the embedded document alone (raw element
//! inventory against the elements the reader understands). With the upstream
//! `resources/data/defaultpresets.xml` it also diffs the two catalogues item
//! by item. The report in `rust/PRESETS.md` is generated from this output, so a
//! future refresh is a diff instead of a re-derivation.

use std::collections::{BTreeMap, BTreeSet};

use rosm_core::preset::xml::{FieldKind, FULL_PRESETS_XML, PresetCatalog, PresetItem, PresetKind};

/// Every element name the JOSM preset reader understands (`TaggingPresetReader`).
const SUPPORTED_ELEMENTS: &[&str] = &[
    "presets", "group", "item", "chunk", "reference", "separator", "item_separator", "key",
    "text", "combo", "multiselect", "check", "checkgroup", "optional", "roles", "role", "space",
    "label", "link", "preset_link", "list_entry",
];

fn element_names(xml: &str) -> BTreeMap<String, usize> {
    // A scanner is enough: skip comments, CDATA, declarations and closing tags,
    // then read the element name after `<`.
    let mut names = BTreeMap::new();
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        rest = &rest[start..];
        if rest.starts_with("<!--") {
            match rest.find("-->") {
                Some(end) => rest = &rest[end + 3..],
                None => break,
            }
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            match rest.find("]]>") {
                Some(end) => rest = &rest[end + 3..],
                None => break,
            }
            continue;
        }
        if rest.starts_with("<?") || rest.starts_with("<!") || rest.starts_with("</") {
            match rest.find('>') {
                Some(end) => rest = &rest[end + 1..],
                None => break,
            }
            continue;
        }
        let after = &rest[1..];
        let end = after
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(after.len());
        let name = &after[..end];
        if !name.is_empty() {
            *names.entry(name.to_owned()).or_insert(0) += 1;
        }
        rest = &after[end..];
    }
    names
}

fn raw_item_count(xml: &str) -> usize {
    xml.match_indices("<item ")
        .filter(|(index, _)| {
            // Count start tags only: the document has no `<item>` without attrs,
            // and `</item>` never matches `<item `.
            let before = &xml[..*index];
            !before.trim_end().ends_with("<!") // a doctype or comment, not an element
        })
        .count()
}

fn kind_name(kind: PresetKind) -> &'static str {
    kind.name()
}

fn field_kind(field: &FieldKind) -> &'static str {
    match field {
        FieldKind::Combo { .. } => "combo",
        FieldKind::Check { .. } => "check",
        FieldKind::Text { .. } => "text",
        FieldKind::MultiSelect { .. } => "multiselect",
        FieldKind::Space => "space/separator",
        FieldKind::Label { .. } => "label",
        FieldKind::Optional { .. } => "optional",
        FieldKind::CheckGroup { .. } => "checkgroup",
    }
}

fn identity(item: &PresetItem) -> String {
    let mut types: Vec<&str> = item.types.iter().map(|kind| kind_name(*kind)).collect();
    types.sort();
    format!("{} [{}] /{}", item.name, types.join(","), item.group)
}

/// Every field, descending into check groups, with its widget name.
fn all_fields(fields: &[rosm_core::preset::xml::PresetField]) -> Vec<&rosm_core::preset::xml::PresetField> {
    let mut result = Vec::new();
    for field in fields {
        result.push(field);
        if let FieldKind::CheckGroup { checks, .. } = &field.kind {
            result.extend(all_fields(checks));
        }
    }
    result
}

fn field_signature(item: &PresetItem) -> Vec<String> {
    all_fields(&item.fields)
        .into_iter()
        .map(|field| {
            if field.key.is_empty() {
                format!("<{}>", field_kind(&field.kind))
            } else {
                format!("{}:{}", field.key, field_kind(&field.kind))
            }
        })
        .collect()
}

fn tag_signature(item: &PresetItem) -> Vec<String> {
    item.fixed_tags
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect()
}

fn catalogue_summary(name: &str, xml: &str) -> PresetCatalog {
    let catalog = PresetCatalog::parse(xml);
    let groups: BTreeSet<String> = catalog
        .items
        .iter()
        .filter(|item| !item.group.is_empty())
        .map(|item| item.group.clone())
        .collect();
    let fields: usize = catalog
        .items
        .iter()
        .map(|item| all_fields(&item.fields).len())
        .sum();
    let fixed_tags: usize = catalog.items.iter().map(|item| item.fixed_tags.len()).sum();
    let roles: usize = catalog.items.iter().map(|item| item.roles.len()).sum();
    let preset_links: usize = catalog.items.iter().map(|item| item.preset_links.len()).sum();
    let wiki_links: usize = catalog.items.iter().map(|item| item.links.len()).sum();
    let raw_items = raw_item_count(xml);
    println!("### {name}");
    println!();
    println!("| Metric | Value |");
    println!("| --- | ---: |");
    println!("| bytes | {} |", xml.len());
    println!("| raw `<item ` start tags | {raw_items} |");
    println!("| parsed presets (`PresetItem`) | {} |", catalog.items.len());
    println!("| distinct group paths | {} |", groups.len());
    println!("| fields | {fields} |");
    println!("| fixed tags | {fixed_tags} |");
    println!("| relation roles | {roles} |");
    println!("| preset links | {preset_links} |");
    println!("| help links | {wiki_links} |");
    println!("| groups | {} |", catalog.groups.len());
    println!("| menu separators | {} |", catalog.separators.len());
    println!("| parse warnings | {} |", catalog.warnings.len());
    for (element, count) in &catalog.skipped {
        println!("| skipped `<{element}>` | {count} |");
    }
    println!();
    catalog
}

fn main() {
    let reference_path = std::env::args().nth(1);
    println!("# Preset catalogue audit");
    println!();
    let embedded = catalogue_summary("Embedded catalogue", FULL_PRESETS_XML);

    let reference_xml = reference_path.as_ref().map(|path| {
        std::fs::read_to_string(path).unwrap_or_else(|error| panic!("cannot read {path}: {error}"))
    });
    let reference = reference_xml
        .as_deref()
        .map(|xml| catalogue_summary("Reference catalogue", xml));

    println!("## Element inventory");
    println!();
    println!("| Element | Embedded | Supported by the reader |");
    println!("| --- | ---: | --- |");
    let embedded_elements = element_names(FULL_PRESETS_XML);
    let reference_elements = reference_xml.as_deref().map(element_names);
    for (element, count) in &embedded_elements {
        let reference_count = reference_elements
            .as_ref()
            .and_then(|names| names.get(element))
            .map(|count| count.to_string())
            .unwrap_or_else(|| "-".to_owned());
        let supported = SUPPORTED_ELEMENTS.contains(&element.as_str());
        println!(
            "| `{element}` | {count} ({reference_count}) | {} |",
            if supported { "yes" } else { "**no**" }
        );
    }
    let unknown: Vec<&String> = embedded_elements
        .keys()
        .filter(|element| !SUPPORTED_ELEMENTS.contains(&element.as_str()))
        .collect();
    println!();
    if unknown.is_empty() {
        println!("Every element name in the document is understood by the reader.");
    } else {
        println!("Unsupported element names: {unknown:?}");
    }
    println!();

    // Field widget inventory.
    let mut widgets: BTreeMap<&str, usize> = BTreeMap::new();
    for item in &embedded.items {
        for field in all_fields(&item.fields) {
            *widgets.entry(field_kind(&field.kind)).or_insert(0) += 1;
        }
    }
    println!("## Field widgets in the embedded catalogue");
    println!();
    println!("| Widget | Fields |");
    println!("| --- | ---: |");
    for (widget, count) in &widgets {
        println!("| {widget} | {count} |");
    }
    println!();

    let Some(reference) = reference else {
        return;
    };
    println!("## Embedded vs reference");
    println!();
    let embedded_by_id: BTreeMap<String, &PresetItem> =
        embedded.items.iter().map(|item| (identity(item), item)).collect();
    let reference_by_id: BTreeMap<String, &PresetItem> =
        reference.items.iter().map(|item| (identity(item), item)).collect();
    let missing: Vec<&String> = reference_by_id
        .keys()
        .filter(|id| !embedded_by_id.contains_key(*id))
        .collect();
    let extra: Vec<&String> = embedded_by_id
        .keys()
        .filter(|id| !reference_by_id.contains_key(*id))
        .collect();
    println!("| Diff | Count |");
    println!("| --- | ---: |");
    println!("| presets only upstream | {} |", missing.len());
    println!("| presets only embedded | {} |", extra.len());
    println!();
    for id in &missing {
        println!("- missing: `{id}`");
    }
    for id in &extra {
        println!("- extra: `{id}`");
    }
    let mut field_diffs = 0;
    let mut tag_diffs = 0;
    for (id, reference_item) in &reference_by_id {
        let Some(embedded_item) = embedded_by_id.get(id) else {
            continue;
        };
        if field_signature(embedded_item) != field_signature(reference_item) {
            field_diffs += 1;
            println!(
                "- fields differ: `{id}` embedded {:?} vs reference {:?}",
                field_signature(embedded_item),
                field_signature(reference_item)
            );
        }
        if tag_signature(embedded_item) != tag_signature(reference_item) {
            tag_diffs += 1;
            println!(
                "- fixed tags differ: `{id}` embedded {:?} vs reference {:?}",
                tag_signature(embedded_item),
                tag_signature(reference_item)
            );
        }
    }
    println!();
    println!(
        "{} presets with differing fields, {} with differing fixed tags.",
        field_diffs, tag_diffs
    );
}
