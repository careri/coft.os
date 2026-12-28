//! CPU exceptions (step 6): the entry stubs, the frame, and the Rust handler.
//!
//! On an exception the CPU pushes EFLAGS, CS and EIP, and for some vectors an error code, then
//! jumps to the gate's handler. One small assembly stub per vector makes the stack look the same
//! for all of them (it pushes a 0 where the CPU pushed no error code, then the vector number), and
//! jumps to a common stub. That one saves the registers, loads the kernel data segments, and calls
//! [`exception_handler`] with a pointer to the [`Frame`] it built on the stack:
//!
//! ```text
//!  higher addresses
//!  EFLAGS, CS, EIP          pushed by the CPU
//!  error code               by the CPU (8, 10–14, 17) or 0 by the stub
//!  vector                   by the stub
//!  EAX ECX EDX EBX ESP EBP ESI EDI   pusha
//!  DS, ES                   push ds, push es      <- ESP = &Frame
//! ```
//!
//! The double fault (8) does not come here: its gate is a task gate (see `tss.rs`), and the task
//! runs [`double_fault_task`].

use core::arch::{asm, global_asm};
use core::fmt;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::{console, serial_println};

#[cfg(test)]
pub const DIVIDE_ERROR: u8 = 0;
pub const BREAKPOINT: u8 = 3;
pub const DOUBLE_FAULT: u8 = 8;
pub const PAGE_FAULT: u8 = 14;

/// Short name and description of each exception vector.
const NAMES: [(&str, &str); 32] = [
    ("#DE", "divide error"),
    ("#DB", "debug"),
    ("NMI", "non-maskable interrupt"),
    ("#BP", "breakpoint"),
    ("#OF", "overflow"),
    ("#BR", "bound range exceeded"),
    ("#UD", "invalid opcode"),
    ("#NM", "device not available"),
    ("#DF", "double fault"),
    ("", "coprocessor segment overrun"),
    ("#TS", "invalid TSS"),
    ("#NP", "segment not present"),
    ("#SS", "stack-segment fault"),
    ("#GP", "general protection"),
    ("#PF", "page fault"),
    ("", "reserved"),
    ("#MF", "x87 floating-point error"),
    ("#AC", "alignment check"),
    ("#MC", "machine check"),
    ("#XM", "SIMD floating-point"),
    ("#VE", "virtualization"),
    ("", "reserved"), ("", "reserved"), ("", "reserved"), ("", "reserved"), ("", "reserved"),
    ("", "reserved"), ("", "reserved"), ("", "reserved"), ("", "reserved"), ("", "reserved"),
    ("", "reserved"),
];

/// One stub per vector. The second column pushes the 0 error code where the CPU pushes none: on
/// a 486 the CPU pushes one for 8, 10–14 and 17 (later CPUs add 21, 29 and 30). Vector 8 has a
/// stub too, unused: its gate is a task gate.
macro_rules! stubs {
    ($($vector:literal $push_zero:literal),* $(,)?) => {
        global_asm!(
            ".section .text.exception_stubs, \"ax\"",
            $(
                concat!(".global exception_stub_", $vector),
                concat!(".type exception_stub_", $vector, ", @function"),
                concat!("exception_stub_", $vector, ":"),
                $push_zero,
                concat!("    push ", $vector),
                "    jmp exception_common",
                concat!(".size exception_stub_", $vector, ", . - exception_stub_", $vector),
            )*
            // The addresses of the stubs, in vector order, for the IDT.
            ".section .rodata.exception_stubs, \"a\"",
            ".balign 4",
            ".global exception_stub_table",
            "exception_stub_table:",
            $( concat!("    .long exception_stub_", $vector), )*
        );
    };
}

stubs!(
    0 "    push 0", 1 "    push 0", 2 "    push 0", 3 "    push 0", 4 "    push 0", 5 "    push 0",
    6 "    push 0", 7 "    push 0", 8 "", 9 "    push 0", 10 "", 11 "", 12 "", 13 "", 14 "",
    15 "    push 0", 16 "    push 0", 17 "", 18 "    push 0", 19 "    push 0", 20 "    push 0",
    21 "    push 0", 22 "    push 0", 23 "    push 0", 24 "    push 0", 25 "    push 0",
    26 "    push 0", 27 "    push 0", 28 "    push 0", 29 "    push 0", 30 "    push 0",
    31 "    push 0",
);

// In AT&T syntax (`options(att_syntax)`): LLVM's Intel syntax turns `push ds` into the 16-bit
// `pushw`, which would shift the whole frame by 4 bytes; AT&T can say `pushl`.
global_asm!(
    ".section .text.exception_common, \"ax\"",
    ".global exception_common",
    ".type exception_common, @function",
    "exception_common:",
    "    pusha",
    "    pushl %ds",
    "    pushl %es",
    "    movl ${data}, %eax",   // EAX is saved: load the kernel's data segments
    "    movl %eax, %ds",
    "    movl %eax, %es",
    "    cld",                   // Rust expects DF = 0; `iret` restores the interrupted EFLAGS
    "    pushl %esp",            // the argument: &mut Frame
    "    call {handler}",
    "    addl $4, %esp",
    "    popl %es",
    "    popl %ds",
    "    popa",
    "    addl $8, %esp",         // drop the vector and the error code
    "    iret",
    ".size exception_common, . - exception_common",
    data = const crate::gdt::KERNEL_DATA,
    handler = sym exception_handler,
    options(att_syntax),
);

unsafe extern "C" {
    static exception_stub_table: [u32; 32];
}

/// The address of each vector's stub, for the IDT.
pub fn stubs() -> [u32; 32] {
    // SAFETY: a table of 32 addresses in .rodata, written by the assembler.
    unsafe { exception_stub_table }
}

/// The stack as the stubs leave it (see the module docs). `push ds` and `push es` store 16 bits;
/// the upper half of each slot is undefined.
#[repr(C)]
pub struct Frame {
    pub es: u16,
    _es_high: u16,
    pub ds: u16,
    _ds_high: u16,
    pub edi: u32,
    pub esi: u32,
    pub ebp: u32,
    /// ESP as `pusha` saw it. The ESP of the interrupted code (ring 0) is this + 20: the vector
    /// and error code (8) and EIP, CS, EFLAGS (12).
    pub pusha_esp: u32,
    pub ebx: u32,
    pub edx: u32,
    pub ecx: u32,
    pub eax: u32,
    pub vector: u32,
    pub error_code: u32,
    pub eip: u32,
    pub cs: u32,
    pub eflags: u32,
}

impl Frame {
    /// The interrupted code's ESP (an exception in ring 0 pushes no SS:ESP).
    pub fn esp(&self) -> u32 {
        self.pusha_esp + 20
    }
}

impl fmt::Display for Frame {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        writeln!(f, "EIP {:#010x}  CS {:#06x}  EFLAGS {:#010x}  ESP {:#010x}",
                 self.eip, self.cs & 0xFFFF, self.eflags, self.esp())?;
        writeln!(f, "EAX {:#010x}  EBX {:#010x}  ECX {:#010x}  EDX {:#010x}",
                 self.eax, self.ebx, self.ecx, self.edx)?;
        write!(f, "ESI {:#010x}  EDI {:#010x}  EBP {:#010x}  DS {:#06x}  ES {:#06x}",
               self.esi, self.edi, self.ebp, self.ds, self.es)
    }
}

/// The name of a vector, e.g. "#GP general protection (13)".
pub struct Name(pub u32);

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match NAMES.get(self.0 as usize) {
            Some((short, long)) if !short.is_empty() => write!(f, "{short} {long} ({})", self.0),
            Some((_, long)) => write!(f, "{long} ({})", self.0),
            None => write!(f, "vector {}", self.0),
        }
    }
}

/// How many exception handlers are running: more than one means the handler or the panic path
/// faulted. Then the frame is not formatted again (that could fault again, without end).
static DEPTH: AtomicU32 = AtomicU32::new(0);
/// `int3` executions so far.
pub static BREAKPOINTS: AtomicU32 = AtomicU32::new(0);

/// Called by `exception_common` for every exception except the double fault.
extern "C" fn exception_handler(frame: &mut Frame) {
    if DEPTH.fetch_add(1, Ordering::Relaxed) > 0 {
        console::panic_print(format_args!(
            "\nNESTED EXCEPTION {} at EIP {:#010x}: halting\n", frame.vector, frame.eip));
        crate::halt_forever();
    }

    #[cfg(test)]
    if expected::take(frame.vector, &mut frame.eip, frame.error_code) {
        DEPTH.fetch_sub(1, Ordering::Relaxed);
        return;
    }

    match frame.vector as u8 {
        BREAKPOINT => {
            // EIP is already past the 1-byte `int3`: returning goes on with the next instruction.
            BREAKPOINTS.fetch_add(1, Ordering::Relaxed);
            serial_println!("breakpoint at {:#010x}", frame.eip - 1);
        }
        PAGE_FAULT => {
            let address: u32;
            // SAFETY: reading CR2, the address the page fault was about.
            unsafe { asm!("mov {}, cr2", out(reg) address, options(nomem, nostack, preserves_flags)) };
            panic!("CPU exception {}, error code {:#x}, address {address:#010x}\n{frame}",
                   Name(frame.vector), frame.error_code);
        }
        // Returning would run the faulting instruction again, and fault again.
        _ => panic!("CPU exception {}, error code {:#x}\n{frame}", Name(frame.vector), frame.error_code),
    }
    DEPTH.fetch_sub(1, Ordering::Relaxed);
}

/// The double-fault task (called from `double_fault_entry` in `tss.rs`, on its own stack). The
/// CPU saved the state of the interrupted code in the main TSS.
pub extern "C" fn double_fault_task() {
    // SAFETY: the main task is suspended while this task runs: nothing else touches its TSS.
    let main = unsafe { &mut *crate::tss::MAIN.get() };

    #[cfg(test)]
    if expected::take(DOUBLE_FAULT as u32, &mut main.eip, 0) {
        return; // `iretd` in the entry switches back to the main task, at the new EIP
    }

    panic!("CPU exception {} at EIP {:#010x}, ESP {:#010x}: the CPU could not deliver an \
            exception (a fault while delivering one)", Name(DOUBLE_FAULT as u32), main.eip, main.esp);
}

/// Test support: let one exception through without a panic, and go on after the faulting
/// instruction.
#[cfg(test)]
pub mod expected {
    use core::sync::atomic::{AtomicU32, Ordering};

    /// The vector + 1 that is expected (0: none), the faulting instruction's length, and what
    /// happened.
    static VECTOR: AtomicU32 = AtomicU32::new(0);
    static LENGTH: AtomicU32 = AtomicU32::new(0);
    pub static CAUGHT: AtomicU32 = AtomicU32::new(0);
    pub static ERROR_CODE: AtomicU32 = AtomicU32::new(0);

    /// The next exception `vector` is counted, and execution resumes `length` bytes after the
    /// faulting instruction's start.
    pub fn expect(vector: u8, length: u32) {
        LENGTH.store(length, Ordering::Relaxed);
        VECTOR.store(vector as u32 + 1, Ordering::Relaxed);
    }

    pub(super) fn take(vector: u32, eip: &mut u32, error_code: u32) -> bool {
        if VECTOR.load(Ordering::Relaxed) != vector + 1 {
            return false;
        }
        VECTOR.store(0, Ordering::Relaxed);
        *eip += LENGTH.load(Ordering::Relaxed);
        ERROR_CODE.store(error_code, Ordering::Relaxed);
        CAUGHT.fetch_add(1, Ordering::Relaxed);
        true
    }
}

#[cfg(test)]
mod tests {
    use core::sync::atomic::Ordering;

    use super::expected::{expect, CAUGHT, ERROR_CODE};
    use super::*;
    use crate::{gdt, idt};

    /// Run `fault` (which must fault exactly once) and return how many exceptions were caught.
    fn caught(fault: impl Fn()) -> u32 {
        let before = CAUGHT.load(Ordering::Relaxed);
        fault();
        CAUGHT.load(Ordering::Relaxed) - before
    }

    fn divide_by_zero() {
        // SAFETY: `div ecx` with ECX = 0 raises #DE; the test's `expect` skips its 2 bytes.
        unsafe {
            asm!("xor edx, edx", "mov eax, 1", "xor ecx, ecx", "div ecx",
                 out("eax") _, out("ecx") _, out("edx") _, options(nomem, nostack));
        }
    }

    #[test_case]
    fn breakpoint_is_logged_and_goes_on() {
        let before = BREAKPOINTS.load(Ordering::Relaxed);
        // SAFETY: `int3` raises #BP; the handler returns to the next instruction.
        unsafe { asm!("int3", options(nomem, nostack)) };
        assert_eq!(BREAKPOINTS.load(Ordering::Relaxed), before + 1);
    }

    #[test_case]
    fn divide_error_is_caught() {
        expect(DIVIDE_ERROR, 2);
        assert_eq!(caught(divide_by_zero), 1);
    }

    #[test_case]
    fn invalid_opcode_is_caught() {
        expect(6, 2);
        // SAFETY: `ud2` is invalid on every x86 (the 486 too); `expect` skips its 2 bytes.
        assert_eq!(caught(|| unsafe { asm!("ud2", options(nomem, nostack)) }), 1);
    }

    #[test_case]
    fn general_protection_is_caught_with_the_selector() {
        expect(13, 2);
        // 0x38: index 7, beyond the GDT's limit (55). `mov ds, eax` is 2 bytes (8E D8; the
        // 16-bit form `mov ds, ax` gets a 0x66 prefix: 3).
        // SAFETY: the load faults before DS changes; `expect` skips it.
        let count = caught(|| unsafe {
            asm!("mov ds, {0:e}", in(reg) 0x38u32, options(nomem, nostack, preserves_flags));
        });
        assert_eq!((count, ERROR_CODE.load(Ordering::Relaxed)), (1, 0x38));
        assert_eq!(gdt::current().ds, gdt::KERNEL_DATA);
    }

    #[test_case]
    fn double_fault_is_caught_twice() {
        // #DE with its gate not present raises #NP while delivering it: two contributory
        // exceptions in a row are a double fault. Twice, so a second double fault is shown to
        // start the task from the top again.
        for _ in 0..2 {
            idt::set_present(DIVIDE_ERROR as usize, false);
            expect(DOUBLE_FAULT, 2);
            let count = caught(divide_by_zero);
            idt::set_present(DIVIDE_ERROR as usize, true);
            assert_eq!(count, 1);
        }
    }

    #[test_case]
    fn names() {
        use core::fmt::Write;
        let mut text = crate::testing::Text::new();
        write!(text, "{}|{}|{}", Name(13), Name(9), Name(40)).unwrap();
        assert_eq!(text.as_str(), "#GP general protection (13)|coprocessor segment overrun (9)|vector 40");
    }
}
