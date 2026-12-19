//! Theme JSON validation (mirrors `docs/theme.schema.json`). Only design
//! tokens are allowed: hex colors and bounded numbers. No CSS, no URLs.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use utoipa::ToSchema;

pub const MAX_THEME_BYTES: usize = 16 * 1024;

/// Color tokens (`#rrggbb` or `#rrggbbaa`).
pub const COLOR_TOKENS: &[&str] = &[
    "bg",
    "bg-gradient-1",
    "bg-gradient-2",
    "bg-gradient-3",
    "glass-bg",
    "glass-bg-strong",
    "glass-border",
    "glass-highlight",
    "glass-shadow",
    "text",
    "text-muted",
    "text-faint",
    "accent",
    "accent-contrast",
    "danger",
    "warning",
    "success",
    "selection",
];

/// Numeric tokens with inclusive ranges.
pub const NUMBER_TOKENS: &[(&str, f64, f64)] = &[
    ("radius", 0.0, 40.0),
    ("radius-small", 0.0, 24.0),
    ("blur", 0.0, 60.0),
    ("saturate", 50.0, 250.0),
    ("noise", 0.0, 0.2),
    ("shadow-strength", 0.0, 1.0),
    ("specular", 0.0, 1.0),
];

pub fn is_hex_color(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() == 7 || b.len() == 9) && b[0] == b'#' && b[1..].iter().all(|c| c.is_ascii_hexdigit())
}

#[derive(Serialize, Deserialize, Clone, Debug, ToSchema, PartialEq)]
pub struct Theme {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub author: String,
    pub version: u32,
    /// `light`, `dark` or `both`.
    pub appearance: String,
    /// `light` and/or `dark` token maps.
    #[schema(value_type = Object)]
    pub tokens: BTreeMap<String, BTreeMap<String, Value>>,
}

/// Validate theme JSON text. Returns every problem found (not just the first).
pub fn validate(text: &str) -> Result<Theme, Vec<String>> {
    let mut errs = Vec::new();
    if text.len() > MAX_THEME_BYTES {
        return Err(vec![format!("file is {} bytes; the limit is {MAX_THEME_BYTES}", text.len())]);
    }
    let v: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return Err(vec![format!("invalid JSON: {e}")]),
    };
    let Some(obj) = v.as_object() else { return Err(vec!["top level must be an object".into()]) };
    for k in obj.keys() {
        if !["$schema", "id", "name", "author", "version", "appearance", "tokens"].contains(&k.as_str()) {
            errs.push(format!("unknown key '{k}'"));
        }
    }
    let id = obj.get("id").and_then(Value::as_str).unwrap_or("");
    if id.is_empty() || id.len() > 40 || !id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
        errs.push("'id' must be 1-40 chars of a-z, 0-9, '-'".into());
    }
    let name = obj.get("name").and_then(Value::as_str).unwrap_or("");
    if name.trim().is_empty() || name.chars().count() > 60 || name.chars().any(char::is_control) {
        errs.push("'name' must be 1-60 printable characters".into());
    }
    if let Some(a) = obj.get("author")
        && (!a.is_string() || a.as_str().is_some_and(|s| s.chars().count() > 80))
    {
        errs.push("'author' must be a string of at most 80 characters".into());
    }
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        errs.push("'version' must be 1".into());
    }
    let appearance = obj.get("appearance").and_then(Value::as_str).unwrap_or("");
    if !["light", "dark", "both"].contains(&appearance) {
        errs.push("'appearance' must be light, dark or both".into());
    }
    match obj.get("tokens").and_then(Value::as_object) {
        None => errs.push("'tokens' must be an object with 'light' and/or 'dark'".into()),
        Some(t) => {
            for (mode, map) in t {
                if mode != "light" && mode != "dark" {
                    errs.push(format!("tokens: unknown mode '{mode}' (light|dark)"));
                    continue;
                }
                let Some(map) = map.as_object() else {
                    errs.push(format!("tokens.{mode} must be an object"));
                    continue;
                };
                for (k, val) in map {
                    if COLOR_TOKENS.contains(&k.as_str()) {
                        if !val.as_str().is_some_and(is_hex_color) {
                            errs.push(format!("tokens.{mode}.{k}: expected #rrggbb or #rrggbbaa"));
                        }
                    } else if let Some((_, lo, hi)) = NUMBER_TOKENS.iter().find(|(n, _, _)| n == k) {
                        match val.as_f64() {
                            Some(x) if x >= *lo && x <= *hi => {}
                            _ => errs.push(format!("tokens.{mode}.{k}: expected a number in {lo}..={hi}")),
                        }
                    } else {
                        errs.push(format!("tokens.{mode}: unknown token '{k}'"));
                    }
                }
            }
            let need: Vec<&str> = match appearance {
                "light" => vec!["light"],
                "dark" => vec!["dark"],
                "both" => vec!["light", "dark"],
                _ => vec![],
            };
            for m in need {
                if !t.contains_key(m) {
                    errs.push(format!("appearance '{appearance}' requires tokens.{m}"));
                }
            }
        }
    }
    if !errs.is_empty() {
        return Err(errs);
    }
    serde_json::from_value(v).map_err(|e| vec![e.to_string()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_and_invalid() {
        let ok = r##"{"id":"ocean","name":"Ocean","version":1,"appearance":"dark","tokens":{"dark":{"bg":"#001122","accent":"#33aaffcc","radius":18,"blur":24}}}"##;
        assert!(validate(ok).is_ok());
        let bad = r##"{"id":"Bad Id","name":"","version":2,"appearance":"x","tokens":{"dark":{"bg":"url(http://x)","radius":99,"css":"body{}"}},"extra":1}"##;
        let e = validate(bad).unwrap_err();
        assert!(e.len() >= 7, "{e:?}");
        assert!(validate("not json").is_err());
        let big = format!("{{\"id\":\"a\",\"pad\":\"{}\"}}", "x".repeat(MAX_THEME_BYTES));
        assert!(validate(&big).unwrap_err()[0].contains("limit"));
        let missing = r##"{"id":"a","name":"A","version":1,"appearance":"both","tokens":{"dark":{}}}"##;
        assert!(validate(missing).unwrap_err().iter().any(|e| e.contains("tokens.light")));
    }

    #[test]
    fn schema_file_in_sync() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/theme.schema.json");
        let Ok(text) = std::fs::read_to_string(path) else { return };
        let v: Value = serde_json::from_str(&text).unwrap();
        let props = v["$defs"]["tokenMap"]["properties"].as_object().unwrap();
        for t in COLOR_TOKENS {
            assert!(props.contains_key(*t), "schema missing {t}");
        }
        for (t, _, _) in NUMBER_TOKENS {
            assert!(props.contains_key(*t), "schema missing {t}");
        }
        assert_eq!(props.len(), COLOR_TOKENS.len() + NUMBER_TOKENS.len());
    }

    #[test]
    fn example_theme_is_valid() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/themes/example.json");
        if let Ok(text) = std::fs::read_to_string(path) {
            validate(&text).unwrap();
        }
    }
}
