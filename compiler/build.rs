fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // Each standalone program starts with a copy of this ELF executable.
    println!("cargo::rustc-link-arg-bin=osso=-Wl,-z,pack-relative-relocs");
}
