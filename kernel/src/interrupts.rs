//! Interrupt entry: the stubs, the frame, and the Rust dispatcher. CPU exceptions (vectors 0–31,
//! step 6) are handled here; hardware interrupts (32–47, step 7) go on to `irq::handle`.
//!
//! On an exception or interrupt the CPU pushes EFLAGS, CS and EIP, and for some vectors an error code, then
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
//!  DS, ES, FS, GS           push ds … push gs     <- ESP = &Frame
//! ```
//!
//! From ring 3 (step 12) the CPU first switches to the task's kernel stack (`esp0` in the TSS) and
//! pushes the user SS and ESP above EFLAGS; [`Frame::esp`] reads them then.
//!
//! Vector 0x80 is the syscall: a trap gate ring 3 may use (step 12), with its own stub.
//!
//! The double fault (8) does not come here: its gate is a task gate (see `tss.rs`), and the task
//! runs [`double_fault_task`].

use core::arch::{asm, global_asm};
use core::fmt;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::console;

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
                concat!(".global interrupt_stub_", $vector),
                concat!(".type interrupt_stub_", $vector, ", @function"),
                concat!("interrupt_stub_", $vector, ":"),
                $push_zero,
                concat!("    push ", $vector),
                "    jmp interrupt_common",
                concat!(".size interrupt_stub_", $vector, ", . - interrupt_stub_", $vector),
            )*
            // The addresses of the stubs, in vector order, for the IDT.
            ".section .rodata.exception_stubs, \"a\"",
            ".balign 4",
            ".global interrupt_stub_table",
            "interrupt_stub_table:",
            $( concat!("    .long interrupt_stub_", $vector), )*
        );
    };
}

stubs!(
    // Exceptions.
    0 "    push 0", 1 "    push 0", 2 "    push 0", 3 "    push 0", 4 "    push 0", 5 "    push 0",
    6 "    push 0", 7 "    push 0", 8 "", 9 "    push 0", 10 "", 11 "", 12 "", 13 "", 14 "",
    15 "    push 0", 16 "    push 0", 17 "", 18 "    push 0", 19 "    push 0", 20 "    push 0",
    21 "    push 0", 22 "    push 0", 23 "    push 0", 24 "    push 0", 25 "    push 0",
    26 "    push 0", 27 "    push 0", 28 "    push 0", 29 "    push 0", 30 "    push 0",
    31 "    push 0",
    // Hardware interrupts IRQ0–15 (step 7): the CPU pushes no error code.
    32 "    push 0", 33 "    push 0", 34 "    push 0", 35 "    push 0", 36 "    push 0",
    37 "    push 0", 38 "    push 0", 39 "    push 0", 40 "    push 0", 41 "    push 0",
    42 "    push 0", 43 "    push 0", 44 "    push 0", 45 "    push 0", 46 "    push 0",
    47 "    push 0",
);

/// Stubs for vectors 0–47: the exceptions and the 16 hardware interrupts.
pub const STUBS: usize = 48;
/// The syscall vector (step 12): `int 0x80`, as on Linux.
pub const SYSCALL: u32 = 0x80;
/// Non-maskable interrupt: hardware trouble, never a user program's fault.
const NMI: u32 = 2;

// The syscall's stub: no error code from the CPU, then the vector, as the others.
global_asm!(
    ".section .text.syscall_stub, \"ax\"",
    ".global syscall_stub",
    ".type syscall_stub, @function",
    "syscall_stub:",
    "    push 0",
    "    push 0x80",
    "    jmp interrupt_common",
    ".size syscall_stub, . - syscall_stub",
);

unsafe extern "C" {
    fn syscall_stub();
}

/// The address of the syscall stub, for the IDT.
pub fn syscall_stub_address() -> u32 {
    syscall_stub as unsafe extern "C" fn() as usize as u32
}
/// The first hardware interrupt vector: the PIC delivers IRQ n as vector 32 + n.
pub const IRQ_BASE: u32 = 32;

// In AT&T syntax (`options(att_syntax)`): LLVM's Intel syntax turns `push ds` into the 16-bit
// `pushw`, which would shift the whole frame by 4 bytes; AT&T can say `pushl`.
global_asm!(
    ".section .text.interrupt_common, \"ax\"",
    ".global interrupt_common",
    ".type interrupt_common, @function",
    "interrupt_common:",
    "    pusha",
    "    pushl %ds",
    "    pushl %es",
    "    pushl %fs",             // FS and GS too (step 12): a user program may leave its own there
    "    pushl %gs",
    "    movl ${data}, %eax",   // EAX is saved: load the kernel's data segments
    "    movl %eax, %ds",
    "    movl %eax, %es",
    "    movl %eax, %fs",
    "    movl %eax, %gs",
    "    cld",                   // Rust expects DF = 0; `iret` restores the interrupted EFLAGS
    "    pushl %esp",            // the argument: &mut Frame
    "    call {handler}",
    "    addl $4, %esp",
    "    popl %gs",
    "    popl %fs",
    "    popl %es",
    "    popl %ds",
    "    popa",
    "    addl $8, %esp",         // drop the vector and the error code
    "    iret",
    ".size interrupt_common, . - interrupt_common",
    data = const crate::gdt::KERNEL_DATA,
    handler = sym interrupt_handler,
    options(att_syntax),
);

unsafe extern "C" {
    static interrupt_stub_table: [u32; STUBS];
}

/// The address of each vector's stub, for the IDT.
pub fn stubs() -> [u32; STUBS] {
    // SAFETY: a table of STUBS addresses in .rodata, written by the assembler.
    unsafe { interrupt_stub_table }
}

/// The stack as the stubs leave it (see the module docs). `push ds` … `push gs` store 16 bits;
/// the upper half of each slot is undefined.
#[repr(C)]
pub struct Frame {
    pub gs: u16,
    _gs_high: u16,
    pub fs: u16,
    _fs_high: u16,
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
    /// Whether the interrupted code ran in ring 3 (the RPL of the saved CS).
    pub fn from_user(&self) -> bool {
        self.cs & 3 == 3
    }

    /// The interrupted code's ESP. From ring 0 the CPU pushes no SS:ESP: the ESP before the
    /// interrupt is right above the frame. From ring 3 it pushed the user's ESP and SS after
    /// EFLAGS; those two 32-bit values exist only then (above a ring 0 frame at a stack top nothing may
    /// be mapped), so they are read through a pointer.
    pub fn esp(&self) -> u32 {
        if self.from_user() {
            // SAFETY: a frame from ring 3 has the user ESP right after EFLAGS.
            unsafe { (&raw const self.eflags).add(1).read() }
        } else {
            self.pusha_esp + 20
        }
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

/// The panic message of an unexpected exception: name, error code, CR2 for a page fault, and the
/// registers.
pub struct Report<'a> {
    pub frame: &'a Frame,
    pub cr2: Option<u32>,
}

impl fmt::Display for Report<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "CPU exception {}, error code {:#x}", Name(self.frame.vector), self.frame.error_code)?;
        if let Some(address) = self.cr2 {
            // The page fault's error code: bit 0 present (a protection fault, not a missing page),
            // bit 1 write, bit 2 user mode.
            let code = self.frame.error_code;
            write!(f, ", address {address:#010x} ({}, {}, {})",
                   if code & 2 != 0 { "write" } else { "read" },
                   if code & 1 != 0 { "protection" } else { "not present" },
                   if code & 4 != 0 { "user" } else { "kernel" })?;
        }
        write!(f, "\n{}", self.frame)
    }
}

/// The panic message of a double fault, from the state the CPU saved in the main TSS.
pub struct DoubleFaultReport {
    pub eip: u32,
    pub esp: u32,
}

impl fmt::Display for DoubleFaultReport {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "CPU exception {} at EIP {:#010x}, ESP {:#010x}: the CPU could not deliver an \
                   exception (a fault while delivering one)", Name(DOUBLE_FAULT as u32), self.eip, self.esp)
    }
}

/// The one line printed when the handler is entered while it already runs. No frame: formatting
/// it is what may have faulted.
pub struct NestedReport {
    pub vector: u32,
    pub eip: u32,
}

impl fmt::Display for NestedReport {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "NESTED EXCEPTION {} at EIP {:#010x}: halting", self.vector, self.eip)
    }
}

/// How many exception handlers are running: more than one means the handler or the panic path
/// faulted. Then the frame is not formatted again (that could fault again, without end).
static DEPTH: AtomicU32 = AtomicU32::new(0);
/// `int3` executions so far.
pub static BREAKPOINTS: AtomicU32 = AtomicU32::new(0);

/// Called by `interrupt_common` for every vector except the double fault.
/// On the way back to ring 3, after an IRQ or a syscall: a program whose end Ctrl+C asked for
/// dies here, in its own task, with no kernel lock held (step 13). The timer comes every 10 ms, so
/// a program that never makes a syscall still ends within a tick.
fn end_if_asked(frame: &Frame) {
    if frame.from_user() && crate::tasks::kill_requested() {
        crate::user::kill_by_request();
    }
}

extern "C" fn interrupt_handler(frame: &mut Frame) {
    // Hardware interrupts first: they are not exceptions, and must not count as a nested one (a
    // fault inside an IRQ handler then still gets the full report).
    if (IRQ_BASE..IRQ_BASE + 16).contains(&frame.vector) {
        crate::irq::handle(frame.vector - IRQ_BASE);
        end_if_asked(frame);
        return;
    }
    // A syscall (step 12): through a trap gate, so interrupts are on.
    if frame.vector == SYSCALL {
        crate::syscall::dispatch(frame);
        end_if_asked(frame);
        return;
    }
    // An exception in a user program kills that program, not the kernel. Never returns. NMI is
    // not the program's fault: it takes the ring 0 path below.
    if frame.from_user() && frame.vector != NMI {
        crate::user::kill(frame);
    }
    if DEPTH.fetch_add(1, Ordering::Relaxed) > 0 {
        console::panic_print(format_args!("\n{}\n", NestedReport { vector: frame.vector, eip: frame.eip }));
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
            // No waiting for the COM1 lock: the `int3` may sit inside a print that holds it.
            BREAKPOINTS.fetch_add(1, Ordering::Relaxed);
            if let Some(mut port) = crate::serial::COM1_PORT.try_lock() {
                let _ = fmt::Write::write_fmt(&mut *port, format_args!("breakpoint at {:#010x}\n", frame.eip - 1));
            }
        }
        PAGE_FAULT => {
            let address: u32;
            // SAFETY: reading CR2, the address the page fault was about.
            unsafe { asm!("mov {}, cr2", out(reg) address, options(nomem, nostack, preserves_flags)) };
            panic!("{}", Report { frame, cr2: Some(address) });
        }
        // Returning would run the faulting instruction again, and fault again.
        _ => panic!("{}", Report { frame, cr2: None }),
    }
    DEPTH.fetch_sub(1, Ordering::Relaxed);
}

/// The double-fault task (called from `double_fault_entry` in `tss.rs`, on its own stack). The
/// CPU saved the state of the interrupted code in the main TSS.
pub extern "C" fn double_fault_task() {
    // SAFETY: the main task is suspended while this task runs: nothing else touches its TSS.
    let main = unsafe { &mut *crate::tss::MAIN.get() };

    let report = DoubleFaultReport { eip: main.eip, esp: main.esp };

    #[cfg(test)]
    if expected::take(DOUBLE_FAULT as u32, &mut main.eip, 0) {
        // Format the message here, on this task's own small stack, as the panic would: the test
        // checks the text and how much of the stack it took.
        // SAFETY: the main task (and so every test) is suspended while this task runs.
        let text = unsafe { &mut *expected::DOUBLE_FAULT_TEXT.get() };
        *text = crate::testing::Text::new();
        let _ = fmt::Write::write_fmt(text, format_args!("panicked at {}:\n{report}", core::panic::Location::caller()));
        return; // `iretd` in the entry switches back to the main task, at the new EIP
    }

    panic!("{report}");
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
    /// CR2 at the last caught page fault: the address it was about.
    pub static CR2: AtomicU32 = AtomicU32::new(0);
    /// The double-fault message, formatted by the task itself in a test.
    pub static DOUBLE_FAULT_TEXT: crate::sync::CpuShared<crate::testing::Text> =
        crate::sync::CpuShared::new(crate::testing::Text::new());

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
        if vector == super::PAGE_FAULT as u32 {
            let address: u32;
            // SAFETY: reading CR2 has no side effect.
            unsafe { core::arch::asm!("mov {}, cr2", out(reg) address, options(nomem, nostack, preserves_flags)) };
            CR2.store(address, Ordering::Relaxed);
        }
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

    /// A frame as after `mov ds, eax` with 0x38 at 0x101234.
    fn sample_frame() -> Frame {
        Frame {
            gs: 0x10, _gs_high: 0, fs: 0x10, _fs_high: 0, es: 0x10, _es_high: 0, ds: 0x10, _ds_high: 0, edi: 7, esi: 6, ebp: 5, pusha_esp: 0x11DF00,
            ebx: 4, edx: 3, ecx: 2, eax: 0x38, vector: 13, error_code: 0x38, eip: 0x101234, cs: 8,
            eflags: 0x202,
        }
    }

    fn text(value: impl fmt::Display) -> crate::testing::Text {
        let mut text = crate::testing::Text::new();
        fmt::Write::write_fmt(&mut text, format_args!("{value}")).unwrap();
        text
    }

    #[test_case]
    fn the_exception_message_names_it_and_shows_the_registers() {
        let frame = sample_frame();
        assert_eq!(text(Report { frame: &frame, cr2: None }).as_str(),
            "CPU exception #GP general protection (13), error code 0x38\n\
             EIP 0x00101234  CS 0x0008  EFLAGS 0x00000202  ESP 0x0011df14\n\
             EAX 0x00000038  EBX 0x00000004  ECX 0x00000002  EDX 0x00000003\n\
             ESI 0x00000006  EDI 0x00000007  EBP 0x00000005  DS 0x0010  ES 0x0010");
    }

    #[test_case]
    fn the_page_fault_message_has_the_address() {
        let frame = Frame { vector: 14, error_code: 2, ..sample_frame() };
        let message = text(Report { frame: &frame, cr2: Some(0xC000_0000) });
        assert!(message.as_str().starts_with(
            "CPU exception #PF page fault (14), error code 0x2, address 0xc0000000 (write, not present, kernel)\nEIP 0x00101234"),
            "{}", message.as_str());
    }

    #[test_case]
    fn a_ring_3_frame_has_the_user_esp() {
        // As the CPU leaves it from ring 3: the frame, then the user ESP and SS.
        #[repr(C)]
        struct WithUserStack {
            frame: Frame,
            esp: u32,
            ss: u32,
        }
        let user = WithUserStack { frame: Frame { cs: 0x1B, ..sample_frame() }, esp: 0xBFFF_FFF0, ss: 0x23 };
        assert!(user.frame.from_user());
        assert_eq!(user.frame.esp(), 0xBFFF_FFF0);
        assert!(!sample_frame().from_user());
    }

    #[test_case]
    fn the_nested_line_is_short() {
        assert_eq!(text(NestedReport { vector: 13, eip: 0x101234 }).as_str(),
                   "NESTED EXCEPTION 13 at EIP 0x00101234: halting");
    }

    #[test_case]
    fn the_double_fault_task_formats_its_message_within_its_stack() {
        idt::set_present(DIVIDE_ERROR as usize, false);
        expect(DOUBLE_FAULT, 2);
        let count = caught(divide_by_zero);
        idt::set_present(DIVIDE_ERROR as usize, true);
        assert_eq!(count, 1);
        // SAFETY: the double-fault task is not running now.
        let message = unsafe { &*expected::DOUBLE_FAULT_TEXT.get() };
        assert!(message.as_str().contains("\nCPU exception #DF double fault (8) at EIP 0x"), "{}", message.as_str());
        let used = crate::tss::double_fault_stack_used();
        crate::serial_print!("({used} of {} stack bytes) ", crate::tss::DOUBLE_FAULT_STACK_SIZE);
        assert!(used < crate::tss::DOUBLE_FAULT_STACK_SIZE * 3 / 4, "{used} bytes used");
    }

    #[test_case]
    fn names() {
        use core::fmt::Write;
        let mut text = crate::testing::Text::new();
        write!(text, "{}|{}|{}", Name(13), Name(9), Name(40)).unwrap();
        assert_eq!(text.as_str(), "#GP general protection (13)|coprocessor segment overrun (9)|vector 40");
    }
}
