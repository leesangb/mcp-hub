use super::{SigningKey, V, config, json};
use anyhow::{Context, Result, ensure};
use p256::pkcs8::{DecodePrivateKey, EncodePrivateKey, LineEnding};
use serde_json::Map;
use std::{fs, io, path::PathBuf, sync::Mutex};

// Only the broker writes credentials. Its server connections can update them concurrently.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

pub(super) struct Credentials {
    pub(super) path: PathBuf,
    pub(super) id: String,
}

impl Credentials {
    fn entries(&self) -> Result<Map<String, V>> {
        match fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("Invalid credentials.json"),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Map::new()),
            Err(err) => Err(err).context("Cannot read credentials.json"),
        }
    }

    pub(super) fn load(&self) -> Result<V> {
        let saved = self
            .entries()?
            .remove(&self.id)
            .unwrap_or_else(|| json!({}));
        ensure!(
            saved.is_object(),
            "Invalid server entry in credentials.json"
        );
        Ok(saved)
    }

    fn update<T>(&self, edit: impl FnOnce(&mut Map<String, V>) -> Result<T>) -> Result<T> {
        let _guard = WRITE_LOCK.lock().unwrap();
        let mut entries = self.entries()?;
        let record = entries.entry(&self.id).or_insert_with(|| json!({}));
        let result = edit(
            record
                .as_object_mut()
                .context("Invalid server entry in credentials.json")?,
        )?;
        config::write_json(&self.path, &V::Object(entries))?;
        Ok(result)
    }

    pub(super) fn save_session(&self, saved: &V) -> Result<()> {
        self.update(|record| {
            for field in ["client", "tokens"] {
                if let Some(value) = saved.get(field) {
                    record.insert(field.into(), value.clone());
                } else {
                    record.remove(field);
                }
            }
            Ok(())
        })
    }

    pub(super) fn proof_key(&self) -> Result<SigningKey> {
        self.update(|record| {
            if let Some(pem) = record.get("dpopPrivateKey") {
                return Ok(SigningKey::from_pkcs8_pem(
                    pem.as_str().context("Invalid DPoP key")?,
                )?);
            }
            let key = SigningKey::random(&mut p256::elliptic_curve::rand_core::OsRng);
            let pem = key.to_pkcs8_pem(LineEnding::LF)?;
            record.insert("dpopPrivateKey".into(), json!(pem.as_str()));
            Ok(key)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_logins_preserve_each_servers_session_and_proof_key() -> Result<()> {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let path = dir.join("credentials.json");
        let first = Credentials {
            path: path.clone(),
            id: "first".into(),
        };
        let second = Credentials {
            path,
            id: "second".into(),
        };
        let key = first.proof_key()?.to_bytes();
        std::thread::scope(|threads| -> Result<()> {
            let login = threads
                .spawn(|| first.save_session(&json!({"tokens":{"access_token":"first-token"}})));
            second.save_session(&json!({"tokens":{"access_token":"second-token"}}))?;
            login.join().unwrap()
        })?;
        assert_eq!(first.load()?["tokens"]["access_token"], "first-token");
        assert_eq!(second.load()?["tokens"]["access_token"], "second-token");
        first.save_session(&json!({}))?;
        assert!(first.load()?.get("tokens").is_none());
        assert_eq!(first.proof_key()?.to_bytes(), key);
        assert_eq!(second.load()?["tokens"]["access_token"], "second-token");
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
