use super::*;
use futures_util::StreamExt;
use url::Url;
const CARD: &str = "application/mcp-server-card+json";
async fn document(url: Url, accept: &str) -> Result<V> {
    let mut body = wire::http_client_builder()
        .build()?
        .get(url)
        .timeout(Duration::from_secs(10))
        .header("accept", format!("{accept}, application/json"))
        .send()
        .await?
        .error_for_status()?
        .bytes_stream();
    let mut buf = vec![];
    while let Some(chunk) = body.next().await {
        let chunk = chunk?;
        ensure!(buf.len() + chunk.len() <= 1024 * 1024, "Card exceeds 1 MiB");
        buf.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&buf)?)
}
fn value(v: &V, vars: &V) -> Option<String> {
    let mut s = v.as_str()?.to_owned();
    if s.contains("${") {
        return None;
    }
    for (k, var) in obj(vars) {
        if let Some(x) = var.get("value").or(var.get("default")).and_then(V::as_str)
            && (var["choices"].is_null() || arr(&var["choices"]).iter().any(|v| v == x))
        {
            s = s.replace(&format!("{{{k}}}"), x);
        }
    }
    (!s.contains(['{', '}'])).then_some(s)
}
fn entries(card: V, origin: &str, out: &mut Vec<V>, warnings: &mut Vec<String>) -> Result<()> {
    ensure!(
        ["$schema", "name", "description", "version"]
            .iter()
            .all(|k| card[k].is_string()),
        "Invalid server card"
    );
    for remote in arr(&card["remotes"]) {
        if !matches!(remote["type"].as_str(), Some("streamable-http" | "sse")) {
            continue;
        }
        let n = card["name"].as_str().unwrap();
        let Some(url) = value(&remote["url"], &remote["variables"]) else {
            warnings.push(format!("{n} requires endpoint variables"));
            continue;
        };
        let u = config::safe_url(&url)?;
        let mut headers = json!({});
        for h in arr(&remote["headers"]) {
            if let Some(k) = h["name"].as_str()
                && let Some(v) = value(h.get("value").unwrap_or(&h["default"]), &h["variables"])
                && (h["choices"].is_null() || arr(&h["choices"]).iter().any(|x| x == &v))
            {
                let name = reqwest::header::HeaderName::from_bytes(k.as_bytes())?;
                reqwest::header::HeaderValue::from_str(&v)?;
                headers[name.as_str()] = json!(v);
            } else {
                warnings.push(format!("{n} requires header configuration in Edit config"));
            }
        }
        let e = json!({"url":u.as_str(),"type":if remote["type"]=="sse"{"sse"}else{"http"},"headers":headers});
        ensure!(
            !e.to_string().contains("${"),
            "Invalid environment reference"
        );
        config::validate(n, &e)?;
        out.push(json!({"source":origin,"name":n,"entry":e}));
    }
    Ok(())
}
pub async fn discover(s: &str) -> Result<(Vec<V>, Vec<String>)> {
    let mut u = config::safe_url(s.trim())?;
    if u.path() == "/" && u.query().is_none() {
        u.set_path("/.well-known/ai-catalog.json");
    }
    let root = document(
        u.clone(),
        if u.path().contains("ai-catalog") {
            "application/ai-catalog+json"
        } else {
            CARD
        },
    )
    .await?;
    let mut out = vec![];
    let mut warnings = vec![];
    let origin = u.origin().ascii_serialization();
    if let Some(items) = root.get("entries") {
        for item in items
            .as_array()
            .context("Invalid AI Catalog")?
            .iter()
            .filter(|i| i["type"] == CARD)
        {
            let found: Result<()> = async {
                ensure!(
                    item["url"].is_string() ^ item["data"].is_object(),
                    "Invalid card"
                );
                let card = if let Some(s) = item["url"].as_str() {
                    let link = config::safe_url(s)?;
                    if link.origin() != u.origin() {
                        warnings.push(format!(
                            "To inspect the external card, paste its URL: {link}"
                        ));
                        return Ok(());
                    }
                    document(link, CARD).await?
                } else {
                    item["data"].clone()
                };
                entries(card, &origin, &mut out, &mut warnings)
            }
            .await;
            if found.is_err() {
                warnings.push(format!("Could not read card {}", item["identifier"]));
            }
        }
    } else {
        entries(root, &origin, &mut out, &mut warnings)?;
    }
    Ok((out, warnings))
}
