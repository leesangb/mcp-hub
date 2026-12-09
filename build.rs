fn main() {
    println!("cargo:rerun-if-changed=native");
    cc::Build::new()
        .file("native/Localization.m")
        .file("native/Dashboard.m")
        .file("native/ToolSearch.m")
        .file("native/ToolInspector.m")
        .file("native/ToolArguments.m")
        .file("native/ServerEditor.m")
        .flag("-fobjc-arc")
        .compile("hub_desktop");
    println!("cargo:rustc-link-lib=framework=AppKit");
}
