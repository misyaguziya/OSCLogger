fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=icon.ico");
        println!("cargo:rerun-if-changed=icon.rc");
        embed_resource::compile("icon.rc", embed_resource::NONE)
            .manifest_required()
            .expect("could not embed the application icon");
    }
}
