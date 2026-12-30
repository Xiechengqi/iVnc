use super::{error, ApiError, MAX_BYTES};
use saphyr_parser::{Event, ParseOptions, Parser, ScalarStyle};
use std::collections::BTreeMap;

const MAX_DEPTH: usize = 16;

pub(in crate::apps) struct Document<'a> {
    pub name: String,
    pub description: String,
    pub body: &'a str,
}

pub(in crate::apps) fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

fn invalid() -> ApiError {
    error(
        "skill_yaml",
        "Expected a YAML mapping between --- lines, without anchors or aliases",
    )
}

// Walk nested values for depth and anchors without imposing a schema on them.
fn fields(yaml: &str) -> Result<BTreeMap<String, String>, ApiError> {
    let mut fields = BTreeMap::new();
    let mut key = None;
    let mut depth = 0;
    let mut root = false;
    let options = ParseOptions::default().max_block_depth(MAX_DEPTH);
    for event in Parser::new_from_str_with_options(yaml, options) {
        let (event, _) = event.map_err(|_| invalid())?;
        match event {
            Event::StreamStart
            | Event::StreamEnd
            | Event::DocumentStart(_)
            | Event::DocumentEnd => {}
            Event::MappingStart(0, _) | Event::SequenceStart(0, _) => {
                if depth == 0 {
                    if root || !matches!(event, Event::MappingStart(..)) {
                        return Err(invalid());
                    }
                    root = true;
                } else if depth == 1 {
                    let field: String = key.take().ok_or_else(invalid)?;
                    if matches!(field.as_str(), "name" | "description")
                        || fields.insert(field, String::new()).is_some()
                    {
                        return Err(invalid());
                    }
                }
                depth += 1;
                if depth > MAX_DEPTH {
                    return Err(invalid());
                }
            }
            Event::MappingEnd | Event::SequenceEnd => depth -= 1,
            Event::Scalar(value, style, 0, _) if depth == 1 => {
                if let Some(field) = key.take() {
                    let null = style == ScalarStyle::Plain
                        && matches!(&*value, "null" | "Null" | "NULL" | "~");
                    let text = if null {
                        String::new()
                    } else {
                        value.into_owned()
                    };
                    if fields.insert(field, text).is_some() {
                        return Err(invalid());
                    }
                } else {
                    key = Some(value.into_owned());
                }
            }
            Event::Scalar(_, _, 0, _) if depth > 1 => {}
            // Includes anchors on scalars and both collection types, and every alias.
            _ => return Err(invalid()),
        }
    }
    if !root {
        return Err(invalid());
    }
    Ok(fields)
}

// Some clients accept plain values containing ": ". Retry just those
// scalars for parsing only. The original bytes are saved unchanged.
fn quote_colons(yaml: &str) -> String {
    yaml.lines()
        .map(|line| {
            if let Some((key, rest)) = line.split_once(':') {
                let value = rest.trim_start();
                if !key.starts_with(char::is_whitespace)
                    && value.contains(": ")
                    && !value.starts_with(['"', '\'', '{', '[', '&', '*', '!', '|', '>', '#'])
                {
                    return format!("{key}: '{}'", value.replace('\'', "''"));
                }
            }
            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(in crate::apps) fn parse(raw: &str, strict: bool) -> Result<Document<'_>, ApiError> {
    if raw.len() > MAX_BYTES {
        return Err(super::too_large());
    }
    if raw.contains('\0') {
        return Err(invalid());
    }
    let (start, rest) = raw
        .trim_start_matches('\u{feff}')
        .split_once('\n')
        .ok_or_else(invalid)?;
    if start.trim_end() != "---" {
        return Err(invalid());
    }
    let mut end = 0;
    let delimiter = rest
        .split_inclusive('\n')
        .find(|line| {
            if line.trim_end() == "---" {
                true
            } else {
                end += line.len();
                false
            }
        })
        .ok_or_else(invalid)?;
    let yaml = &rest[..end];
    let body = rest[end + delimiter.len()..].trim();
    let mut data = fields(yaml).or_else(|_| fields(&quote_colons(yaml)))?;
    let name = data.remove("name").unwrap_or_default();
    if name.trim().is_empty() || (strict && !valid_name(&name)) {
        return Err(super::bad_name());
    }
    let description = data.remove("description").unwrap_or_default();
    if description.trim().is_empty() || (strict && description.chars().count() > 1024) {
        return Err(error(
            "skill_description",
            "Provide a description of 1–1024 characters",
        ));
    }
    if strict
        && data
            .get("compatibility")
            .is_some_and(|s| s.chars().count() > 500)
    {
        return Err(error(
            "skill_compatibility",
            "Compatibility must be at most 500 characters",
        ));
    }
    if body.is_empty() {
        return Err(error(
            "skill_body",
            "Write instructions below the YAML frontmatter",
        ));
    }
    Ok(Document {
        name,
        description,
        body,
    })
}
