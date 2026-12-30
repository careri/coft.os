//! `parent [NAME [ARGS]]`: starts NAME (default `hello`) as a child with `exec`, waits for it, and
//! exits with 100 + its exit code, or 200 + the exception number if it was killed (200: Ctrl+C).
//! `parent nowait NAME …` exits 0 at once instead, leaving the child to end on its own. First it
//! checks that `wait` refuses a pid that is not its child (`-ECHILD`), else it exits 1.

#![no_std]
#![no_main]

user::entry!(main);

fn main(args: &str) -> i32 {
    if user::wait(0) != Err(-user::ECHILD) {
        return 1;
    }
    let (no_wait, line) = match args.strip_prefix("nowait") {
        Some(rest) => (true, rest.trim_start()),
        None => (false, args),
    };
    let line = if line.is_empty() { "hello" } else { line };
    let pid = user::exec(line);
    if pid < 0 {
        return pid;
    }
    if no_wait {
        return 0;
    }
    match user::wait(pid as u32) {
        Ok(user::Status::Exited(code)) => 100 + code,
        Ok(user::Status::Killed(vector)) => 200 + vector as i32,
        Err(error) => error,
    }
}
