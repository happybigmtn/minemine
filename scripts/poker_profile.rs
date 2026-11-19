pub fn configure() {
    println!("cargo:rustc-check-cfg=cfg(poker_dev_profile)");
    println!("cargo:rerun-if-changed=../scripts/poker_profile.rs");
    if std::env::var("PROFILE").as_deref() == Ok("debug") {
        println!("cargo:rustc-cfg=poker_dev_profile");
    }
}
