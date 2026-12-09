use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{DynamicImage, ImageReader, Limits};
use ratatui_image::{picker::Picker, protocol::StatefulProtocol};
use serde_json::Value;
use std::io::Cursor;

pub(super) struct Output {
    pub text: String,
    pub image: Option<StatefulProtocol>,
}

fn preview(data: &str) -> Result<DynamicImage> {
    ensure!(
        data.len() <= 16 * 1024 * 1024,
        "Image exceeds preview limit"
    );
    let bytes = STANDARD.decode(data)?;
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode()?;
    Ok(if image.width().max(image.height()) > 1280 {
        image.thumbnail(1280, 1280)
    } else {
        image
    })
}

impl Output {
    pub fn from_reply(mut reply: Value, picker: &Picker) -> Self {
        let mut text = Vec::new();
        let mut image = None;
        if reply["isError"] == true {
            text.push("Tool error".into());
        }
        if let Some(items) = reply["content"].as_array_mut() {
            for item in items {
                match item["type"].as_str() {
                    Some("text") => text.push(item["text"].as_str().unwrap_or("").to_owned()),
                    Some("image") => {
                        let mime = item["mimeType"].as_str().unwrap_or("image");
                        if image.is_some() {
                            text.push(format!("[{mime}]"));
                        } else {
                            match item["data"]
                                .as_str()
                                .context("Missing image data")
                                .and_then(preview)
                            {
                                Ok(decoded) => {
                                    text.push(format!("{mime} · {:?}", picker.protocol_type()));
                                    image = Some(picker.new_resize_protocol(decoded));
                                }
                                Err(e) => text.push(format!("[{mime}] {e}")),
                            }
                        }
                    }
                    _ => {
                        if let Some(block) = item.as_object_mut() {
                            block.remove("data");
                        }
                        if let Some(resource) =
                            item.get_mut("resource").and_then(Value::as_object_mut)
                        {
                            resource.remove("blob");
                        }
                        text.push(serde_json::to_string_pretty(item).unwrap_or_default());
                    }
                }
            }
        }
        if reply["structuredContent"] != Value::Null {
            text.push(
                serde_json::to_string_pretty(&reply["structuredContent"]).unwrap_or_default(),
            );
        } else if text.is_empty() {
            text.push(serde_json::to_string_pretty(&reply).unwrap_or_default());
        }
        Self {
            text: super::plain(&text.join("\n\n")),
            image,
        }
    }
}
