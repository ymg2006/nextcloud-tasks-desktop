fn main() {
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // The unoptimized GPUI render tree exceeds the default MSVC main-thread stack.
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo:rustc-link-arg-bin=nextcloud-tasks-desktop=/STACK:8388608");
        }
        println!("cargo:rerun-if-changed=desktop.rc");
        println!("cargo:rerun-if-changed=../../packaging/windows/tasks.ico");
        let version = env!("CARGO_PKG_VERSION");
        let defines = [
            format!("APP_VERSION={},0", version.replace('.', ",")),
            format!("APP_VERSION_STRING=\"{version}\""),
        ];
        embed_resource::compile("desktop.rc", &defines)
            .manifest_required()
            .expect("compile desktop resources");
    }
}
