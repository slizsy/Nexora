fn main() {
    println!("cargo:rerun-if-changed=icon/nexora.rc");
    println!("cargo:rerun-if-changed=icon/nexora.ico");
    embed_resource::compile("icon/nexora.rc", embed_resource::NONE).manifest_optional().unwrap();
}
