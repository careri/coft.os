#!/usr/bin/env python3
"""Read an ext2 image and describe it as JSON facts, for the file system page (fs_page.py).

    tools/viz/ext2info.py [IMAGE]          (default: target/user/disk.img)

The same subset the kernel reads (kernel/src/ext2.rs): revision 1, 1 KiB blocks, block pointers up
to double indirect. The facts: the superblock's fields, the block groups, what every block holds
(boot block, superblock, group table, bitmaps, inode table, a file's data, an indirect block, a
directory, free), every inode in use with its block pointers, the dirents of every directory with
where they sit on the disk, and the tree of paths.

Exit status: 0 written, 2 missing or unreadable image.
"""

import argparse
import hashlib
import json
import struct
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
DEFAULT_IMAGE = ROOT / "target/user/disk.img"
SECTOR = 512
ROOT_INODE = 2
MAGIC = 0xEF53
TYPES = {0x8: "file", 0x4: "dir", 0xA: "symlink", 0x2: "chardev", 0x6: "blockdev", 0x1: "fifo", 0xC: "socket"}
DIRENT_TYPES = {0: "unknown", 1: "file", 2: "dir", 3: "chardev", 4: "blockdev", 5: "fifo", 6: "socket", 7: "symlink"}

# (offset, struct format, name, meaning): the superblock fields the page shows.
SUPER_FIELDS = [
    (0, "I", "s_inodes_count", "inodes in the file system"),
    (4, "I", "s_blocks_count", "blocks in the file system"),
    (12, "I", "s_free_blocks_count", "free blocks"),
    (16, "I", "s_free_inodes_count", "free inodes"),
    (20, "I", "s_first_data_block", "block of the superblock: 1 with 1 KiB blocks"),
    (24, "I", "s_log_block_size", "block size = 1024 << this"),
    (32, "I", "s_blocks_per_group", "blocks in a group"),
    (40, "I", "s_inodes_per_group", "inodes in a group"),
    (56, "H", "s_magic", "0xEF53: this is ext2"),
    (76, "I", "s_rev_level", "revision: 1 has a variable inode size"),
    (84, "I", "s_first_ino", "first inode for files (1-10 are reserved)"),
    (88, "H", "s_inode_size", "bytes per inode"),
    (96, "I", "s_feature_incompat", "features a reader must know (0x2: filetype)"),
]


class Ext2Error(Exception):
    pass


class Image:
    def __init__(self, data: bytes):
        self.data = data
        if len(data) < 2048:
            raise Ext2Error("too small for an ext2 superblock")
        self.super = {name: struct.unpack_from("<" + fmt, data, 1024 + offset)[0]
                      for offset, fmt, name, _ in SUPER_FIELDS}
        if self.super["s_magic"] != MAGIC:
            raise Ext2Error(f"not ext2 (magic {self.super['s_magic']:#06x})")
        self.block_size = 1024 << self.super["s_log_block_size"]
        if self.block_size != 1024 or self.super["s_rev_level"] != 1:
            raise Ext2Error("only revision 1 with 1 KiB blocks is read (as the kernel)")
        self.blocks_count = self.super["s_blocks_count"]
        self.inode_size = self.super["s_inode_size"]
        self.first_data_block = self.super["s_first_data_block"]
        group_count = -(-(self.blocks_count - self.first_data_block) // self.super["s_blocks_per_group"])
        table = (self.first_data_block + 1) * self.block_size
        self.groups = []
        for group in range(group_count):
            block_bitmap, inode_bitmap, inode_table, free_blocks, free_inodes, dirs = \
                struct.unpack_from("<IIIHHH", data, table + 32 * group)
            self.groups.append({"block_bitmap": block_bitmap, "inode_bitmap": inode_bitmap,
                                "inode_table": inode_table, "free_blocks": free_blocks,
                                "free_inodes": free_inodes, "directories": dirs})

    def block(self, number: int) -> bytes:
        if not 0 <= number < self.blocks_count:
            raise Ext2Error(f"block {number} past the end")
        return self.data[number * self.block_size:(number + 1) * self.block_size]

    def inode_table_blocks(self) -> int:
        return -(-self.super["s_inodes_per_group"] * self.inode_size // self.block_size)

    def inode_location(self, number: int) -> dict:
        """Where inode `number` is: its group, block, byte in the block, sector, byte in the sector."""
        index = number - 1
        group, slot = divmod(index, self.super["s_inodes_per_group"])
        byte = slot * self.inode_size
        block = self.groups[group]["inode_table"] + byte // self.block_size
        in_block = byte % self.block_size
        return {"group": group, "index": slot, "block": block, "offset": in_block,
                "sector": block * (self.block_size // SECTOR) + in_block // SECTOR, "sector_offset": in_block % SECTOR}

    def inode_used(self, number: int) -> bool:
        index = number - 1
        group, slot = divmod(index, self.super["s_inodes_per_group"])
        bitmap = self.block(self.groups[group]["inode_bitmap"])
        return bool(bitmap[slot // 8] >> (slot % 8) & 1)

    def block_used(self, number: int) -> bool:
        if number < self.first_data_block:
            return True  # the boot block is not in a group
        index = number - self.first_data_block
        group, slot = divmod(index, self.super["s_blocks_per_group"])
        bitmap = self.block(self.groups[group]["block_bitmap"])
        return bool(bitmap[slot // 8] >> (slot % 8) & 1)

    def inode(self, number: int) -> dict:
        location = self.inode_location(number)
        at = location["block"] * self.block_size + location["offset"]
        mode, uid, size, atime, ctime, mtime, _dtime, gid, links = struct.unpack_from("<HHIIIIIHH", self.data, at)
        pointers = list(struct.unpack_from("<15I", self.data, at + 40))
        kind = TYPES.get(mode >> 12, "unknown")
        inode = {"number": number, "mode": mode, "type": kind, "permissions": f"{mode & 0o7777:04o}",
                 "uid": uid, "gid": gid, "size": size, "links": links,
                 "atime": atime, "ctime": ctime, "mtime": mtime, "pointers": pointers, "location": location}
        data_blocks, indirect = self.file_blocks(pointers, size) if kind in ("file", "dir") else ([], [])
        inode["data_blocks"] = data_blocks
        inode["indirect_blocks"] = indirect
        return inode

    def pointers_in(self, block: int) -> list[int]:
        return list(struct.unpack_from(f"<{self.block_size // 4}I", self.block(block)))

    def file_blocks(self, pointers: list[int], size: int) -> tuple[list[int], list[dict]]:
        """The disk block of each block of the file (0: a hole), and the indirect blocks used:
        {block, level ("single" or "double" or "double-2"), pointers (the non-zero ones, with index)}."""
        count = -(-size // self.block_size)
        per = self.block_size // 4
        blocks, indirect = [], []
        for index in range(count):
            if index < 12:
                blocks.append(pointers[index])
            elif index < 12 + per:
                blocks.append(0 if pointers[12] == 0 else self.pointers_in(pointers[12])[index - 12])
            elif index < 12 + per + per * per:
                rest = index - 12 - per
                if pointers[13] == 0:
                    blocks.append(0)
                    continue
                level = self.pointers_in(pointers[13])[rest // per]
                blocks.append(0 if level == 0 else self.pointers_in(level)[rest % per])
            else:
                raise Ext2Error("triple-indirect blocks are not read (as the kernel)")
        if count > 12 and pointers[12]:
            indirect.append(self.indirect_facts(pointers[12], "single", 12))
        if count > 12 + per and pointers[13]:
            top = self.pointers_in(pointers[13])
            indirect.append(self.indirect_facts(pointers[13], "double", None))
            for slot, block in enumerate(top):
                if block:
                    indirect.append(self.indirect_facts(block, "double-2", 12 + per + slot * per))
        return blocks, indirect

    def indirect_facts(self, block: int, level: str, first_file_block: int | None) -> dict:
        used = [[slot, value] for slot, value in enumerate(self.pointers_in(block)) if value]
        return {"block": block, "level": level, "first_file_block": first_file_block, "pointers": used}

    def dirents(self, inode: dict) -> list[dict]:
        entries = []
        for file_block, block in enumerate(inode["data_blocks"]):
            if block == 0:
                continue
            raw = self.block(block)
            at = 0
            while at < self.block_size:
                if at + 8 > self.block_size:
                    raise Ext2Error(f"damaged dirent in block {block} at byte {at}: no room for a header")
                number, length, name_length, kind = struct.unpack_from("<IHBB", raw, at)
                if length < 8 or length % 4 or at + length > self.block_size or name_length + 8 > length:
                    raise Ext2Error(f"damaged dirent in block {block} at byte {at}")
                entries.append({"inode": number, "record_length": length, "name_length": name_length,
                                "type": DIRENT_TYPES.get(kind, "unknown"),
                                "name": raw[at + 8:at + 8 + name_length].decode("utf-8", "replace"),
                                "block": block, "file_block": file_block, "offset": at,
                                "sector": block * (self.block_size // SECTOR) + at // SECTOR})
                at += length
        return entries


def analyse(path: Path) -> dict:
    """The facts about the image at `path`. Raises OSError (cannot read it) or Ext2Error (not an
    image this reads, or damaged: a cut or broken image gives Ext2Error, never IndexError)."""
    data = Path(path).read_bytes()
    try:
        return facts_of(path, data)
    except (IndexError, struct.error, ZeroDivisionError) as error:
        raise Ext2Error(f"damaged image: {error}") from error


def facts_of(path: Path, data: bytes) -> dict:
    image = Image(data)
    roles = ["free"] * image.blocks_count
    owners = [0] * image.blocks_count
    if image.first_data_block:
        roles[0] = "boot"
    roles[image.first_data_block] = "superblock"
    roles[image.first_data_block + 1] = "group-table"
    for group in image.groups:
        roles[group["block_bitmap"]] = "block-bitmap"
        roles[group["inode_bitmap"]] = "inode-bitmap"
        for block in range(group["inode_table"], group["inode_table"] + image.inode_table_blocks()):
            roles[block] = "inode-table"

    inodes, directories = {}, {}
    for number in range(1, image.super["s_inodes_count"] + 1):
        if not image.inode_used(number):
            continue
        inode = image.inode(number)
        if inode["links"] == 0 and number > 2:
            continue
        inodes[number] = inode
        role = "directory" if inode["type"] == "dir" else "data"
        for file_block, block in enumerate(inode["data_blocks"]):
            if block:
                roles[block], owners[block] = role, number
        for indirect in inode["indirect_blocks"]:
            roles[indirect["block"]], owners[indirect["block"]] = "indirect", number
        if inode["type"] == "dir":
            directories[number] = image.dirents(inode)
    # Blocks the bitmap marks used that nothing above claims (reserved, e.g. the resize inode).
    for block in range(image.blocks_count):
        if roles[block] == "free" and image.block_used(block):
            roles[block] = "reserved"

    paths = {ROOT_INODE: "/"}
    tree = []

    def walk(number: int, path: str, depth: int) -> None:
        for entry in directories.get(number, []):
            if entry["name"] in (".", "..") or entry["inode"] == 0:
                continue
            child = entry["inode"]
            kind = inodes.get(child, {}).get("type", "unknown")
            child_path = path + entry["name"] + ("/" if kind == "dir" else "")
            paths.setdefault(child, child_path.rstrip("/") or "/")
            tree.append({"path": child_path, "inode": child, "type": kind, "depth": depth,
                         "size": inodes.get(child, {}).get("size", 0)})
            if kind == "dir" and depth < 16:
                walk(child, child_path, depth + 1)

    walk(ROOT_INODE, "/", 1)
    return {
        "image": {"name": Path(path).name, "bytes": len(data), "sectors": len(data) // SECTOR,
                  "sha256": hashlib.sha256(data).hexdigest()},
        "block_size": image.block_size,
        "sector_size": SECTOR,
        "inode_size": image.inode_size,
        "superblock": [{"offset": offset, "name": name, "value": image.super[name], "about": about}
                       for offset, _, name, about in SUPER_FIELDS],
        "groups": image.groups,
        "inode_table_blocks": image.inode_table_blocks(),
        "roles": roles,
        "owners": owners,
        "inodes": {str(number): inode for number, inode in inodes.items()},
        "directories": {str(number): entries for number, entries in directories.items()},
        "paths": {str(number): path for number, path in paths.items()},
        "tree": tree,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("image", nargs="?", default=str(DEFAULT_IMAGE))
    parser.add_argument("-o", "--output", help="write the JSON here instead of stdout")
    args = parser.parse_args()
    try:
        facts = analyse(Path(args.image))
    except (OSError, Ext2Error) as error:
        print(f"ext2info: {args.image}: {error}", file=sys.stderr)
        return 2
    text = json.dumps(facts, indent=1)
    if args.output:
        Path(args.output).write_text(text)
    else:
        print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
