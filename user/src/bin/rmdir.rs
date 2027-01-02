//! `rmdir PATH…`: Remove each empty directory (not a process's cwd), paths from the cwd if relative. Exits 0, or the
//! last negative error (a line `rmdir: PATH: error N` for each path that fails).

#![no_std]
#![no_main]

user::entry!(main);

fn main(args: &str) -> i32 {
    if args.is_empty() {
        user::print("usage: rmdir PATH...\n");
        return 1;
    }
    let mut code = 0;
    for path in args.split(' ').filter(|word| !word.is_empty()) {
        let result = user::rmdir(path);
        if result < 0 {
            user::print_error("rmdir", path, result);
            code = result;
        }
    }
    code
}
