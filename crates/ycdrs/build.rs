fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        #[cfg(windows)]
        {
            embed_resource::compile("assets/app.rc", embed_resource::NONE)
                .manifest_optional()
                .expect("failed to compile Windows icon resource");
        }
        // When cross-compiling from a non-Windows host, embed_resource is not in
        // host build-dependencies; Windows native builds embed the resource above.
    }
}
