use anyhow::{Context, Result, bail, ensure};
use std::{
    env, fs, io,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, OpenOptionsExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};

struct Service {
    dir: PathBuf,
    label: String,
    domain: String,
    _lock: fs::File,
}

fn launchctl(args: &[&str]) -> Result<Output> {
    Ok(Command::new("/bin/launchctl").args(args).output()?)
}

fn check(output: Output) -> Result<()> {
    ensure!(
        output.status.success(),
        "launchctl {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

impl Service {
    fn lock(dir: &Path) -> Result<Self> {
        let dir = dir.canonicalize()?;
        let lock = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(dir.join("lifecycle.lock"))?;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(40))
                }
                Err(fs::TryLockError::WouldBlock) => {
                    bail!("Timed out waiting for another gateway lifecycle operation")
                }
                Err(fs::TryLockError::Error(e)) => return Err(e.into()),
            }
        }
        let digest = ring::digest::digest(&ring::digest::SHA256, dir.as_os_str().as_bytes());
        let key: String = digest.as_ref()[..16]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Ok(Self {
            dir,
            label: format!("local.mcp-hub.gateway.{key}"),
            domain: format!("user/{}", unsafe { libc::geteuid() }),
            _lock: lock,
        })
    }
    fn target(&self) -> String {
        format!("{}/{}", self.domain, self.label)
    }
    fn loaded(&self) -> Result<bool> {
        Ok(launchctl(&["print", &self.target()])?.status.success())
    }
    fn unload(&self) -> Result<()> {
        check(launchctl(&["bootout", &self.target()])?)
    }
    fn bootstrap(&self) -> Result<()> {
        let mut job = plist::Dictionary::new();
        job.insert("Label".into(), self.label.clone().into());
        job.insert(
            "ProgramArguments".into(),
            plist::Value::Array(vec![
                env::current_exe()?
                    .to_str()
                    .context("Invalid binary path")?
                    .into(),
                "--daemon".into(),
            ]),
        );
        job.insert("RunAtLoad".into(), true.into());
        job.insert("LimitLoadToSessionType".into(), "Background".into());
        let mut vars = plist::Dictionary::new();
        vars.insert(
            "MCP_HUB_HOME".into(),
            self.dir.to_str().context("Invalid profile path")?.into(),
        );
        for key in [
            "HOME",
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "XDG_CONFIG_HOME",
            "OPENCODE_CONFIG",
        ] {
            if let Ok(value) = env::var(key) {
                vars.insert(key.into(), value.into());
            }
        }
        let mut paths: Vec<_> =
            env::split_paths(&env::var_os("PATH").unwrap_or_default()).collect();
        paths.extend([
            crate::home().join(".volta/bin"),
            crate::home().join(".local/bin"),
            crate::home().join(".bun/bin"),
            "/opt/homebrew/bin".into(),
            "/usr/local/bin".into(),
            "/usr/bin".into(),
            "/bin".into(),
        ]);
        vars.insert(
            "PATH".into(),
            env::join_paths(paths)?
                .to_str()
                .context("Invalid PATH")?
                .into(),
        );
        job.insert(
            "EnvironmentVariables".into(),
            plist::Value::Dictionary(vars),
        );
        let path = self.dir.join("daemon.plist");
        let mut bytes = Vec::new();
        plist::to_writer_xml(&mut bytes, &plist::Value::Dictionary(job))?;
        crate::gateway::write_private(&path, &bytes)?;
        check(launchctl(&[
            "bootstrap",
            &self.domain,
            path.to_str().context("Invalid plist path")?,
        ])?)
    }
}

fn online(dir: &Path) -> Result<bool> {
    match UnixStream::connect(dir.join("cli.sock")) {
        Ok(socket) => crate::gateway::management::probe(socket),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
            ) =>
        {
            Ok(false)
        }
        Err(e) => Err(e.into()),
    }
}

fn wait_stopped(dir: &Path) -> Result<()> {
    let lock = match fs::File::open(dir.join("broker.lock")) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let end = Instant::now() + Duration::from_secs(12);
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(()),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < end => {
                thread::sleep(Duration::from_millis(40))
            }
            Err(fs::TryLockError::WouldBlock) => bail!("Timed out waiting for the gateway to stop"),
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

pub fn ensure_running() -> Result<bool> {
    let dir = crate::directory();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let service = Service::lock(&dir)?;
    if online(&dir)? {
        return Ok(false);
    }
    if service.loaded()? {
        service.unload()?;
        wait_stopped(&dir)?;
    }
    service.bootstrap()?;
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if online(&dir)? {
            return Ok(true);
        }
        thread::sleep(Duration::from_millis(40));
    }
    service.unload()?;
    bail!("Gateway did not start for {}", dir.display())
}

pub fn stop() -> Result<bool> {
    let dir = crate::directory();
    if !dir.try_exists()? {
        return Ok(false);
    }
    let service = Service::lock(&dir)?;
    if service.loaded()? {
        service.unload()?;
    } else if online(&dir)? {
        crate::gateway::management::execute(&dir, crate::gateway::management::Request::Shutdown)?;
    } else {
        wait_stopped(&dir)?;
        return Ok(false);
    }
    wait_stopped(&dir)?;
    Ok(true)
}
