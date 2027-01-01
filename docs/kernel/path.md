# Path text: `path.rs`

Step 16. [`kernel/src/path.rs`](../../kernel/src/path.rs) makes the absolute, normalized text of a
path taken from a current directory (cwd). `chdir` keeps it, so `getcwd` can return it
([process.md](process.md#current-directory)); ext2 directories do not hold their own names, so the
text cannot be read back from the disk.

| Term | Meaning |
|------|---------|
| component | One name of a path, between `/`: `/bin/hello` has the components `bin` and `hello` |
| cwd | Current working directory: where a relative path starts |
| lexical | Worked out from the text alone, without reading the disk |

## `join(cwd, path, out)`

| Rule | Example |
|------|---------|
| An absolute `path` ignores `cwd` | `/a` + `/bin` → `/bin` |
| `.` and repeated `/` are dropped | `/a` + `./b//c/` → `/a/b/c` |
| `..` removes the last component | `/a/b` + `../c` → `/a/c` |
| `..` at `/` stays `/` | `/` + `../../x` → `/x` |
| An empty result is `/` | `/bin` + `..` → `/` |
| Over 255 bytes (`PATH_MAX`) at any point | `TooLong`: `chdir` gives −ENAMETOOLONG and keeps the old cwd |

It is lexical: `..` drops a component of the text instead of following the `..` entry on the disk. The
two agree because there are no symlinks (ext2's are not followed). `chdir` looks the path up on the
disk first, so `chdir("hello.txt/..")` fails with −ENOTDIR even though the text would join to `/`.

The result is written to a caller's 255-byte buffer: `chdir` calls it under the process table lock,
where there is no disk access and no heap.

## Tests

| Test | Checks |
|------|--------|
| `join_normalizes` | Every row of the table above |
| `join_refuses_more_than_path_max` | 255 bytes is fine; 256 is `TooLong`, also when the cwd makes it so |
