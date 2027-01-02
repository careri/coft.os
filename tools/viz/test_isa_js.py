#!/usr/bin/env python3
"""Runs static/isa.js itself (test_isa.py tests a Python copy of its parser, not the JavaScript).

isaExplain() on every line of testdata/instructions.txt must give no problem and throw nothing,
and fixed cases check the words, the flags and the live values. Runs in node if it is installed,
else in headless Chrome (google-chrome or chromium); skipped when neither is found.

    tools/viz/test_isa_js.py
"""

import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import elfinfo  # noqa: E402
import test_isa  # noqa: E402

ISA_JS = HERE / "static/isa.js"
ISA_JSON = HERE / "static/isa.json"
MARK = "ISA-JS-RESULT:"

ESP = 0x11AFA0
SEGMENTS = {name: {"selector": 0x10, "base": 0} for name in ("ds", "es", "ss", "fs", "gs")}
SEGMENTS["cs"] = {"selector": 0x08, "base": 0}


def live(eflags=0x2, stack_top=None, **registers):
    """A paused state as server.py publishes it (only the keys isa.js reads)."""
    values = {name: 0 for name in ("eax", "ebx", "ecx", "edx", "esi", "edi", "ebp")}
    values |= {"esp": ESP, "eflags": eflags, **registers}
    return {"registers": values, "segments": SEGMENTS, "cr0": 0x11,
            "stack": [{"address": ESP, "value": stack_top}]}


ZF = 1 << 6
# (instruction text, live state or None, part of isaExplain's result, text it must contain,
#  text it must not contain or None)
CASES = [
    ("mov    eax,DWORD PTR [esp+0x4]", live(), "live", "= address 0x0011AFA4", None),
    ("jne    101650 <kernel::kmain+0x10>", live(eflags=0x2 | ZF), "live", "jump is not taken", None),
    ("jne    101650 <kernel::kmain+0x10>", live(), "live", "jump is taken", None),
    ("sete   al", live(eflags=0x2 | ZF), "live", "becomes 1", None),
    ("mul    bl", live(eax=0x1234, ebx=0x56), "live", "AL = 0x34", "EDX"),
    ("mul    bl", None, "instance", "AX = AL × BL", None),
    ("in     al,dx", live(edx=0x3F8), "live", "DX = 0x03F8", None),
    ("lea    eax,[esp+0x8]", live(), "live", "= 0x0011AFA8 (no segment added)", "SS"),
    ("lea    eax,[esp+0x8]", None, "operands", "computed without a segment", "SS:"),
    ("ret", live(stack_top=0x101650), "live", "0x00101650, so it returns there", None),
    ("rep stos DWORD PTR es:[edi],eax", None, "operands", "the count for rep and shifts — read and written", None),
    ("cli", None, "flags", "Changes IF = 0", "Sets"),
    ("and    eax,0xff", None, "flags", "Changes CF = 0", None),
    ("div    ecx", None, "flags", "Leaves CF, OF, SF, ZF, AF, PF undefined", "no condition flags"),
    ("add    eax,0xffffff80", None, "instance", "−128 as a signed number", None),
    ("mov    BYTE PTR ds:0x11b004,0x1", None, "operands", "1 byte of memory", "1 bytes"),
]

RUNNER = """
function isaRunChecks(lines, cases) {
  const fn = {address: 0x101640, name: "kernel::kmain"};
  const result = {lines: 0, problems: [], failures: []};
  for (const [text, kind] of lines) {
    try {
      const parts = isaExplain({address: 0x101640, length: 2, text, kind}, fn, {});
      if (parts.problem) result.problems.push(text + ": " + parts.problem);
    } catch (error) {
      result.problems.push(text + ": threw " + error);
    }
    result.lines++;
  }
  for (const [text, kind, state, part, wanted, unwanted] of cases) {
    let got;
    try {
      const parts = isaExplain({address: 0x101640, length: 2, text, kind}, fn, {live: state});
      got = [].concat(parts[part] === undefined ? [] : parts[part]).join("\\n");
    } catch (error) {
      got = "threw " + error;
    }
    if (!got.includes(wanted) || (unwanted && got.includes(unwanted))) {
      result.failures.push({text, part, wanted, unwanted, got});
    }
  }
  return result;
}
"""


def kind_of(text: str) -> str:
    """The instruction kind elfinfo gives (call, jmp, branch, ...), from the mnemonic."""
    words = text.split()
    mnemonic = words[1] if words[0] in test_isa.ISA["prefixes"] and len(words) > 1 else words[0]
    return elfinfo.instruction_kind(mnemonic)


def script(lines: list[str]) -> str:
    sample = [[text, kind_of(text)] for text in lines]
    cases = [[text, kind_of(text), state, part, wanted, unwanted]
             for text, state, part, wanted, unwanted in CASES]
    return (f"const ISA = {ISA_JSON.read_text()};\n{ISA_JS.read_text()}\n{RUNNER}\n"
            f"const isaResult = isaRunChecks({json.dumps(sample)}, {json.dumps(cases)});\n")


def run_node(node: str, source: str, result: str = "isaResult") -> dict:
    """Run `source` in node; the JSON of its variable `result`."""
    out = subprocess.run([node, "-e", source + f"console.log({MARK!r} + JSON.stringify({result}));"],
                         capture_output=True, text=True, timeout=60, check=True).stdout
    return json.loads(out.split(MARK, 1)[1])


def run_chrome(chrome: str, source: str, result: str = "isaResult") -> dict:
    """Run `source` in headless Chrome; the JSON of its variable `result`."""
    page = ("<!DOCTYPE html><meta charset='utf-8'><pre id='out'></pre><script>\n"
            + source.replace("</script", "<\\/script")
            + f"document.getElementById('out').textContent = {MARK!r} + JSON.stringify({result});\n"
            "</script>")
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "isa.html"
        path.write_text(page)
        out = subprocess.run([chrome, "--headless=new", "--disable-gpu", "--no-first-run",
                              f"--user-data-dir={tmp}/profile", "--dump-dom", path.as_uri()],
                             capture_output=True, text=True, timeout=120, check=True).stdout
    if MARK not in out:
        raise AssertionError("the script did not finish in Chrome (a script error?)")
    text = out.split(MARK, 1)[1].split("</pre>", 1)[0]
    return json.loads(text.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&"))


class IsaJs(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        source = script(test_isa.sample_lines())
        node = shutil.which("node")
        chrome = next((c for c in ("google-chrome", "chromium", "chromium-browser") if shutil.which(c)), None)
        if node:
            cls.result = run_node(node, source)
        elif chrome:
            cls.result = run_chrome(chrome, source)
        else:
            raise unittest.SkipTest("neither node nor Chrome found")

    def test_every_sample_line_is_explained(self):
        self.assertGreater(self.result["lines"], 300)
        self.assertEqual(self.result["problems"], [])

    def test_cases(self):
        self.assertEqual(self.result["failures"], [])


if __name__ == "__main__":
    unittest.main()
