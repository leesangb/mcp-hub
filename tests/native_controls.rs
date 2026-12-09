use anyhow::{Result, ensure};
use std::process::Command;

#[test]
fn native_sidebar_and_switch_target_the_selected_server() -> Result<()> {
    let bundle = std::env::temp_dir().join(format!("hub-controls-{}.app", uuid::Uuid::new_v4()));
    let contents = bundle.join("Contents");
    std::fs::create_dir_all(contents.join("MacOS"))?;
    let executable = contents.join("MacOS/controls");
    std::fs::write(
        contents.join("Info.plist"),
        r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
        <key>CFBundleIdentifier</key><string>local.mcp-hub.control-tests</string>
        <key>CFBundleExecutable</key><string>controls</string>
        <key>CFBundleDevelopmentRegion</key><string>en</string></dict></plist>"#,
    )?;
    for lang in ["en", "ko"] {
        let target = contents.join(format!("Resources/{lang}.lproj"));
        std::fs::create_dir_all(&target)?;
        std::fs::copy(
            format!("native/{lang}.lproj/Localizable.strings"),
            target.join("Localizable.strings"),
        )?;
    }
    let build = Command::new("xcrun")
        .args([
            "clang",
            "-fobjc-arc",
            "-framework",
            "AppKit",
            "tests/native_controls.m",
            "native/Localization.m",
            "native/ToolSearch.m",
            "native/ToolInspector.m",
            "native/ToolArguments.m",
            "native/ServerEditor.m",
            "-o",
        ])
        .arg(&executable)
        .status()?;
    ensure!(build.success(), "Could not build native control test");
    for (lang, locale) in [("en", "en_US"), ("ko", "ko_KR"), ("fr", "fr_FR")] {
        let result = Command::new(&executable)
            .args([
                "-AppleLanguages",
                &format!("({lang})"),
                "-AppleLocale",
                locale,
                lang,
            ])
            .env("TZ", "Asia/Seoul")
            .status()?;
        ensure!(
            result.success(),
            "Native control interaction failed in {lang}"
        );
    }
    std::fs::remove_dir_all(bundle)?;
    Ok(())
}
