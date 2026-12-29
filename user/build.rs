//! Link every user program with `linker.ld`: from 0x00400000, where the kernel's ELF loader puts
//! user programs.

use std::env;
use std::path::PathBuf;

fn main() {
    let dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let script = dir.join("linker.ld");
    println!("cargo:rustc-link-arg-bins=-T{}", script.display());
    // No DWARF (it is mostly `core`'s, ~700 KB a program); the symbols stay. The programs are
    // Multiboot modules, which QEMU puts in the low 4 MiB that `paging::init` needs.
    println!("cargo:rustc-link-arg-bins=--strip-debug");
    println!("cargo:rerun-if-changed={}", script.display());
}
