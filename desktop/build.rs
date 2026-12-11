fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        // ort-sys static CoreML objects reference ___isPlatformVersionAtLeast, which lives in
        // Apple Clang's libclang_rt.osx.a (omitted by rustc's -nodefaultlibs under release LTO).
        println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
        if let Ok(out) = std::process::Command::new("clang")
            .arg("--print-resource-dir")
            .output()
        {
            if out.status.success() {
                let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !dir.is_empty() {
                    println!("cargo:rustc-link-search=native={dir}/lib/darwin");
                    println!("cargo:rustc-link-lib=static=clang_rt.osx");
                }
            }
        }
    }
}
