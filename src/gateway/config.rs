use super::*;
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::LazyLock,
};
use url::Url;

pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("Missing parent directory")?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let tmp = parent.join(format!(".mcp-hub-{}", uuid::Uuid::new_v4()));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| {
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    Ok(result?)
}
pub fn write_json(path: &Path, v: &V) -> Result<()> {
    let mut data = serde_json::to_vec_pretty(v)?;
    data.push(b'\n');
    write_private(path, &data)
}
pub fn secure(url: &Url) -> bool {
    url.scheme() == "https"
        || url.scheme() == "http"
            && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
}
pub fn safe_url(s: &str) -> Result<Url> {
    let u = Url::parse(s)?;
    ensure!(
        secure(&u) && u.username().is_empty() && u.password().is_none() && u.fragment().is_none(),
        "Expected HTTPS or a loopback URL"
    );
    Ok(u)
}
pub fn env_value(k: &str) -> Result<String> {
    std::env::var(k).with_context(|| format!("Missing environment variable {k}"))
}
pub fn expand(s: &str) -> Result<String> {
    static VAR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\$\{(?:env:)?([A-Za-z_][A-Za-z_0-9]*)\}").unwrap());
    let mut out = String::new();
    let mut offset = 0;
    for cap in VAR.captures_iter(s) {
        let m = cap.get(0).unwrap();
        out.push_str(&s[offset..m.start()]);
        out.push_str(&env_value(&cap[1])?);
        offset = m.end();
    }
    out.push_str(&s[offset..]);
    Ok(out)
}
pub fn validate(name: &str, e: &V) -> Result<()> {
    ensure!(!name.trim().is_empty(), "Empty server name");
    let map = e.as_object().context("Expected server object")?;
    for (k, v) in map {
        match k.as_str() {
            "args" | "scopes" | "envVars" | "enabledTools" | "disabledTools" => ensure!(
                v.as_array().is_some_and(|v| v.iter().all(V::is_string)),
                "Expected string array for {k}"
            ),
            "headers" | "envHeaders" | "env" | "toolNames" => ensure!(
                v.as_object().is_some_and(|m| m.values().all(V::is_string)),
                "Expected string map for {k}"
            ),
            "enabled" | "dpop" => ensure!(v.is_boolean(), "Expected boolean for {k}"),
            "startup_timeout_sec" | "tool_timeout_sec" => ensure!(
                v.as_f64().is_some_and(|n| n > 0.0 && n <= 86400.0),
                "Invalid timeout"
            ),
            "type"
            | "description"
            | "command"
            | "cwd"
            | "url"
            | "bearerTokenEnv"
            | "auth"
            | "clientId"
            | "redirectUri"
            | "tokenEndpointAuthMethod"
            | "clientMetadataUrl"
            | "expectedIssuer"
            | "clientSecretEnv"
            | "privateKeyEnv"
            | "assertionEnv"
            | "assertionFile"
            | "algorithm"
            | "idpTokenEndpoint"
            | "idpUrl"
            | "idpClientId"
            | "idpClientSecretEnv"
            | "idTokenEnv" => ensure!(v.is_string(), "Expected string for {k}"),
            _ => bail!("Unsupported server setting {k}"),
        }
    }
    for label in obj(&e["toolNames"]).values().filter_map(V::as_str) {
        ensure!(
            valid_label(label) && !label.contains("__") && !hash_suffix(label),
            "Reserved tool name"
        );
    }
    let command = e["command"].as_str().filter(|s| !s.is_empty());
    ensure!(
        command.is_some() ^ e["url"].is_string(),
        "Set one command or URL"
    );
    if let Some(cmd) = command {
        ensure!(
            Path::new(cmd).file_name().and_then(|s| s.to_str()) != Some("mcp-hub"),
            "Cannot register the hub as an upstream"
        );
        ensure!(
            matches!(e["type"].as_str(), None | Some("stdio")) && !e["auth"].is_string(),
            "Invalid stdio options"
        );
    }
    if let Some(url) = e["url"].as_str() {
        let u = Url::parse(url)?;
        ensure!(
            matches!(u.scheme(), "http" | "https")
                && u.username().is_empty()
                && u.password().is_none(),
            "Invalid resource URL"
        );
        ensure!(
            matches!(
                e["type"].as_str(),
                None | Some("http" | "sse" | "streamable-http")
            ),
            "Invalid transport"
        );
        if e["auth"].is_string()
            || e["bearerTokenEnv"].is_string()
            || !obj(&e["headers"]).is_empty()
            || !obj(&e["envHeaders"]).is_empty()
        {
            ensure!(secure(&u), "Credentials require HTTPS or loopback");
        }
    }
    if let Some(mode) = e["auth"].as_str() {
        ensure!(
            !e["bearerTokenEnv"].is_string()
                && !["headers", "envHeaders"].iter().any(|k| obj(&e[k])
                    .keys()
                    .any(|h| matches!(h.to_ascii_lowercase().as_str(), "authorization" | "dpop"))),
            "OAuth owns the authorization headers"
        );
        match mode {
            "oauth" => {}
            "client_credentials" => ensure!(
                e["clientId"].is_string()
                    && e["expectedIssuer"].is_string()
                    && (e["privateKeyEnv"].is_string() ^ e["clientSecretEnv"].is_string()),
                "Missing client credentials"
            ),
            "enterprise" => ensure!(
                [
                    "clientId",
                    "expectedIssuer",
                    "idpUrl",
                    "idpClientId",
                    "idTokenEnv",
                    "clientSecretEnv"
                ]
                .iter()
                .all(|k| e[k].is_string()),
                "Missing enterprise registration"
            ),
            "workload" => ensure!(
                e["expectedIssuer"].is_string()
                    && (e["assertionFile"].is_string() ^ e["assertionEnv"].is_string()),
                "Missing workload issuer or assertion"
            ),
            _ => bail!("Invalid authentication mode"),
        }
    }
    ensure!(
        !e["clientSecretEnv"].is_string() || e["expectedIssuer"].is_string(),
        "Confidential clients require expectedIssuer"
    );
    ensure!(
        e["dpop"].is_null() || e["auth"] == "oauth",
        "DPoP requires browser OAuth"
    );
    ensure!(
        matches!(
            e["tokenEndpointAuthMethod"].as_str(),
            None | Some("client_secret_basic" | "client_secret_post" | "none")
        ),
        "Invalid client authentication method"
    );
    for k in [
        "expectedIssuer",
        "idpUrl",
        "idpTokenEndpoint",
        "clientMetadataUrl",
    ] {
        if let Some(v) = e[k].as_str() {
            safe_url(v)?;
        }
    }
    if let Some(s) = e["redirectUri"].as_str() {
        let u = safe_url(s)?;
        ensure!(
            u.scheme() == "http"
                && u.host_str() == Some("127.0.0.1")
                && u.port().is_some()
                && u.query().is_none(),
            "Invalid OAuth callback"
        );
    }
    Ok(())
}
pub fn load(dir: &Path) -> Result<V> {
    let path = dir.join("config.json");
    let cfg: V = serde_json::from_slice(&fs::read(path)?)?;
    for (name, e) in cfg["mcpServers"]
        .as_object()
        .context("Missing mcpServers")?
    {
        validate(name, e)?;
    }
    if let Some(h) = cfg.get("agentHttp") {
        ensure!(
            h["port"].as_u64().is_some_and(|p| p > 0 && p <= 65535)
                && h["tokenEnv"].as_str().is_some_and(|s| !s.is_empty()),
            "Invalid agentHttp"
        );
    }
    Ok(cfg)
}
pub fn allowed(e: &V, name: &str) -> bool {
    !arr(&e["disabledTools"]).iter().any(|n| n == name)
        && (e["enabledTools"].is_null() || arr(&e["enabledTools"]).iter().any(|n| n == name))
}
pub fn connection_key(e: &V) -> V {
    let mut e = e.clone();
    for k in ["toolNames", "enabledTools", "disabledTools"] {
        e.as_object_mut().unwrap().shift_remove(k);
    }
    e
}
fn import_entry(path: &Path, name: &str, raw: &V) -> Result<V> {
    let mut e = raw.as_object().context("Invalid server")?.clone();
    e.shift_remove("disabled");
    for (old, new) in [
        ("env_vars", "envVars"),
        ("http_headers", "headers"),
        ("env_http_headers", "envHeaders"),
        ("bearer_token_env_var", "bearerTokenEnv"),
        ("baseUrl", "url"),
        ("serverUrl", "url"),
        ("enabled_tools", "enabledTools"),
        ("disabled_tools", "disabledTools"),
    ] {
        if let Some(v) = e.shift_remove(old) {
            e.insert(new.into(), v);
        }
    }
    let base = std::path::absolute(path)?.parent().unwrap().to_owned();
    if let Some(cwd) = e.get("cwd").and_then(V::as_str) {
        e.insert("cwd".into(), json!(base.join(cwd)));
    } else if e.contains_key("command")
        && e.get("args").and_then(V::as_array).is_some_and(|a| {
            a.iter()
                .filter_map(V::as_str)
                .any(|s| s.starts_with("./") || s.starts_with("../"))
        })
    {
        e.insert("cwd".into(), json!(base));
    }
    if let Some(cmd) = e
        .get("command")
        .and_then(V::as_str)
        .filter(|s| s.starts_with("./") || s.starts_with("../"))
    {
        let p = e
            .get("cwd")
            .and_then(V::as_str)
            .map(Path::new)
            .unwrap_or(&base)
            .join(cmd);
        e.insert("command".into(), json!(p));
    }
    let e = V::Object(e);
    let raw = e.to_string();
    ensure!(
        ![
            "${input:",
            "${input}",
            "${workspaceFolder:",
            "${workspaceFolder}",
            "${command:",
            "${command}",
            "${config:",
            "${config}"
        ]
        .iter()
        .any(|p| raw.contains(p))
            && !arr(&e["args"])
                .iter()
                .filter_map(V::as_str)
                .any(|s| s.contains("${")),
        "Unsupported substitution"
    );
    validate(name, &e)?;
    Ok(e)
}
pub fn discover_file(selected: Option<&str>) -> (Vec<V>, Vec<String>) {
    let home = super::super::home();
    let files: Vec<(&str, PathBuf)> = if let Some(p) = selected {
        vec![("Selected file", p.into())]
    } else {
        [
            (
                "Claude Desktop",
                "Library/Application Support/Claude/claude_desktop_config.json",
            ),
            (
                "Claude Desktop",
                "Library/Application Support/Claude/settings.json",
            ),
            ("Claude Code", ".claude.json"),
            ("Claude Code", ".claude/mcp.json"),
            ("Cursor", ".cursor/mcp.json"),
            ("Cursor", "Library/Application Support/Cursor/User/mcp.json"),
            ("Codex", ".codex/config.toml"),
            ("VS Code", "Library/Application Support/Code/User/mcp.json"),
            ("Windsurf", ".codeium/windsurf/mcp_config.json"),
            ("mcporter", ".mcporter/mcporter.json"),
            ("mcporter", ".mcporter/mcporter.jsonc"),
        ]
        .into_iter()
        .map(|(s, p)| (s, home.join(p)))
        .collect()
    };
    let mut out = vec![];
    let mut warnings = vec![];
    for (label, path) in files {
        let raw = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                warnings.push(format!("Could not read {label}"));
                continue;
            }
        };
        let doc: Result<V> = (|| {
            Ok(if path.extension().is_some_and(|e| e == "toml") {
                serde_json::to_value(toml::from_str::<toml::Value>(&raw)?)?
            } else {
                jsonc_parser::parse_to_serde_value(&raw, &Default::default())?
                    .context("Empty configuration")?
            })
        })();
        let Ok(doc) = doc else {
            warnings.push(format!("Could not read {label}"));
            continue;
        };
        for (name, v) in obj(doc
            .get("mcpServers")
            .or(doc.get("mcp_servers"))
            .unwrap_or(&doc["servers"]))
        {
            if v["enabled"] == false || v["disabled"] == true {
                continue;
            }
            match import_entry(&path, name, v) {
                Ok(entry) => out.push(json!({"source":label,"name":name,"entry":entry})),
                Err(_) => warnings.push(format!("{label} / {name} has an unsupported setting")),
            }
        }
    }
    (out, warnings)
}
