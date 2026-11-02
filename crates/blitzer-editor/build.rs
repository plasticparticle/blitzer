//! Compiles `resources/icons` into a gresource bundle embedded in the binary,
//! so the toolbar icons do not depend on the installed icon theme.

use std::path::Path;

fn main() {
    let icons = Path::new("resources/icons");
    println!("cargo:rerun-if-changed={}", icons.display());
    let mut files: Vec<String> = std::fs::read_dir(icons.join("scalable/actions"))
        .expect("resources/icons/scalable/actions")
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|name| name.ends_with(".svg"))
        .collect();
    files.sort();
    let entries: String = files.iter().map(|f| format!("    <file>scalable/actions/{f}</file>\n")).collect();
    let xml = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gresources>\n  <gresource prefix=\"/org/omarchy/Blitzer/Editor/icons\">\n{entries}  </gresource>\n</gresources>\n");
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    let manifest = Path::new(&out).join("icons.gresource.xml");
    std::fs::write(&manifest, xml).expect("write gresource manifest");
    glib_build_tools::compile_resources(&[icons], manifest.to_str().expect("utf-8 OUT_DIR"), "blitzer-editor.gresource");
}
