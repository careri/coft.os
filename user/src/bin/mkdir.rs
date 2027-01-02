//! `mkdir PATH…`: Make each directory (mode 0755, the parent must exist), paths from the cwd if relative. Exits 0, or the
//! last negative error (a line `mkdir: PATH: error N` for each path that fails).

#![no_std]
#![no_main]

user::entry!(main);

fn main(args: &str) -> i32 {
    if args.is_empty() {
        user::print("usage: mkdir PATH...\n");
        return 1;
    }
    let mut code = 0;
    for path in args.split(' ').filter(|word| !word.is_empty()) {
        let result = user::mkdir(path);
        if result < 0 {
            user::print_error("mkdir", path, result);
            code = result;
        }
    }
    code
}
