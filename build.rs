// Embeds the Linux build (if build.sh produced one) so a single macOS binary can
// install itself on remote hosts with `orcha deploy`.
fn main() {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("linux.bin");
    println!("cargo:rerun-if-env-changed=ORCHA_LINUX_BIN");
    match std::env::var("ORCHA_LINUX_BIN") {
        Ok(p) if std::path::Path::new(&p).exists() => {
            println!("cargo:rerun-if-changed={}", p);
            std::fs::copy(&p, &out).unwrap();
        }
        _ => std::fs::write(&out, b"").unwrap(),
    }
}
