use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Cursor {
    collection: String,
    offset: usize,
    limit: usize,
    signature: String,
    file: Option<String>,
    source: Option<String>,
}
pub(super) struct Page {
    limit: Option<usize>,
    cursor: Option<Cursor>,
    pub file: Option<String>,
    pub source: Option<String>,
}

impl Page {
    pub fn parse(m: &ArgMatches, named: bool, path: &str) -> Result<Self> {
        let raw = value(m, "next");
        let explicit = value(m, "limit");
        let all = super::commands::enabled(m, "all");
        ensure!(
            !named || (raw.is_none() && explicit.is_none() && !all),
            usage("Pagination applies to lists only")
        );
        let limit = explicit
            .map(|s| s.parse::<usize>())
            .transpose()
            .map_err(|_| usage("--limit requires a positive integer"))?;
        ensure!(
            limit != Some(0),
            usage("--limit requires a positive integer")
        );
        let cursor: Option<Cursor> = raw
            .map(|s| {
                URL_SAFE_NO_PAD
                    .decode(s)
                    .ok()
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .ok_or_else(|| usage("Invalid cursor. Request the first page again."))
            })
            .transpose()?;
        let selector = |key: &str, prior: Option<&String>| -> Result<Option<String>> {
            let given = m
                .try_get_one::<String>(key)
                .ok()
                .flatten()
                .map(|v| {
                    if key == "file" && v != "-" {
                        std::path::absolute(v).map(|p| p.to_string_lossy().into_owned())
                    } else {
                        Ok(v.clone())
                    }
                })
                .transpose()?;
            let given = given.as_ref();
            ensure!(
                cursor.is_none() || given.is_none() || given == prior,
                usage("The cursor uses a different filter")
            );
            Ok(given.or(prior).cloned())
        };
        let file = selector("file", cursor.as_ref().and_then(|c| c.file.as_ref()))?;
        let source = selector("source", cursor.as_ref().and_then(|c| c.source.as_ref()))?;
        let unlimited =
            all || (explicit.is_none() && raw.is_none() && matches!(path, "list" | "import"));
        Ok(Self {
            limit: if unlimited {
                None
            } else {
                Some(
                    limit
                        .or_else(|| cursor.as_ref().map(|c| c.limit))
                        .unwrap_or(50),
                )
            },
            cursor,
            file,
            source,
        })
    }

    pub fn apply(
        &self,
        rows: &mut Vec<Value>,
        dir: &Path,
        kind: &str,
        warnings: &mut Vec<Value>,
    ) -> Result<Value> {
        let identifiers: Vec<_> = rows
            .iter()
            .map(|r| (&r["name"], &r["path"], &r["source"]))
            .collect();
        let file = self.file.as_ref().map(std::path::absolute).transpose()?;
        let data = serde_json::to_vec(&(dir, kind, file, &self.source, identifiers))?;
        let signature = URL_SAFE_NO_PAD.encode(ring::digest::digest(&ring::digest::SHA256, &data));
        let mut from = 0;
        if let Some(c) = &self.cursor {
            ensure!(
                c.signature == signature && c.collection == kind && c.offset <= rows.len(),
                usage(
                    "The cursor does not match this profile or collection. Request the first page again."
                )
            );
            from = c.offset;
        }
        let limit = self.limit.map_or(usize::MAX,|n|{
            if n > 1000 {
                warnings.push(json!({"reason":"limit_clamped","message":"The page limit was reduced to 1000."}));
            }
            n.clamp(1,1000)
        });
        let end = from.saturating_add(limit).min(rows.len());
        let next = if end < rows.len() {
            Some(URL_SAFE_NO_PAD.encode(serde_json::to_vec(&Cursor {
                collection: kind.into(),
                signature,
                offset: end,
                limit,
                file: self.file.clone(),
                source: self.source.clone(),
            })?))
        } else {
            None
        };
        rows.truncate(end);
        rows.drain(..from);
        Ok(json!({"next":next}))
    }
}
pub fn page_hint(kind: &str, pagination: &Value, out: &Output) {
    if let Some(cursor) = pagination["next"].as_str() {
        let step = next(&["mh", "servers", kind, "--next", cursor], &out.context);
        eprintln!("Next page:\n  {}", step["command"].as_str().unwrap());
    }
}
