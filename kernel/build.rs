fn main() {
    // Der Kernel wird mit unserem eigenen Linker-Skript gelinkt, damit er im
    // oberen Adressbereich liegt und Limine die Requests findet. Jede
    // Architektur hat ihr eigenes Skript (linker-<arch>.ld).
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    println!("cargo:rustc-link-arg=-T{dir}/linker-{arch}.ld");
    println!("cargo:rerun-if-changed=linker-{arch}.ld");

    // Der Commit, aus dem der Kernel gebaut wurde, für `version` und das
    // Boot-Banner. So sieht man in jedem Fehlerbericht, welcher Stand lief.
    let commit = std::process::Command::new("git")
        .args(["rev-parse", "--short=7", "HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=LEMOS_COMMIT={commit}");
    // logs/HEAD ändert sich bei jedem Commit und Checkout.
    println!("cargo:rerun-if-changed={dir}/../.git/logs/HEAD");
}
