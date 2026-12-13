fn main() {
    // Der Kernel wird mit unserem eigenen Linker-Skript gelinkt, damit er im
    // oberen Adressbereich liegt und Limine die Requests findet. Jede
    // Architektur hat ihr eigenes Skript (linker-<arch>.ld).
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    println!("cargo:rustc-link-arg=-T{dir}/linker-{arch}.ld");
    println!("cargo:rerun-if-changed=linker-{arch}.ld");
}
