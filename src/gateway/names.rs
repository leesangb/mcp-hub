use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    aead, digest, hmac,
    rand::{SecureRandom, SystemRandom},
};
use std::{fs, io::Write, os::unix::fs::OpenOptionsExt, path::Path};
pub fn hash(s: &str) -> String {
    digest::digest(&digest::SHA256, s.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
pub fn hash_suffix(s: &str) -> bool {
    s.rsplit_once('_').is_some_and(|(_, x)| {
        x.len() == 14
            && x.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}
pub fn valid_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
pub fn old_alias(s: &str, n: &str) -> String {
    let l = format!("{s}__{n}")
        .encode_utf16()
        .take(49)
        .map(|b| {
            if b < 128 && (b as u8).is_ascii_alphanumeric() || b == 45 || b == 95 {
                char::from_u32(b as u32).unwrap()
            } else {
                '_'
            }
        })
        .collect::<String>();
    format!("{l}_{}", &hash(&json!([s, n]).to_string())[..14])
}
pub fn alias(s: &str, n: &str) -> String {
    let q = format!("{s}__{n}");
    if valid_label(&q) && !n.is_empty() && !s.split('_').any(str::is_empty) && !hash_suffix(&q) {
        q
    } else {
        old_alias(s, n)
    }
}
pub fn uri(s: &str, u: &str) -> String {
    format!(
        "{}://{}/{}",
        if u.starts_with("ui://") {
            "ui"
        } else {
            "mcp-hub"
        },
        &hash(s)[..24],
        u
    )
}
pub fn original_uri<'a>(s: &str, u: &'a str) -> Option<&'a str> {
    let prefix = uri(s, if u.starts_with("ui://") { "ui://" } else { "" });
    u.strip_prefix(
        prefix
            .splitn(4, '/')
            .take(3)
            .collect::<Vec<_>>()
            .join("/")
            .as_str(),
    )?
    .strip_prefix('/')
}
pub fn wrapped_block(s: &str, b: &mut V) {
    let p = match b["type"].as_str() {
        Some("resource_link") => "/uri",
        Some("resource") => "/resource/uri",
        _ => return,
    };
    if let Some(v) = b.pointer_mut(p)
        && let Some(raw) = v.as_str()
    {
        *v = json!(uri(s, raw));
    }
}
pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    SystemRandom::new().fill(&mut b).expect("OS random source");
    b
}
pub struct Handles([u8; 32]);
impl Handles {
    pub fn open(dir: &Path) -> anyhow::Result<Self> {
        let p = dir.join("task-handle.key");
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&p)
        {
            Ok(mut f) => {
                f.write_all(&random::<32>())?;
                f.sync_all()?
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        Ok(Self(
            fs::read(p)?
                .try_into()
                .map_err(|_| anyhow::anyhow!("Invalid task key"))?,
        ))
    }
    fn cipher(&self) -> aead::LessSafeKey {
        aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, &self.0).unwrap())
    }
    pub fn seal(&self, owner: &str, id: &V) -> String {
        let mut buf = json!([owner, id]).to_string().into_bytes();
        let mut mac = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, &self.0));
        mac.update(b"task-nonce\0");
        mac.update(&buf);
        let nonce: [u8; 12] = mac.sign().as_ref()[..12].try_into().unwrap();
        let tag = self
            .cipher()
            .seal_in_place_separate_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::empty(),
                &mut buf,
            )
            .unwrap();
        URL_SAFE_NO_PAD.encode([&nonce[..], tag.as_ref(), &buf].concat())
    }
    pub fn decode(&self, handle: &str) -> Option<(String, V)> {
        let bytes = URL_SAFE_NO_PAD.decode(handle).ok()?;
        if bytes.len() < 28 {
            return None;
        }
        let mut buf = [&bytes[28..], &bytes[12..28]].concat();
        let plain = self
            .cipher()
            .open_in_place(
                aead::Nonce::try_assume_unique_for_key(&bytes[..12]).ok()?,
                aead::Aad::empty(),
                &mut buf,
            )
            .ok()?;
        serde_json::from_slice(plain).ok()
    }
}

pub fn legacy_output_schema(natural: &V) -> V {
    fn nested(v: &V, names: bool, recursive: bool) -> V {
        if let Some(a) = v.as_array() {
            return json!(
                a.iter()
                    .map(|v| nested(v, false, recursive))
                    .collect::<Vec<_>>()
            );
        }
        if !v.is_object()
            || (!names
                && v["$id"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty() && !id.starts_with('#')))
        {
            return v.clone();
        }
        let mut result = json!({});
        let mut convert = false;
        for (k, value) in obj(v) {
            if !names
                && matches!(k.as_str(), "$ref" | "$dynamicRef")
                && let Some(reference) = value
                    .as_str()
                    .and_then(|s| s.strip_prefix('#'))
                    .filter(|s| s.is_empty() || s.starts_with('/'))
            {
                result[k] = json!(format!("#/properties/result{reference}"));
            } else if !names && k == "$recursiveRef" && recursive && value == "#" {
                convert = true;
            } else if !names && matches!(k.as_str(), "const" | "enum" | "default" | "examples") {
                result[k] = value.clone();
            } else {
                result[k] = nested(
                    value,
                    !names
                        && matches!(
                            k.as_str(),
                            "properties"
                                | "patternProperties"
                                | "$defs"
                                | "definitions"
                                | "dependentSchemas"
                                | "dependencies"
                        ),
                    recursive,
                );
            }
        }
        if convert {
            if result.get("$ref").is_some() {
                let mut all = arr(&result["allOf"]).to_vec();
                all.push(json!({"$ref":"#/properties/result"}));
                result["allOf"] = json!(all);
            } else {
                result["$ref"] = json!("#/properties/result");
            }
        }
        result
    }
    let mut r = json!({"type":"object","properties":{"result":nested(natural,false,natural["$schema"].as_str().is_some_and(|s|s.contains("2019-09"))&&natural["$recursiveAnchor"]!=true)},"required":["result"]});
    if natural["$schema"].is_string() {
        r["$schema"] = natural["$schema"].clone();
    }
    r
}
