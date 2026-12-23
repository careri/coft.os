//! Link the kernel with our own linker script instead of LLD's default layout.

use std::env;
use std::path::PathBuf;

fn main() {
    let dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let script = dir.join("linker.ld");
    println!("cargo:rustc-link-arg-bins=-T{}", script.display());
    // Fail the link if a section is not named in linker.ld, instead of letting the linker place it
    // somewhere (possibly outside __kernel_start..__kernel_end).
    println!("cargo:rustc-link-arg-bins=--orphan-handling=error");
    println!("cargo:rerun-if-changed={}", script.display());
}
