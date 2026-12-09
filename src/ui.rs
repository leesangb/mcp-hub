use super::{daemon, directory, login_item, login_path};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::ffi::{CStr, CString, c_char, c_void};
use std::io::{BufRead, BufReader, Write};
use std::{
    os::unix::net::UnixStream,
    sync::{Arc, Mutex},
    time::Duration,
};

unsafe extern "C" {
    fn hub_run(
        background: bool,
        settings: *const c_char,
        context: *mut c_void,
        action: extern "C" fn(*mut c_void, *const c_char),
    );
    fn hub_receive(message: *const c_char);
}

fn receive(message: &str) {
    if let Ok(message) = CString::new(message) {
        // AppKit copies the message before scheduling its main-thread update.
        unsafe { hub_receive(message.as_ptr()) };
    }
}

type DesktopLink = Arc<Mutex<Option<UnixStream>>>;

fn watch(link: DesktopLink) {
    let path = directory().join("desktop.sock");
    std::thread::spawn(move || {
        loop {
            if let Ok(stream) = UnixStream::connect(&path)
                && crate::gateway::management::verify_peer(&stream).is_ok()
                && let Ok(writer) = stream.try_clone()
            {
                let _ = writer.set_write_timeout(Some(Duration::from_secs(2)));
                *link.lock().unwrap() = Some(writer);
                for line in BufReader::new(stream)
                    .lines()
                    .map_while(std::result::Result::ok)
                {
                    receive(&line);
                }
                *link.lock().unwrap() = None;
                receive(r#"{"stopped":true,"notice":"Gateway stopped."}"#);
            }
            // Reattach if another client starts the service. Closing it must keep it stopped.
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

fn send(link: &DesktopLink, cmd: &Value) -> Result<()> {
    let mut writer = link.lock().unwrap();
    writeln!(
        writer
            .as_mut()
            .context("Gateway stopped. Reopen the window to start it.")?,
        "{cmd}"
    )?;
    Ok(())
}

extern "C" fn action(context: *mut c_void, message: *const c_char) {
    // Both pointers are borrowed synchronously by hub_run on the main thread.
    let link = unsafe { &*context.cast::<DesktopLink>() };
    let bytes = unsafe { CStr::from_ptr(message) }.to_bytes();
    let result = (|| -> anyhow::Result<()> {
        let cmd: Value = serde_json::from_slice(bytes)?;
        if cmd["op"] == "startGateway" {
            daemon::ensure_running()?;
        } else if cmd["op"] == "installCLI" {
            let result = crate::cli::install_link();
            let path = crate::cli::installed_path();
            receive(&json!({"cliInstalled":path.is_some(),"cliPath":path,"cliError": result.err().map(|e|e.to_string())}).to_string());
        } else if cmd["op"] == "login" {
            let enable = cmd["enabled"]
                .as_bool()
                .ok_or_else(|| anyhow::anyhow!("Missing login preference"))?;
            login_item(&login_path(), &std::env::current_exe()?, enable)?;
            receive(&json!({"login":enable}).to_string());
        } else {
            let failure = match cmd["op"].as_str() {
                Some("testTool") => Some(json!({"toolCall":cmd["requestId"]})),
                Some("addServer") => Some(json!({"addServer":cmd["name"]})),
                _ => None,
            };
            let sent = send(link, &cmd);
            if let (Some(mut event), Err(error)) = (failure, &sent) {
                event["error"] = if event.get("toolCall").is_some() {
                    json!({"message":error.to_string()})
                } else {
                    json!(error.to_string())
                };
                receive(&event.to_string());
            } else {
                sent?;
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        receive(&json!({"notice": error.to_string(), "login":login_path().is_file()}).to_string());
    }
}

pub fn run(background: bool) {
    let entry = crate::agent_entry().expect("app executable");
    let cli_path = crate::cli::installed_path();
    let mut settings = json!({
        "agent": {"mcpServers": {"hub":entry}}, "configPath":directory().join("config.json"),
        "login":login_path().is_file(), "cliInstalled":cli_path.is_some(), "cliPath":cli_path
    });
    let mut link: DesktopLink = Arc::new(Mutex::new(None));
    if let Err(error) = daemon::ensure_running() {
        settings["notice"] = json!(format!("{error:#}"));
    }
    watch(link.clone());
    let settings = CString::new(settings.to_string()).expect("JSON has no embedded NUL bytes");
    unsafe {
        hub_run(
            background,
            settings.as_ptr(),
            (&raw mut link).cast(),
            action,
        )
    };
}
