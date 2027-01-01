//! `sh`: the shell (steps 14, 16). Prints the prompt `$ `, reads a line from the keyboard, and runs
//! it: the built-ins `cd [DIR]`, `exit [CODE]`, `help` and `pwd`, or else a program from the disk
//! (`exec`, then `wait`). A program started from the shell gets its current directory.
//! After a program it prints `[CODE]` when the code is not 0, and nothing after a kill (the kernel
//! prints that). Ctrl+C at the prompt gives `^C` and a new prompt: the shell asks for Ctrl+C as a
//! byte (`interrupt_mode`), so only the program it waits for is ended. See `docs/user/shell.md`.

#![no_std]
#![no_main]

use user::{print, Status, EINTR, ENOENT, ENOEXEC, ENOTDIR, STDIN, STDOUT};

user::entry!(main);

/// The longest line; more is dropped (as the kernel's command line).
const LINE_MAX: usize = 127;
const CTRL_C: u8 = 0x03;
const BACKSPACE: u8 = 0x08;

/// The line being typed. In `.bss`, not on the stack: the user stack is one page, and a debug build
/// keeps every local of every inlined call in its frame.
static mut LINE: [u8; LINE_MAX] = [0; LINE_MAX];

fn main(_args: &str) -> i32 {
    user::interrupt_mode(user::MODE_BYTE);
    // SAFETY: the only reference to LINE; a program has one thread.
    let line = unsafe { &mut *(&raw mut LINE) };
    loop {
        print("$ ");
        let length = match read_line(line) {
            Ok(Some(length)) => length,
            Ok(None) => {
                print("^C\n");
                continue;
            }
            Err(error) => return error,
        };
        // Only printable ASCII is kept, so the line is always UTF-8.
        let text = core::str::from_utf8(&line[..length]).unwrap_or("").trim_matches(' ');
        if text.is_empty() {
            continue;
        }
        if let Some(code) = run(text) {
            return code;
        }
    }
}

/// Read keys until Enter, echoing them: `Ok(Some(length))`. Ctrl+C: `Ok(None)`. Backspace removes
/// the last byte; other control bytes are ignored.
fn read_line(line: &mut [u8]) -> Result<Option<usize>, i32> {
    let mut length = 0;
    loop {
        let mut byte = [0u8];
        match user::read(STDIN, &mut byte) {
            1 => {}
            error if error == -EINTR => return Ok(None), // not expected in MODE_BYTE
            error if error < 0 => return Err(error),
            _ => continue,
        }
        match byte[0] {
            b'\n' => {
                print("\n");
                return Ok(Some(length));
            }
            CTRL_C => return Ok(None),
            BACKSPACE if length > 0 => {
                length -= 1;
                print("\x08 \x08");
            }
            byte @ 0x20..=0x7E if length < line.len() => {
                line[length] = byte;
                length += 1;
                user::write(STDOUT, &[byte]);
            }
            _ => {}
        }
    }
}

/// Run one line. `Some(code)`: the shell ends with it (`exit`).
fn run(line: &str) -> Option<i32> {
    let name = line.split(' ').next().unwrap_or("");
    let args = user::arguments(line);
    match name {
        "exit" => {
            if args.is_empty() {
                return Some(0);
            }
            match args.parse::<i32>() {
                Ok(code) => return Some(code),
                Err(_) => {
                    print("sh: exit: not a number\n");
                    return None;
                }
            }
        }
        "help" => {
            help();
            return None;
        }
        "cd" => {
            cd(if args.is_empty() { "/" } else { args });
            return None;
        }
        "pwd" => {
            pwd();
            return None;
        }
        _ => {}
    }
    let pid = user::exec(line);
    if pid < 0 {
        print("sh: ");
        print(name);
        match -pid {
            ENOENT | ENOTDIR => print(": not found\n"),
            ENOEXEC => print(": not a program\n"),
            _ => {
                print(": error ");
                user::print_number(pid);
                print("\n")
            }
        };
        return None;
    }
    match user::wait(pid as u32) {
        Ok(Status::Exited(0) | Status::Killed(_)) => {}
        Ok(Status::Exited(code)) => {
            print("[");
            user::print_number(code);
            print("]\n");
        }
        // Only −EINTR could come here, and a kill request ends the shell before it prints: not
        // reachable in practice, kept so an error is never silent.
        Err(error) => {
            print("sh: wait: error ");
            user::print_number(error);
            print("\n");
        }
    }
    None
}

/// `getdents` records for `help`, and the `pwd` text: in `.bss`, not on the one-page user stack.
static mut BUFFER: [u8; 1024] = [0; 1024];

fn buffer() -> &'static mut [u8; 1024] {
    // SAFETY: one user at a time (`help` or `pwd`, each done before the next line); one thread.
    unsafe { &mut *(&raw mut BUFFER) }
}

/// The built-ins, then the programs in `/bin` (`getdents`).
fn help() {
    print("built-ins: cd [DIR], exit [CODE], help, pwd\nprograms:");
    let fd = user::open("/bin", user::O_DIRECTORY);
    if fd >= 0 {
        let buffer = buffer();
        while let length @ 1.. = user::getdents(fd as u32, buffer) {
            for entry in user::Dirents::new(&buffer[..length as usize]).filter(|entry| !entry.is_dot()) {
                print(" ");
                user::write(STDOUT, entry.name);
            }
        }
        user::close(fd as u32);
    }
    print("\n");
}

/// `cd DIR`: `chdir`, with a line if it fails.
fn cd(dir: &str) {
    let error = user::chdir(dir);
    if error == 0 {
        return;
    }
    print("sh: cd: ");
    print(dir);
    match -error {
        ENOENT => print(": not found\n"),
        ENOTDIR => print(": not a directory\n"),
        _ => {
            print(": error ");
            user::print_number(error);
            print("\n")
        }
    };
}

/// `pwd`: the current directory (`getcwd`).
fn pwd() {
    let buffer = buffer();
    let length = user::getcwd(&mut buffer[..user::PATH_MAX]);
    if length < 0 {
        print("sh: pwd: error ");
        user::print_number(length);
        print("\n");
        return;
    }
    user::write(STDOUT, &buffer[..length as usize]);
    print("\n");
}
