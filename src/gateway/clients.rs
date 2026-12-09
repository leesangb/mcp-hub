use super::{V, config, json};
use anyhow::{Context, Result, bail, ensure};
use jsonc_parser::cst::{CstInputValue, CstObject, CstRootNode};
use std::{
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use toml_edit::{DocumentMut, Item, Table};
use uuid::Uuid;

pub const CLIENTS: &[&str] = &[
    "Codex",
    "Claude Code",
    "Claude Desktop",
    "OpenCode",
    "Cursor",
    "VS Code",
    "Windsurf",
];

pub fn path(client: &str) -> Result<PathBuf> {
    let home = crate::home();
    Ok(match client {
        "Claude Code" => env::var_os("CLAUDE_CONFIG_DIR")
            .map(PathBuf::from)
            .unwrap_or(home)
            .join(".claude.json"),
        "Claude Desktop" => {
            home.join("Library/Application Support/Claude/claude_desktop_config.json")
        }
        "Codex" => env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".codex"))
            .join("config.toml"),
        "Cursor" => home.join(".cursor/mcp.json"),
        "VS Code" => home.join("Library/Application Support/Code/User/mcp.json"),
        "Windsurf" => home.join(".codeium/windsurf/mcp_config.json"),
        "OpenCode" => {
            let dir = env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".config"))
                .join("opencode");
            if let Some(file) = env::var_os("OPENCODE_CONFIG") {
                PathBuf::from(file)
            } else if dir.join("opencode.jsonc").exists() {
                dir.join("opencode.jsonc")
            } else {
                dir.join("opencode.json")
            }
        }
        _ => bail!("Unknown client"),
    })
}

pub fn identify(file: &Path) -> Option<&'static str> {
    CLIENTS
        .iter()
        .copied()
        .find(|client| path(client).is_ok_and(|p| p == file))
        .or_else(|| {
            if file.ends_with(".codex/config.toml") {
                Some("Codex")
            } else if file.ends_with(".cursor/mcp.json") {
                Some("Cursor")
            } else if file.ends_with(".vscode/mcp.json") {
                Some("VS Code")
            } else {
                match file.file_name()?.to_str()? {
                    ".mcp.json" => Some("Claude Code"),
                    "opencode.json" | "opencode.jsonc" => Some("OpenCode"),
                    _ => None,
                }
            }
        })
}

pub fn keys(client: &str, doc: &V) -> &'static [&'static str] {
    match client {
        "Codex" => &["mcp_servers"],
        "VS Code" => &["servers"],
        "OpenCode"
            if doc["mcp"]["servers"].is_object()
                && doc["mcp"]["servers"]["type"].as_str().is_none() =>
        {
            &["mcp", "servers"]
        }
        "OpenCode"
            if doc["mcp"].as_object().is_some_and(|m| {
                m.values().any(|v| {
                    matches!(v["type"].as_str(), Some("local" | "remote"))
                        || v["enabled"].is_boolean()
                })
            }) =>
        {
            &["mcp"]
        }
        "OpenCode" => &["mcp", "servers"],
        _ => &["mcpServers"],
    }
}

pub fn parse(text: &str, toml: bool) -> Result<V> {
    if toml {
        serde_json::to_value(
            toml::from_str::<toml::Value>(text).context("Invalid TOML configuration")?,
        )
        .context("Invalid TOML configuration")
    } else {
        jsonc_parser::parse_to_serde_value(text, &Default::default())
            .map_err(|_| anyhow::anyhow!("Invalid JSON configuration"))?
            .context("Empty configuration")
    }
}

fn hub_entry(client: &str) -> Result<V> {
    let mut entry = crate::agent_entry()?;
    if client == "OpenCode" {
        let mut local = json!({"type":"local","command":[entry["command"], "--stdio"]});
        if let Some(env) = entry.get("env") {
            local["environment"] = env.clone();
        }
        return Ok(local);
    }
    if matches!(client, "Claude Code" | "VS Code") {
        entry["type"] = json!("stdio");
    }
    Ok(entry)
}

fn cst_value(v: &V) -> CstInputValue {
    match v {
        V::String(s) => s.clone().into(),
        V::Array(items) => CstInputValue::Array(items.iter().map(cst_value).collect()),
        V::Object(map) => {
            CstInputValue::Object(map.iter().map(|(k, v)| (k.clone(), cst_value(v))).collect())
        }
        _ => unreachable!("Hub registration contains only strings, arrays and objects"),
    }
}

fn unique_key(obj: &CstObject, key: &str) -> Result<()> {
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

fn edit_json(
    text: &str,
    keys: &[&str],
    add: Option<(&str, &V)>,
    remove: Option<&str>,
) -> Result<String> {
    let root =
        CstRootNode::parse(text, &Default::default()).context("Invalid JSON configuration")?;
    let mut obj = root
        .object_value()
        .context("Expected a configuration object")?;
    for key in keys {
        unique_key(&obj, key)?;
        obj = obj
            .object_value_or_create(key)
            .context("Expected a server map")?;
    }
    let mut names = std::collections::HashSet::new();
    for prop in obj.properties() {
        let name = prop
            .name()
            .context("Invalid server name")?
            .decoded_value()?;
        ensure!(
            names.insert(name.clone()),
            "Duplicate configuration key: {name}"
        );
    }
    if let Some(name) = remove {
        unique_key(&obj, name)?;
        obj.get(name)
            .context("Original server is missing")?
            .remove();
    }
    if let Some((name, entry)) = add {
        obj.append(name, cst_value(entry));
    }
    Ok(root.to_string())
}

fn edit_toml(text: &str, add: Option<(&str, &V)>, remove: Option<&str>) -> Result<String> {
    let mut doc = text
        .parse::<DocumentMut>()
        .context("Invalid TOML configuration")?;
    let servers = doc
        .entry("mcp_servers")
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .context("Expected an MCP server table")?;
    if let Some(name) = remove {
        servers.remove(name).context("Original server is missing")?;
    }
    if let Some((name, entry)) = add {
        let mut table = toml_edit::ser::to_document(entry)?.into_table();
        table.set_implicit(false);
        servers.insert(name, Item::Table(table));
    }
    Ok(doc.to_string())
}

fn read_existing(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

struct Registration {
    file: PathBuf,
    original: Option<String>,
    updated: Option<String>,
    name: String,
    alternate: bool,
    direct: serde_json::Map<String, V>,
    projects: V,
}

fn is_hub_command(entry: &V) -> bool {
    let command = &entry["command"];
    let (exe, arg) = if command.is_array() {
        (command.get(0), command.get(1))
    } else {
        (Some(command), entry["args"].get(0))
    };
    exe.and_then(V::as_str)
        .is_some_and(|s| config::hub_executable(s, entry))
        && arg.is_some_and(|v| v == "--stdio")
}

fn prepare(
    dir: &Path,
    client: &str,
    file: &Path,
    candidate: Option<&V>,
    http_port: Option<u64>,
) -> Result<Registration> {
    // Follow existing dotfile symlinks, including when the user's config is in a dotfiles repo.
    let file = match fs::symlink_metadata(file) {
        Ok(_) => file.canonicalize()?,
        Err(e) if e.kind() == ErrorKind::NotFound => file.to_owned(),
        Err(e) => return Err(e.into()),
    };
    ensure!(
        dir.join("config.json").canonicalize().ok().as_ref() != Some(&file),
        "Choose a client configuration"
    );
    let original = read_existing(&file)?;
    let is_toml = client == "Codex";
    let text = original
        .as_deref()
        .unwrap_or(if is_toml { "" } else { "{}" });
    let mut expected = parse(text, is_toml)?;
    let projects = if client == "Claude Code" && candidate.is_none() {
        expected.get("projects").cloned().unwrap_or_default()
    } else {
        V::Null
    };
    let scope;
    let keys: &[&str] = if let Some(project) = candidate.and_then(|c| c["project"].as_str()) {
        ensure!(client == "Claude Code", "Unexpected project scope");
        scope = ["projects", project, "mcpServers"];
        &scope
    } else {
        keys(client, &expected)
    };
    let mut map = &mut expected;
    for key in keys {
        let obj = map
            .as_object_mut()
            .context("Expected a configuration object")?;
        map = obj.entry(*key).or_insert_with(|| json!({}));
    }
    let servers = map.as_object_mut().context("Expected a server map")?;
    let hub = hub_entry(client)?;
    let mut remove = None;
    if let Some(candidate) = candidate {
        ensure!(
            !config::points_to_http_hub(&candidate["entry"], http_port),
            "Cannot register the hub as an upstream"
        );
        let name = candidate["name"].as_str().context("Missing server name")?;
        ensure!(
            servers.get(name) == Some(&candidate["raw"]),
            "Source entry changed. Scan the file again."
        );
        servers.shift_remove(name);
        remove = Some(name);
    }
    let mut installed = None;
    let mut implicit_stdio = hub.clone();
    if matches!(client, "Claude Code" | "VS Code") {
        implicit_stdio.as_object_mut().unwrap().shift_remove("type");
    }
    for (name, entry) in servers.iter() {
        if entry == &hub || entry == &implicit_stdio {
            ensure!(installed.is_none(), "Multiple hub registrations");
            installed = Some(name.clone());
        } else if is_hub_command(entry) || config::points_to_http_hub(entry, http_port) {
            bail!("Review the existing hub registration: {name}");
        }
    }
    let direct = servers
        .iter()
        .filter(|(k, _)| Some(*k) != installed.as_ref())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let alternate = installed.is_none() && servers.contains_key("hub");
    let name = installed.clone().unwrap_or_else(|| {
        if !alternate {
            return "hub".into();
        }
        let mut name = "mcp-hub".to_owned();
        let mut n = 2;
        while servers.contains_key(&name) {
            name = format!("mcp-hub-{n}");
            n += 1;
        }
        name
    });
    let add = if installed.is_some() {
        None
    } else {
        servers.insert(name.clone(), hub.clone());
        Some((name.as_str(), &hub))
    };
    let updated = if is_toml {
        edit_toml(text, add, remove)?
    } else {
        edit_json(text, keys, add, remove)?
    };
    ensure!(
        parse(&updated, is_toml)? == expected,
        "Could not preserve the client settings"
    );
    if !is_toml && serde_json::from_str::<V>(text).is_ok() {
        serde_json::from_str::<V>(&updated).context("Could not preserve strict JSON format")?;
    }
    let updated = (add.is_some() || remove.is_some()).then_some(updated);
    Ok(Registration {
        file,
        original,
        updated,
        name,
        alternate,
        projects,
        direct,
    })
}

fn report(dir: &Path, client: &str, file: &Path, config: Option<&V>) -> V {
    let mut row = json!({"client":client,"path":file});
    let inspected = (|| -> Result<()> {
        let cfg = config.context("Invalid config.json. Fix the file to reconnect.")?;
        let upstreams = super::obj(&cfg["mcpServers"]);
        let http_port = cfg["agentHttp"]["port"].as_u64();
        let plan = prepare(dir, client, file, None, http_port)?;
        let mut duplicates = Vec::new();
        let mut different = Vec::new();
        let mut overrides = Vec::new();
        let mut inspect = |entries: &serde_json::Map<String, V>, project: Option<&str>| {
            let base = project.map(|p| Path::new(p).join(".mcp.json"));
            for (name, raw) in entries {
                let display = project.map_or_else(|| name.clone(), |p| format!("{name} ({p})"));
                if project.is_some()
                    && (name == &plan.name
                        || is_hub_command(raw)
                        || config::points_to_http_hub(raw, http_port))
                {
                    overrides.push(display);
                    continue;
                }
                if raw["disabled"] == true || raw["enabled"] == false {
                    continue;
                }
                let entry =
                    config::import_entry(base.as_deref().unwrap_or(file), client, name, raw).ok();
                if let Some(registered) = upstreams.get(name) {
                    if entry
                        .as_ref()
                        .is_some_and(|v| config::accepts_import(registered, v))
                    {
                        duplicates.push(display);
                    } else {
                        different.push(display);
                    }
                } else if entry
                    .as_ref()
                    .is_some_and(|v| upstreams.values().any(|u| config::accepts_import(u, v)))
                {
                    duplicates.push(display);
                }
            }
        };
        inspect(&plan.direct, None);
        for (project, doc) in super::obj(&plan.projects) {
            if let Some(servers) = doc["mcpServers"].as_object() {
                inspect(servers, Some(project));
            }
        }
        row["state"] = json!(if plan.updated.is_none() {
            "installed"
        } else if plan.alternate {
            "nameConflict"
        } else if plan.original.is_none() {
            "newFile"
        } else {
            "ready"
        });
        row["name"] = json!(plan.name);
        row["duplicates"] = json!(duplicates);
        row["different"] = json!(different);
        row["overrides"] = json!(overrides);
        Ok(())
    })();
    if let Err(e) = inspected {
        row["state"] = json!("blocked");
        row["reason"] = json!(e.to_string());
    }
    row
}

pub fn reports(dir: &Path) -> Vec<V> {
    let cfg = config::load(dir).ok();
    CLIENTS
        .iter()
        .map(|&client| {
            report(
                dir,
                client,
                &path(client).expect("known client"),
                cfg.as_ref(),
            )
        })
        .collect()
}

#[derive(Debug)]
pub(super) struct SwitchUndo {
    pub id: Uuid,
    client_path: PathBuf,
    target: PathBuf,
    pub(super) backup: PathBuf,
    before: ring::digest::Digest,
    after: ring::digest::Digest,
}

impl SwitchUndo {
    pub fn restore(&self) -> Result<()> {
        let original = fs::read(&self.backup).context("The backup changed or is unavailable.")?;
        ensure!(
            fingerprint(&original).as_ref() == self.before.as_ref(),
            "The backup changed or is unavailable."
        );
        config::write_private_checked(&self.target, &original, || {
            ensure!(
                self.client_path.canonicalize().ok().as_ref() == Some(&self.target)
                    && fs::read(&self.target)
                        .is_ok_and(|bytes| fingerprint(&bytes).as_ref() == self.after.as_ref()),
                "The client configuration changed after the switch. Restore the backup manually."
            );
            Ok(())
        })
    }
}

fn fingerprint(bytes: &[u8]) -> ring::digest::Digest {
    ring::digest::digest(&ring::digest::SHA256, bytes)
}

pub fn switch_registration(dir: &Path, candidate: &V, cfg: &V) -> Result<String> {
    let client = candidate["client"]
        .as_str()
        .context("Choose a local client configuration")?;
    let file = candidate["path"].as_str().context("Missing source file")?;
    Ok(prepare(
        dir,
        client,
        Path::new(file),
        Some(candidate),
        cfg["agentHttp"]["port"].as_u64(),
    )?
    .name)
}

pub fn install(
    dir: &Path,
    client: &str,
    client_path: &Path,
    candidate: Option<&V>,
    requested_name: Option<&str>,
    save_upstream: impl FnOnce() -> Result<()>,
) -> Result<(String, Option<SwitchUndo>)> {
    let Registration {
        file,
        original,
        updated,
        name,
        alternate,
        ..
    } = prepare(
        dir,
        client,
        client_path,
        candidate,
        config::load(dir)
            .ok()
            .and_then(|cfg| cfg["agentHttp"]["port"].as_u64()),
    )?;
    ensure!(
        !alternate || requested_name == Some(name.as_str()),
        "A different entry named hub already exists in {client}"
    );
    ensure!(
        requested_name.is_none_or(|v| v == name),
        "Client configuration changed. Try again."
    );
    let Some(updated) = updated else {
        return Ok((format!("Hub is already installed in {client}."), None));
    };
    let backup = if let Some(bytes) = &original {
        let path = dir.join("backups").join(format!(
            "{}-{}-{}",
            client,
            Uuid::new_v4(),
            file.file_name().unwrap_or_default().to_string_lossy()
        ));
        config::write_private(&path, bytes.as_bytes())?;
        Some(path)
    } else {
        None
    };
    save_upstream()?;
    config::write_private_checked(&file, updated.as_bytes(), || {
        ensure!(
            (original.is_none() || client_path.canonicalize().ok().as_ref() == Some(&file))
                && read_existing(&file)? == original,
            "Client configuration changed. Try again."
        );
        Ok(())
    })?;
    let mut msg = format!("Hub installed in {client}. Reload the client to connect.");
    if let Some(path) = &backup {
        msg.push_str(&format!(" Backup: {}", path.display()));
    }
    let undo = match (candidate, backup, original) {
        (Some(_), Some(backup), Some(before)) => Some(SwitchUndo {
            id: Uuid::new_v4(),
            client_path: client_path.to_owned(),
            target: file,
            backup,
            before: fingerprint(before.as_bytes()),
            after: fingerprint(updated.as_bytes()),
        }),
        _ => None,
    };
    Ok((msg, undo))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn occupied_name_is_preserved_and_the_previewed_alternative_is_rechecked() -> Result<()> {
        let dir = env::temp_dir().join(format!("hub-preflight-{}", Uuid::new_v4()));
        fs::create_dir(&dir)?;
        let file = dir.join("config.toml");
        let original = "# keep\n[mcp_servers.hub]\ncommand = \"/my/server\"\n";
        fs::write(&file, original)?;
        let cfg = json!({"mcpServers":{}});
        let preview = report(&dir, "Codex", &file, Some(&cfg));
        assert_eq!(preview["state"], "nameConflict");
        assert_eq!(preview["name"], "mcp-hub");
        assert!(!dir.join("backups").exists());
        assert!(install(&dir, "Codex", &file, None, None, || Ok(())).is_err());
        assert_eq!(fs::read_to_string(&file)?, original);
        fs::write(
            &file,
            format!("{original}[mcp_servers.mcp-hub]\ncommand = \"/other/server\"\n"),
        )?;
        assert!(install(&dir, "Codex", &file, None, Some("mcp-hub"), || Ok(())).is_err());
        install(&dir, "Codex", &file, None, Some("mcp-hub-2"), || Ok(()))?;
        let saved = fs::read_to_string(&file)?;
        assert!(saved.contains(original));
        assert_eq!(
            parse(&saved, true)?["mcp_servers"]["mcp-hub"]["command"],
            "/other/server"
        );
        let preview = report(&dir, "Codex", &file, Some(&cfg));
        assert_eq!(preview["state"], "installed");
        assert_eq!(preview["name"], "mcp-hub-2");
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn undo_restores_the_exact_client_file_and_preserves_the_hub_copy() -> Result<()> {
        let dir = env::temp_dir().join(format!("hub-undo-{}", Uuid::new_v4()));
        fs::create_dir(&dir)?;
        let file = dir.join("cursor.json");
        let entry = json!({"command":"/example/upstream"});
        let selected = json!({"name":"direct","raw":entry});
        let original = "{ // preserve this comment\n \"mcpServers\": {\"direct\": {\"command\": \"/example/upstream\"}}\n}\n";
        fs::write(&file, original)?;
        let hub_config = dir.join("config.json");
        let (_, receipt) = install(&dir, "Cursor", &file, Some(&selected), None, || {
            config::write_json(&hub_config, &json!({"mcpServers":{"imported": entry}}))
        })?;
        let switched = parse(&fs::read_to_string(&file)?, false)?;
        assert!(switched["mcpServers"]["hub"].is_object());
        assert!(switched["mcpServers"].get("direct").is_none());
        receipt.context("Missing switch receipt")?.restore()?;
        assert_eq!(fs::read_to_string(&file)?, original);
        assert_eq!(config::load(&dir)?["mcpServers"]["imported"], entry);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn undo_through_a_symlink_refuses_changed_configs_and_preserves_an_existing_hub_alias()
    -> Result<()> {
        let dir = env::temp_dir().join(format!("hub-alias-undo-{}", Uuid::new_v4()));
        fs::create_dir(&dir)?;
        let target = dir.join("target.json");
        let client_file = dir.join("cursor.json");
        let entry = json!({"command":"/test/upstream"});
        let original = json!({"mcpServers":{"my-hub":hub_entry("Cursor")?,"direct":entry}});
        fs::write(&target, original.to_string())?;
        std::os::unix::fs::symlink(&target, &client_file)?;
        let selected = json!({"name":"direct","raw":entry});
        let (_, receipt) = install(&dir, "Cursor", &client_file, Some(&selected), None, || {
            Ok(())
        })?;
        let receipt = receipt.context("Missing switch receipt")?;
        let switched = fs::read_to_string(&target)?;
        assert_eq!(
            parse(&switched, false)?["mcpServers"],
            json!({"my-hub":original["mcpServers"]["my-hub"]})
        );

        let other = dir.join("other.json");
        fs::write(&other, &switched)?;
        fs::remove_file(&client_file)?;
        std::os::unix::fs::symlink(&other, &client_file)?;
        assert!(receipt.restore().is_err());
        assert_eq!(fs::read_to_string(&other)?, switched);
        assert_eq!(fs::read_to_string(&target)?, switched);
        fs::remove_file(&client_file)?;
        std::os::unix::fs::symlink(&target, &client_file)?;
        fs::write(&target, "{\"updatedByClient\":true}")?;
        assert!(receipt.restore().is_err());
        assert_eq!(
            fs::read_to_string(&client_file)?,
            "{\"updatedByClient\":true}"
        );

        fs::write(&target, &switched)?;
        receipt.restore()?;
        assert!(client_file.is_symlink());
        assert_eq!(fs::read_to_string(&client_file)?, original.to_string());
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn switching_preserves_the_original_until_the_hub_has_saved_the_same_server() -> Result<()> {
        let dir = env::temp_dir().join(format!("hub-switch-{}", Uuid::new_v4()));
        fs::create_dir(&dir)?;
        let file = dir.join("opencode.jsonc");
        let original = r#"{ // keep this comment
            "model":"unchanged", "mcp":{"servers":{
                "selected":{"type":"local","command":["sample"]},
                "other":{"type":"remote","url":"https://example.org/mcp"},
            }}
        }"#;
        fs::write(&file, original)?;
        let selected = json!({"name":"selected","raw":{"type":"local","command":["sample"]}});
        let err = install(&dir, "OpenCode", &file, Some(&selected), None, || {
            bail!("Hub save failed")
        })
        .unwrap_err();
        assert_eq!(err.to_string(), "Hub save failed");
        assert_eq!(fs::read_to_string(&file)?, original);
        install(&dir, "OpenCode", &file, Some(&selected), None, || Ok(()))?;
        let updated = fs::read_to_string(&file)?;
        assert!(updated.contains("// keep this comment"));
        let after = parse(&updated, false)?;
        assert_eq!(after["model"], "unchanged");
        assert_eq!(
            after["mcp"]["servers"]["other"]["url"],
            "https://example.org/mcp"
        );
        assert!(after["mcp"]["servers"].get("selected").is_none());
        assert_eq!(after["mcp"]["servers"]["hub"]["command"][1], "--stdio");
        assert!(fs::read_dir(dir.join("backups"))?.next().is_some());
        for backup in fs::read_dir(dir.join("backups"))? {
            assert_eq!(fs::read_to_string(backup?.path())?, original);
        }
        install(&dir, "OpenCode", &file, None, None, || Ok(()))?;
        assert_eq!(fs::read_to_string(&file)?, updated);
        fs::write(&file, original.replace("sample", "edited"))?;
        assert!(
            install(&dir, "OpenCode", &file, Some(&selected), None, || panic!(
                "Stale upstream was saved"
            ))
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(&file)?,
            original.replace("sample", "edited")
        );
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
