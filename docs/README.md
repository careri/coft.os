# Docs

How the pieces of this OS work. One subfolder per area. [steps.md](steps.md) lists the steps the
OS is built in; docs and code comments refer to them as "step N".

| Folder | Covers |
|--------|--------|
| [steps.md](steps.md) | The build steps, their state, and the decisions that shape the code |
| [toolchain/](toolchain/README.md) | Compiling for a bare-metal 486 and booting it in QEMU (step 0) |
| [kernel/](kernel/README.md) | The kernel binary: freestanding Rust, memory layout, boot (step 1 on) |
| [user/](user/README.md) | The user programs: the `user` crate, its syscall library and linker script (step 12), the shell (step 14), the file programs (step 17) |
| [viz/](viz/README.md) | The boot visualiser: what runs before and inside the kernel, from the ELF and from QEMU |
