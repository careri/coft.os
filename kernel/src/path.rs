//! Path text (step 16): the absolute, normalized form of a path taken from a current directory.
//!
//! Lexical: `.` and repeated `/` are dropped, `..` removes the last component, `..` at `/` stays `/`.
//! With no symlinks (ext2's are not followed) this is the same directory a lookup reaches, so
//! `chdir` can keep the text `getcwd` returns. See `docs/kernel/path.md`.

use crate::ext2::PATH_MAX;

/// The result would be over [`PATH_MAX`] bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLong;

/// Write the absolute, normalized text of `path`, taken from the absolute directory `cwd`, to `out`;
/// returns its length. An absolute `path` ignores `cwd`. The text never grows past `PATH_MAX`, not
/// even on the way (`/a/../b` with a long `a` is refused if `/a` is).
pub fn join(cwd: &str, path: &str, out: &mut [u8; PATH_MAX]) -> Result<usize, TooLong> {
    let mut length = 0;
    let start = if path.starts_with('/') { "" } else { cwd };
    for word in start.split('/').chain(path.split('/')) {
        match word {
            "" | "." => {}
            ".." => {
                // Back to the last `/` (0 at the top: `..` of `/` is `/`).
                length = out[..length].iter().rposition(|&byte| byte == b'/').unwrap_or(0);
            }
            word => {
                let end = length + 1 + word.len();
                if end > PATH_MAX {
                    return Err(TooLong);
                }
                out[length] = b'/';
                out[length + 1..end].copy_from_slice(word.as_bytes());
                length = end;
            }
        }
    }
    if length == 0 {
        out[0] = b'/';
        length = 1;
    }
    Ok(length)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(cwd: &str, path: &str) -> Result<alloc::string::String, TooLong> {
        let mut out = [0u8; PATH_MAX];
        let length = join(cwd, path, &mut out)?;
        Ok(alloc::string::String::from(core::str::from_utf8(&out[..length]).unwrap()))
    }

    #[test_case]
    fn join_normalizes() {
        for (cwd, path, expected) in [
            ("/", "bin", "/bin"),
            ("/bin", "..", "/"),
            ("/", "..", "/"),
            ("/", "../../x", "/x"),
            ("/a", "./b//c/", "/a/b/c"),
            ("/a/b", "../c", "/a/c"),
            ("/a", "/bin", "/bin"),
            ("/a", ".", "/a"),
            ("/", "", "/"),
        ] {
            assert_eq!(joined(cwd, path).as_deref(), Ok(expected), "{cwd} + {path}");
        }
    }

    #[test_case]
    fn join_refuses_more_than_path_max() {
        let word = [b'a'; PATH_MAX - 1];
        let word = core::str::from_utf8(&word).unwrap();
        assert_eq!(joined("/", word).map(|text| text.len()), Ok(PATH_MAX));
        assert_eq!(joined("/", &alloc::format!("{word}b")), Err(TooLong));
        assert_eq!(joined("/x", word), Err(TooLong), "/x/ + 254 bytes");
    }
}
