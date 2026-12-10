use super::{V, write_private_checked};
use anyhow::{Context, Result, ensure};
use jsonc_parser::{
    ParseOptions,
    cst::{CstArray, CstInputValue, CstObject, CstRootNode},
};
use serde_json::Map;
use std::{fs, io::ErrorKind, path::Path};

pub(crate) const OPTIONS: ParseOptions = ParseOptions {
    allow_comments: true,
    allow_trailing_commas: true,
    allow_loose_object_property_names: false,
    allow_missing_commas: false,
    allow_single_quoted_strings: false,
    allow_hexadecimal_numbers: false,
    allow_unary_plus_numbers: false,
    allow_bare_decimal_point_numbers: false,
    allow_non_finite_numbers: false,
    allow_extended_string_escapes: false,
};

pub(crate) fn parse(text: &str) -> Result<V> {
    jsonc_parser::parse_to_serde_value::<Option<V>>(text, &OPTIONS)
        .map_err(|e| {
            anyhow::anyhow!(
                "Invalid JSONC at line {}, column {}",
                e.line_display(),
                e.column_display()
            )
        })?
        .context("Empty JSONC configuration")
}

pub(crate) fn cst_value(value: &V) -> CstInputValue {
    match value {
        V::Null => CstInputValue::Null,
        V::Bool(b) => (*b).into(),
        V::Number(n) => CstInputValue::Number(n.to_string()),
        V::String(s) => s.as_str().into(),
        V::Array(items) => CstInputValue::Array(items.iter().map(cst_value).collect()),
        V::Object(map) => {
            CstInputValue::Object(map.iter().map(|(k, v)| (k.clone(), cst_value(v))).collect())
        }
    }
}

// Tool toggles add or remove array entries. Keep the nodes on either side,
// including the comments and formatting attached to unaffected tool names.
fn edit_array(array: CstArray, old: &[V], new: &[V]) {
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    for node in &array.elements()[start..old.len() - suffix] {
        node.clone().remove();
    }
    for (offset, value) in new[start..new.len() - suffix].iter().enumerate() {
        array.insert(start + offset, cst_value(value));
    }
}

pub(crate) fn unique_key(obj: &CstObject, key: &str) -> Result<()> {
    ensure!(
        obj.properties()
            .iter()
            .filter(|p| p
                .name()
                .and_then(|name| name.decoded_value().ok())
                .as_deref()
                == Some(key))
            .count()
            <= 1,
        "Duplicate configuration key: {key}"
    );
    Ok(())
}

fn edit_object(object: CstObject, old: &Map<String, V>, new: &Map<String, V>) -> Result<()> {
    for (key, previous) in old {
        let next = new.get(key);
        if next == Some(previous) {
            continue;
        }
        unique_key(&object, key)?;
        let prop = object.get(key).context("Missing configuration property")?;
        let Some(next) = next else {
            prop.remove();
            continue;
        };
        match (previous, next) {
            (V::Object(a), V::Object(b)) => {
                edit_object(object.object_value(key).context("Expected object")?, a, b)?
            }
            (V::Array(a), V::Array(b)) => {
                edit_array(object.array_value(key).context("Expected array")?, a, b)
            }
            _ => prop.set_value(cst_value(next)),
        }
    }
    for (key, value) in new {
        if !old.contains_key(key) {
            object.append(key, cst_value(value));
        }
    }
    Ok(())
}

fn read(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn save(dir: &Path, previous: Option<&V>, next: &V) -> Result<()> {
    let path = dir.join("config.json");
    let original = read(&path)?;
    let changed = "config.json changed. Refresh and try again.";
    let output = match (original.as_deref(), previous) {
        (None, None) => format!("{}\n", serde_json::to_string_pretty(next)?),
        (Some(text), Some(previous)) => {
            ensure!(parse(text)? == *previous, "{changed}");
            if previous == next {
                return Ok(());
            }
            let root = CstRootNode::parse(text, &OPTIONS)?;
            edit_object(
                root.object_value()
                    .context("Expected configuration object")?,
                previous
                    .as_object()
                    .context("Expected configuration object")?,
                next.as_object().context("Expected configuration object")?,
            )?;
            let rendered = root.to_string();
            ensure!(
                parse(&rendered)? == *next,
                "Could not apply edit to config.json"
            );
            rendered
        }
        _ => anyhow::bail!("{changed}"),
    };
    write_private_checked(&path, output.as_bytes(), || {
        ensure!(read(&path)? == original, "{changed}");
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn server_edits_preserve_jsonc_and_refuse_stale_or_malformed_settings() -> Result<()> {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir)?;
        let path = dir.join("config.json");
        let original = r#"// profile
{
  "mcpServers": {
    "example": {
      "url": "https://example.test/mcp?q=//literal",
      "enabled": false, // maintenance
      "disabledTools": [
        /* keep */ "first",
        "second",
      ],
    },
  },
}
"#;
        fs::write(&path, original)?;
        let before = super::super::load(&dir)?;
        let mut after = before.clone();
        after["mcpServers"]["example"]["enabled"] = json!(true);
        after["mcpServers"]["example"]["disabledTools"] = json!(["first", "third"]);
        after["mcpServers"]["new"] = json!({"command":"echo","args":["a\\b\n\"quoted\""]});
        save(&dir, Some(&before), &after)?;
        let edited = fs::read_to_string(&path)?;
        assert!(edited.contains("// profile"));
        assert!(edited.contains("// maintenance"));
        assert!(edited.contains("/* keep */"));
        assert_eq!(super::super::load(&dir)?, after);
        assert!(save(&dir, Some(&before), &before).is_err());
        assert_eq!(fs::read_to_string(&path)?, edited);
        fs::write(&path, r#"{"mcpServers":{} "missingComma":1}"#)?;
        assert!(super::super::load(&dir).is_err());
        assert!(save(&dir, Some(&after), &before).is_err());
        assert_eq!(
            fs::read_to_string(&path)?,
            r#"{"mcpServers":{} "missingComma":1}"#
        );
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
