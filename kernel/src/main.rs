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

mod boot;
mod console;
mod exceptions;
mod gdt;
mod idt;
mod port;
mod rtc;
mod serial;
mod sync;
#[cfg(test)]
mod testing;
mod tss;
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
    serial_println!("IDT loaded: exceptions 0-31, TSS {:#04x}, double-fault task {:#04x}",
                    gdt::MAIN_TSS, gdt::DOUBLE_FAULT_TSS);

    #[cfg(test)]
    test_main(); // runs every #[test_case], then exits QEMU

    if magic != boot::BOOTLOADER_MAGIC {
        panic!("not started by a Multiboot loader: EAX = {magic:#010x}, expected {:#010x}", boot::BOOTLOADER_MAGIC);
    }

    println!("Hello from kmain");
    println!("Multiboot info at {multiboot_info:#010x}");
    match rtc::read() {
        Some(now) => println!("Time (RTC, UTC): {now}"),
        None => println!("Time: RTC not ready"),
    }
    serial_println!("(this line goes to COM1 only)");

    halt_forever()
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
