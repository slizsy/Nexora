use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=setup.manifest");
    println!("cargo:rerun-if-changed=../Cargo.toml");
    let here = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let path = |p: &str| here.join(p).display().to_string().replace('\\', "/");
    let toml = std::fs::read_to_string("../Cargo.toml").unwrap();
    let version = toml.lines().find_map(|l| l.strip_prefix("version = \"")).unwrap().trim_end_matches('"').to_string();
    let commas = version.replace('.', ",") + ",0";
    let rc = format!(
        r#"#pragma code_page(65001)
1 ICON "{icon}"
1 24 "{manifest}"
1 VERSIONINFO FILEVERSION {commas} PRODUCTVERSION {commas}
BEGIN
  BLOCK "StringFileInfo" BEGIN BLOCK "040904b0" BEGIN
    VALUE "FileDescription", "Nexora Setup"
    VALUE "ProductName", "Nexora"
    VALUE "FileVersion", "{version}"
    VALUE "ProductVersion", "{version}"
  END END
  BLOCK "VarFileInfo" BEGIN VALUE "Translation", 0x409, 1200 END
END
1 DIALOGEX 0, 0, 250, 142
STYLE 0x90C80840
CAPTION "Nexora"
FONT 9, "Segoe UI"
BEGIN
  CONTROL 1, 100, "Static", 0x50000003, 14, 14, 21, 20
  LTEXT "", 101, 46, 13, 190, 14
  LTEXT "", 102, 46, 30, 190, 36
  AUTOCHECKBOX "", 103, 46, 70, 190, 12
  AUTOCHECKBOX "", 104, 46, 85, 190, 12
  DEFPUSHBUTTON "", 1, 128, 118, 54, 15
  PUSHBUTTON "Cancel", 2, 186, 118, 50, 15
END
"#,
        icon = path("../icon/nexora.ico"),
        manifest = path("setup.manifest"),
    );
    let f = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("setup.rc");
    std::fs::write(&f, rc).unwrap();
    embed_resource::compile_for(&f, ["NexoraSetup", "Uninstall"], embed_resource::NONE).manifest_required().unwrap();
    // runs as administrator from the downloads folder, so nothing lying next to it may be loaded
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
}
