fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=app.ico");
    println!("cargo:rerun-if-changed=app.manifest");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let obj = out.join("app_res.o");
    let status = std::process::Command::new("windres")
        .arg("app.rc")
        .arg("-O")
        .arg("coff")
        .arg("-o")
        .arg(&obj)
        .status();
    match status {
        Ok(s) if s.success() && obj.exists() => {
            println!("cargo:rustc-link-arg={}", obj.display());
        }
        _ => {
            // 没有 windres 也能编译，只是 exe 不带图标 / 清单
            println!("cargo:warning=windres not found, skip icon/manifest resource");
        }
    }
}
