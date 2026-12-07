//! A tiny dependency-free XML reader: elements, attributes, comments and text. Shared by
//! the tagging-preset and session-file parsers.

use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
pub struct Element {
    pub name: String,
    pub attrs: HashMap<String, String>,
    pub children: Vec<Element>,
    /// Direct character data of this element (entity-decoded, not trimmed).
    pub text: String,
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.get(name).map(String::as_str)
    }
}

/// A tiny XML reader: elements, attributes, comments and text; enough for preset files.
pub fn parse_xml(text: &str) -> Option<Element> {
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    let mut rest = text;
    while !rest.is_empty() {
        if !rest.starts_with('<') {
            let end = rest.find('<').unwrap_or(rest.len());
            if let Some(parent) = stack.last_mut() {
                parent.text.push_str(&decode_entities(&rest[..end]));
            }
            rest = &rest[end..];
            continue;
        }
        let start = 0;
        {
            rest = &rest[start..];
            if rest.starts_with("<!--") {
                let end = rest.find("-->")?;
                rest = &rest[end + 3..];
                continue;
            }
            if rest.starts_with("<?") {
                let end = rest.find("?>")?;
                rest = &rest[end + 2..];
                continue;
            }
            if rest.starts_with("<!") {
                let end = rest.find('>')?;
                rest = &rest[end + 1..];
                continue;
            }
            if let Some(closing) = rest.strip_prefix("</") {
                let end = closing.find('>')?;
                let element = stack.pop()?;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(element);
                } else {
                    root = Some(element);
                }
                rest = &closing[end + 1..];
                continue;
            }
            let end = find_tag_end(rest)?;
            let tag = &rest[1..end];
            rest = &rest[end + 1..];
            let self_closing = tag.ends_with('/');
            let tag = tag.trim_end_matches('/');
            let (name, attrs_text) = match tag.find(char::is_whitespace) {
                Some(index) => (&tag[..index], &tag[index..]),
                None => (tag, ""),
            };
            let mut element = Element {
                name: name.to_string(),
                attrs: parse_attrs(attrs_text),
                children: Vec::new(),
                text: String::new(),
            };
            if self_closing {
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(element);
                } else {
                    root = Some(element);
                }
            } else {
                stack.push(std::mem::take(&mut element));
            }
        }
    }
    root.or_else(|| stack.pop())
}

/// The index of the `>` ending an opening tag, ignoring `>` inside quoted attributes.
fn find_tag_end(text: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (index, c) in text.char_indices() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => quote = Some(c),
                '>' => return Some(index),
                _ => {}
            },
        }
    }
    None
}

fn parse_attrs(text: &str) -> HashMap<String, String> {
    let mut attrs = HashMap::new();
    let mut chars = text.char_indices().peekable();
    while let Some((index, c)) = chars.next() {
        if !c.is_alphanumeric() && c != '_' && c != '-' && c != ':' {
            continue;
        }
        let name_start = index;
        let mut name_end = index + c.len_utf8();
        while let Some((next, c)) = chars.peek().copied() {
            if c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.') {
                chars.next();
                name_end = next + c.len_utf8();
            } else {
                break;
            }
        }
        let name = &text[name_start..name_end];
        // Skip whitespace and '='.
        let mut quote = None;
        for (_, c) in chars.by_ref() {
            if c == '=' {
                break;
            }
        }
        let mut value = String::new();
        for (_, c) in chars.by_ref() {
            match quote {
                Some(q) => {
                    if c == q {
                        break;
                    }
                    value.push(c);
                }
                None => {
                    if c == '"' || c == '\'' {
                        quote = Some(c);
                    }
                }
            }
        }
        attrs.insert(name.to_string(), decode_entities(&value));
    }
    attrs
}

fn decode_entities(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}
