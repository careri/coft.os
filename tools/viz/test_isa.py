#!/usr/bin/env python3
"""Tests for static/isa.json, the tables behind the instruction details box (isa.js).

The risky part of the box is reading objdump's Intel syntax, so the patterns live in isa.json and
are tested here, in Python, against:

1. testdata/instructions.txt: one example of each instruction form the kernel uses, plus the forms
   the next OS steps bring (committed: no kernel build needed);
2. every instruction of the real debug kernel, when it is built (fails when a new form appears);
3. the tables themselves: every name they use is defined.

    tools/viz/test_isa.py                  run the tests
    tools/viz/test_isa.py --write-sample   rewrite the kernel part of testdata/instructions.txt
"""

import json
import re
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import elfinfo  # noqa: E402

ISA = json.loads((HERE / "static/isa.json").read_text())
SAMPLE = HERE / "testdata/instructions.txt"
KERNEL_MARK = "# --- from the kernel (test_isa.py --write-sample) ---"
PLACEHOLDER = re.compile(r"\{(\d)\}")


class ParseError(Exception):
    pass


def lookup(mnemonic: str) -> tuple[dict, dict | None]:
    """The table entry for a mnemonic, and its condition for the jcc/setcc families."""
    if mnemonic in ISA["instructions"]:
        return ISA["instructions"][mnemonic], None
    if mnemonic in ISA["size_suffixes"]:
        return ISA["instructions"][ISA["size_suffixes"][mnemonic]], None
    for family, entry in ISA["families"].items():
        cond = mnemonic[len(family):]
        if mnemonic.startswith(family) and cond in ISA["conditions"]:
            return entry, ISA["conditions"][cond]
    raise ParseError(f"no entry for {mnemonic!r}")


def operand_kind(text: str) -> str:
    kinds = [p["kind"] for p in ISA["operand_patterns"] if re.search(p["pattern"], text)]
    if len(kinds) != 1:
        raise ParseError(f"operand {text!r} matches {kinds or 'no pattern'}")
    if kinds[0] == "memory":
        inner = re.search(ISA["operand_patterns"][3]["pattern"], text).group(3)
        if not re.search(ISA["address_pattern"], inner):
            raise ParseError(f"address {inner!r} not understood")
    return kinds[0]


def operand_bits(text: str, kind: str) -> int | None:
    """The size of an operand in bits: a register's size, or the PTR size of a memory operand."""
    if kind == "register":
        return ISA["registers"][text]["size"]
    if kind in ("memory", "absolute"):
        pattern = next(p["pattern"] for p in ISA["operand_patterns"] if p["kind"] == kind)
        size = re.search(pattern, text).group(1)
        return 8 * ISA["sizes"][size] if size else None
    return None


def choose_form(forms: dict, operands: list[tuple[str, str]]) -> dict:
    """As isa.js: by the first operand's kind; else, for one operand, by its size ("1/8-bit");
    else by the operand count."""
    if operands and operands[0][1] in forms:
        return forms[operands[0][1]]
    if len(operands) == 1:
        bits = operand_bits(*operands[0])
        if f"1/{bits}-bit" in forms:
            return forms[f"1/{bits}-bit"]
    return forms.get(str(len(operands)), {})


def parse(text: str) -> dict:
    """What isa.js reads from one objdump line: prefix, mnemonic, entry, form, operands."""
    match = re.search(ISA["instruction_pattern"], text)
    if not match:
        raise ParseError(f"instruction {text!r} not understood")
    prefix, mnemonic, rest = match.groups()
    entry, condition = lookup(mnemonic)
    rest = (rest or "").strip()
    if not rest:
        operands = []
    elif re.search(ISA["target_pattern"], rest):
        operands = [(rest, "target")]
    else:
        operands = [(op, operand_kind(op)) for op in rest.split(",")]
    form = choose_form(entry.get("forms", {}), operands)
    access = form.get("operands", entry["operands"])
    if len(access) != len(operands):
        raise ParseError(f"{text!r}: {len(operands)} operands, the entry expects {len(access)}")
    return {"prefix": prefix, "mnemonic": mnemonic, "entry": entry, "form": form,
            "condition": condition, "operands": operands}


def shape(text: str) -> str:
    """The form of an instruction, numbers and symbols left out: one sample line per shape."""
    parsed = parse(text)
    parts = []
    for op, kind in parsed["operands"]:
        if kind == "target":
            parts.append("T")
        elif kind == "immediate":
            parts.append("1" if op == "1" else "N")
        else:
            parts.append(re.sub(r"0x[0-9a-f]+", "N", op))
    return " ".join(filter(None, [parsed["prefix"], parsed["mnemonic"], ",".join(parts)]))


def sample_lines() -> list[str]:
    return [line for line in SAMPLE.read_text().splitlines() if line and not line.startswith("#")]


def kernel_texts(facts: dict) -> list[str]:
    return [i["text"] for f in facts["functions"] for i in f["instructions"]]


class Sample(unittest.TestCase):
    def test_every_sample_line_is_understood(self):
        lines = sample_lines()
        self.assertGreater(len(lines), 100)
        problems = []
        for line in lines:
            try:
                parse(line)
            except ParseError as error:
                problems.append(str(error))
        self.assertEqual(problems, [])

    def test_forms_from_the_review_are_in_the_sample(self):
        lines = set(sample_lines())
        for line in ("mov    eax,ds:0x11b000", "rep stos DWORD PTR es:[edi],eax", "lgdtd  [eax]",
                     "jmp    0x8:0x101234", "imul   eax,ecx,0x18", "mov    cr0,eax", "call   eax"):
            self.assertIn(line, lines)

    def test_parts(self):
        p = parse("rep stos DWORD PTR es:[edi],eax")
        self.assertEqual((p["prefix"], p["mnemonic"]), ("rep", "stos"))
        self.assertEqual([k for _, k in p["operands"]], ["memory", "register"])
        p = parse("call   102670 <core::fmt::Arguments::new<'_, [u8; 4], 1>>")
        self.assertEqual(p["operands"], [("102670 <core::fmt::Arguments::new<'_, [u8; 4], 1>>", "target")])
        self.assertEqual(parse("jbe    101234 <f+0x4>")["condition"]["kind"], "unsigned")
        self.assertEqual(parse("setl   al")["condition"]["words"], "less")
        self.assertEqual(parse("jmp    0x8:0x101234")["form"]["this"], "loads CS and jumps to {1}")
        self.assertEqual(parse("imul   eax,ecx,0x18")["form"]["operands"], ["w", "r", "r"])
        self.assertIs(parse("lidtd  ds:0x11b010")["entry"], ISA["instructions"]["lidt"])

    def test_unknown_is_reported(self):
        for text in ("frobnicate eax", "mov    eax,[eax+ebx*3]", "mov    eax", "add    eax,%ebx"):
            with self.assertRaises(ParseError, msg=text):
                parse(text)

    def test_address_parts(self):
        pattern = ISA["address_pattern"]
        self.assertEqual(re.search(pattern, "esp+ecx*1+0x8").groups(), ("esp", "ecx", "1", "+0x8"))
        self.assertEqual(re.search(pattern, "eax*4+0x101234").groups(), (None, "eax", "4", "+0x101234"))
        self.assertEqual(re.search(pattern, "ebp-0x8").groups(), ("ebp", None, None, "-0x8"))
        self.assertEqual(re.search(pattern, "esp").groups(), ("esp", None, None, None))


@unittest.skipUnless(elfinfo.DEFAULT_KERNEL.is_file(), "no debug kernel built")
class RealKernel(unittest.TestCase):
    def test_every_kernel_instruction_is_understood(self):
        problems = set()
        for text in kernel_texts(elfinfo.analyse(elfinfo.DEFAULT_KERNEL)):
            try:
                parse(text)
            except ParseError as error:
                problems.add(str(error))
        self.assertEqual(sorted(problems), [], "a new form: add it to isa.json, then --write-sample")


class Tables(unittest.TestCase):
    def names(self) -> set[str]:
        return set(ISA["registers"]) | set(ISA["flags"]) | set(ISA["implicit_operands"])

    def entries(self):
        for name, entry in list(ISA["instructions"].items()) + list(ISA["families"].items()):
            yield name, entry
            for key, form in entry.get("forms", {}).items():
                yield f"{name} form {key}", {**entry, **form}

    def test_entries_are_complete(self):
        for name, entry in self.entries():
            for key in ("name", "does", "this", "operands", "reads", "writes"):
                self.assertIn(key, entry, name)
            self.assertTrue(set(entry["operands"]) <= {"r", "w", "rw", "a"}, name)
            for used in PLACEHOLDER.findall(entry["this"] + entry["does"]):
                self.assertLessEqual(int(used), len(entry["operands"]), f"{name}: {{{used}}}")
            for register in entry["reads"] + entry["writes"]:
                self.assertIn(register, self.names(), name)
            # values: flags the instruction sets to a fixed value; undefined: flags left undefined.
            for flag, value in entry.get("values", {}).items():
                self.assertIn(flag, entry["writes"], name)
                self.assertIn(value, (0, 1), name)
            for flag in entry.get("undefined", []):
                self.assertIn(flag, ISA["flags"], name)
                self.assertNotIn(flag, entry["writes"], name)

    def test_forms_by_operand_size(self):
        self.assertEqual(parse("mul    bl")["form"]["this"], "AX = AL × {1}, unsigned")
        self.assertEqual(parse("div    WORD PTR [eax]")["form"]["this"], "AX = DX:AX ÷ {1}, DX = the remainder, unsigned")
        self.assertEqual(parse("mul    ecx")["form"], {})
        self.assertEqual(parse("imul   eax,ecx")["form"], {})            # two operands: no size form
        self.assertEqual(parse("imul   cx")["form"]["this"], "DX:AX = AX × {1}, signed")

    def test_conditions(self):
        for name, condition in ISA["conditions"].items():
            self.assertIn(condition["kind"], [None, *ISA["condition_kinds"]], name)
            for alternative in condition["when"]:
                for flag, op, value in alternative:
                    self.assertIn(flag, ISA["flags"], name)
                    self.assertIn(op, ("==", "!="), name)
                    self.assertTrue(value in (0, 1) or value in ISA["flags"], name)

    def test_names_resolve(self):
        for register in ISA["registers"].values():
            self.assertIn(register["parent"], ISA["registers"])
        for full in ISA["size_suffixes"].values():
            self.assertIn(full, ISA["instructions"])
        self.assertEqual(set(ISA["prefixes"]), set(ISA["prefix_reads"]))
        self.assertEqual(set(ISA["prefixes"]), set(ISA["prefix_writes"]))
        self.assertEqual([p["kind"] for p in ISA["operand_patterns"]][3], "memory")  # used by index

    def test_kernel_mnemonics_in_the_plan_have_entries(self):
        for mnemonic in ("mov call lea jmp add sub ret and cmp test push movzx pop je jne jb xor shr seto "
                         "mul jo or jae sete ud2 shl ja div setb jbe setbe imul setae xchg setne cli hlt "
                         "jge seta in out popf inc pause setl tzcnt setge").split():
            lookup(mnemonic)


def write_sample() -> int:
    """Keep the hand-written top of the file; replace the kernel part with one line per shape."""
    facts = elfinfo.analyse(elfinfo.DEFAULT_KERNEL)
    head = SAMPLE.read_text().split(KERNEL_MARK)[0] if SAMPLE.exists() else ""
    seen, lines, failed = set(), [], []
    for text in kernel_texts(facts):
        try:
            key = shape(text)
        except ParseError as error:
            failed.append(str(error))
            continue
        if key not in seen:
            seen.add(key)
            lines.append(text)
    SAMPLE.write_text(head.rstrip("\n") + "\n\n" + KERNEL_MARK + "\n" + "\n".join(lines) + "\n")
    print(f"{len(lines)} kernel lines written to {SAMPLE}; {len(failed)} not understood")
    for problem in sorted(set(failed)):
        print("  " + problem)
    return 1 if failed else 0


if __name__ == "__main__":
    if sys.argv[1:] == ["--write-sample"]:
        sys.exit(write_sample())
    unittest.main()
