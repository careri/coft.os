//! The kernel's test harness (step 4), built only with `cargo test`.
//!
//! There is no OS to run tests on, so the tests run inside the kernel itself, booted in QEMU.
//! `#![feature(custom_test_frameworks)]` collects every `#[test_case]` function and hands them to
//! [`run`]; `kmain` calls the generated `test_main()` once the console works.
//!
//! The result leaves QEMU through its `isa-debug-exit` device (`run.py` adds it at port 0xF4):
//! writing *v* there makes QEMU exit with status (*v* << 1) | 1. `run.py` turns 33 into a pass and
//! anything else (a failure, a timeout, a triple fault) into a failure.

use core::panic::PanicInfo;

use crate::port::outb;
use crate::serial_println;

/// I/O port of QEMU's `isa-debug-exit` device (`DEBUG_EXIT_PORT` in `run.py`).
const DEBUG_EXIT: u16 = 0xF4;

/// The values written to [`DEBUG_EXIT`]. Neither gives QEMU status 0 or 1, so a normal QEMU exit
/// or a QEMU error can never look like a pass.
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum ExitCode {
    /// QEMU exits with status 33.
    Success = 0x10,
    /// QEMU exits with status 35.
    Failed = 0x11,
}

/// Stop QEMU with this exit code. If no `isa-debug-exit` device is there, the write does nothing
/// and the kernel halts; `run.py`'s timeout then reports a failure.
pub fn exit_qemu(code: ExitCode) -> ! {
    // SAFETY: port 0xF4 is QEMU's debug-exit device; nothing else in this machine uses it.
    unsafe { outb(DEBUG_EXIT, code as u8) };
    crate::halt_forever()
}

/// A test the harness can run: a function, printed with its full path.
pub trait Testable {
    fn run(&self);
}

impl<T: Fn()> Testable for T {
    fn run(&self) {
        crate::serial_print!("{} ... ", core::any::type_name::<T>());
        self();
        serial_println!("ok");
    }
}

/// Called by the generated `test_main()` with every `#[test_case]`. Output goes to COM1 only,
/// which `run.py` shows in the terminal.
pub fn run(tests: &[&dyn Testable]) {
    serial_println!("running {} tests", tests.len());
    for test in tests {
        test.run();
    }
    serial_println!("test result: ok. {} passed", tests.len());
    exit_qemu(ExitCode::Success);
}

/// The panic handler of a test build: a failed `assert!` ends here. There is no unwinding, so the
/// remaining tests do not run; the test's name is already on the line. The message goes out as in
/// a normal panic (screen and COM1, without waiting for a lock the test may hold).
pub fn panic(info: &PanicInfo) -> ! {
    crate::console::panic_print(format_args!("[failed]\n\n{info}\n"));
    exit_qemu(ExitCode::Failed);
}

/// A fixed-size text buffer, for tests that check formatted output without a heap.
pub struct Text {
    bytes: [u8; 512],
    length: usize,
}

impl Text {
    pub const fn new() -> Self {
        Self { bytes: [0; 512], length: 0 }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.length]).unwrap()
    }
}

impl core::fmt::Write for Text {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let end = self.length + text.len();
        self.bytes.get_mut(self.length..end).ok_or(core::fmt::Error)?.copy_from_slice(text.as_bytes());
        self.length = end;
        Ok(())
    }
}

#[test_case]
fn the_harness_runs() {
    assert_eq!(1 + 1, 2);
}
