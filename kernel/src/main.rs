//! The kernel binary.
//!
//! There is no OS underneath and no C runtime, so there is no `main`. A Multiboot loader jumps to
//! `_start` in [`boot`], which sets up a stack and calls [`kmain`].

#![no_std]
#![no_main]
// `cargo test`: our own test harness, run inside QEMU (step 4, `testing`).
#![cfg_attr(test, feature(custom_test_frameworks))]
#![cfg_attr(test, test_runner(crate::testing::run))]
#![cfg_attr(test, reexport_test_harness_main = "test_main")]

// `Box`, `Vec`, `String` (step 10): the global allocator is in `heap`.
extern crate alloc;

mod ata;
mod boot;
mod command_line;
mod console;
mod elf;
mod ext2;
mod frames;
mod heap;
mod interrupts;
mod irq;
mod keyboard;
mod multiboot;
mod paging;
mod path;
mod pic;
mod pit;
mod gdt;
mod idt;
mod input;
mod port;
mod power;
mod process;
mod ring;
mod rtc;
mod serial;
mod sync;
mod syscall;
mod tasks;
mod terminal;
#[cfg(test)]
mod testing;
mod tss;
mod user;
mod view;
mod vga;

use core::arch::asm;
use core::panic::PanicInfo;

/// The first Rust code to run, called by `_start` in [`boot`].
///
/// `magic` is the value the bootloader left in EAX, and `multiboot_info` the physical address of
/// the Multiboot information structure (EBX).
pub extern "C" fn kmain(magic: u32, multiboot_info: u32) -> ! {
    serial::init();
    vga::init();
    gdt::init();
    let segments = gdt::current();
    serial_println!("GDT loaded: CS={:#04x} DS={:#04x}", segments.cs, segments.ds);
    idt::init();
    serial_println!("IDT loaded: exceptions 0-31, IRQs 32-47, TSS {:#04x}, double-fault task {:#04x}",
                    gdt::MAIN_TSS, gdt::DOUBLE_FAULT_TSS);
    pic::init();
    pit::init();
    keyboard::init(); // after pic::init, before `sti`: see keyboard::init
    serial::enable_receive(); // the same, for COM1

    if magic != boot::BOOTLOADER_MAGIC {
        panic!("not started by a Multiboot loader: EAX = {magic:#010x}, expected {:#010x}", boot::BOOTLOADER_MAGIC);
    }
    // SAFETY: the magic proves EBX is the loader's MBI, read through the boot mapping. Before the
    // tests, so they see the real allocator and the kernel's own page directory.
    unsafe { frames::init(multiboot_info) };
    let direct_end = paging::init(); // the low identity mapping is gone from here on
    heap::init();
    tasks::init(); // kmain becomes task 0
    rtc::remember_boot_time(); // for inode times (step 17): `rtc::now` needs no ports
    ext2::init(); // the disk and its file system: programs and data (steps 13, 13f, 15)

    #[cfg(test)]
    test_main(); // runs every #[test_case], then exits QEMU

    println!("Hello from kmain");
    println!("Multiboot info at {multiboot_info:#010x}");
    match rtc::read() {
        Some(now) => println!("Time (RTC, UTC): {now}"),
        None => println!("Time: RTC not ready"),
    }
    // After the rows `test_output.py` reads (0-2).
    let _ = frames::summary(&mut console::Console);
    println!("paging: kernel page directory at {:#010x}, {} MiB mapped at {:#010x}",
             paging::cr3(), direct_end >> 20, paging::KERNEL_BASE);
    let _ = heap::summary(&mut console::Console);
    let _ = ext2::summary(&mut console::Console);
    serial_println!("(this line goes to COM1 only)");

    boot_done();
    // SAFETY: the IDT has gates for every IRQ the PIC lets through (0, 1, 2 for the cascade, 4).
    unsafe { asm!("sti", options(nomem, nostack)) };
    serial_println!("interrupts on: PIT {} Hz, keyboard", pit::HZ);
    idle()
}

/// The boot is complete; interrupts are still off. Tools stop here (`test_boot.py`,
/// `test_output.py`, the visualiser's `record.py`): with IF = 0 no timer interrupt changes the
/// state they read, and a recording is the same each time.
#[inline(never)]
fn boot_done() {
    core::hint::black_box(());
}

/// What the kernel does once booted: sleep until an interrupt, then show the uptime on the status
/// row once a second and run the command line on keys from the keyboard and COM1. While a program
/// started by `run` is in the foreground, the keys go to it instead (`terminal`, step 13), and
/// the prompt comes back when it ends. All printing happens here, never in an interrupt handler
/// (they take no locks).
fn idle() -> ! {
    let mut keyboard = keyboard::Decoder::new();
    let mut serial = input::SerialDecoder::new();
    let mut command_line = command_line::CommandLine::new();
    let mut shown = u32::MAX;
    command_line.prompt();
    loop {
        // SAFETY: `cli` then a check, then `sti; hlt` back to back. An interrupt is held until the
        // instruction after `sti` has run, so one arriving after the check still wakes the `hlt`.
        unsafe { asm!("cli", options(nomem, nostack)) };
        let tick = pit::TICKS.load(core::sync::atomic::Ordering::Relaxed);
        let second = tick / pit::HZ;
        let scancode = keyboard::pop();
        let byte = serial::pop();
        // A key held back by the serial decoder: a lone ESC once it has timed out. Each tick wakes
        // the `hlt`, so the timeout needs no timer of its own.
        let held = serial.poll(tick);
        if scancode.is_none() && byte.is_none() && held.is_none() && second == shown && !command_line.prompt_due() {
            if tasks::others_ready() {
                // Other tasks have work: give them the CPU instead of sleeping (step 11).
                unsafe { asm!("sti", options(nomem, nostack)) };
                tasks::yield_now();
            } else {
                unsafe { asm!("sti", "hlt", options(nomem, nostack)) };
            }
            continue;
        }
        unsafe { asm!("sti", options(nomem, nostack)) };

        if second != shown {
            shown = second;
            vga::status(format_args!(" uptime {second} s "));
        }
        if command_line.prompt_due() {
            command_line.prompt(); // the foreground program has ended
        }
        let keys = [scancode.and_then(|code| keyboard.feed(code)), held, byte.and_then(|byte| serial.feed(byte, tick))];
        for key in keys.into_iter().flatten() {
            // Asked again per key: `run` in the command line may just have made a program the
            // foreground one.
            if key == input::Key::Control(b't') {
                // The process view, whoever has the keys: never a byte for a program.
                if terminal::foreground().is_some() {
                    println!("^T");
                    let _ = view::report(&mut console::Console);
                } else {
                    command_line.show_tasks();
                }
            } else if let Some(pid) = terminal::foreground() {
                if key == input::Key::Control(b'c') {
                    process::interrupt(pid); // the program, or the child it waits for, ends
                } else {
                    terminal::push(key);
                }
            } else {
                command_line.key(key);
            }
        }
    }
}

/// Called on `panic!`: report where and why on screen and COM1, then stop the CPU with interrupts
/// off so no handler runs after the panic. There is no unwinding (`panic = abort`).
#[cfg(not(test))]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    // SAFETY: `cli` only clears the interrupt flag; we never return to code that expects it set.
    unsafe { asm!("cli", options(nomem, nostack)) };
    console::panic_print(format_args!("\nKERNEL PANIC: {info}\n"));
    halt_forever()
}

/// The panic handler of a test build: report the failed test and exit QEMU.
#[cfg(test)]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    testing::panic(info)
}

/// Stop the CPU. `hlt` waits for the next interrupt; the loop goes back to sleep if one arrives.
fn halt_forever() -> ! {
    loop {
        // SAFETY: `hlt` only pauses the CPU until the next interrupt; it touches no memory.
        unsafe { asm!("hlt", options(nomem, nostack)) };
    }
}
