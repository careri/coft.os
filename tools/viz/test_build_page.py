#!/usr/bin/env python3
"""Unit tests for build_page.py. No kernel, browser or QEMU needed."""

import json
import re
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_page  # noqa: E402

FACTS = {"functions": [{"name": "<x as y>::f</script><!--", "address": 1}], "n": 1}


def embedded(page: str, name: str):
    match = re.search(rf"^const {name} = (.*);$", page, re.M)
    # JSON allows "\/", so the escaped text parses back to the original.
    return json.loads(match.group(1).replace("<\\!--", "<!--"))


def embedded_facts(page: str) -> dict:
    return embedded(page, "FACTS")


class ScriptSafeJson(unittest.TestCase):
    def test_cannot_close_script_or_open_comment(self):
        text = build_page.script_safe_json(FACTS)
        self.assertNotIn("</", text)
        self.assertNotIn("<!--", text)

    def test_parses_back_to_same_facts(self):
        text = build_page.script_safe_json(FACTS)
        self.assertEqual(json.loads(text.replace("<\\!--", "<!--")), FACTS)


class Build(unittest.TestCase):
    def test_real_template_embeds_everything(self):
        page = build_page.build(FACTS)
        for slot in (build_page.CSS_SLOT, build_page.JS_SLOT, build_page.DATA_SLOT):
            self.assertNotIn(slot, page)
        self.assertIn("function renderTree", page)
        self.assertIn("--accent", page)
        self.assertEqual(embedded_facts(page), FACTS)
        self.assertEqual(page.count("</script>"), 2)

    def test_slot_text_inside_data_is_left_alone(self):
        facts = {"name": build_page.JS_SLOT}
        self.assertEqual(embedded_facts(build_page.build(facts)), facts)

    def test_slot_text_inside_trace_is_left_alone(self):
        trace = {"pcs": [], "com1": build_page.DATA_SLOT + build_page.CSS_SLOT}
        facts = {"name": build_page.TRACE_SLOT}
        page = build_page.build(facts, trace)
        self.assertEqual(embedded(page, "TRACE"), trace)
        self.assertEqual(embedded_facts(page), facts)

    def test_trace_is_embedded_or_null(self):
        self.assertIsNone(embedded(build_page.build(FACTS), "TRACE"))
        trace = {"pcs": [1, 2], "com1": "</script>"}
        page = build_page.build(FACTS, trace)
        self.assertEqual(embedded(page, "TRACE"), trace)
        self.assertEqual(embedded_facts(page), FACTS)
        self.assertIn("function initReplay", page)

    def test_instruction_tables_are_embedded(self):
        page = build_page.build(FACTS)
        tables = json.loads((build_page.STATIC / "isa.json").read_text())
        self.assertIn("const ISA = " + build_page.script_safe_json(tables) + ";", page)
        self.assertLess(page.index("function isaExplain"), page.index("function showFunction"))

    def test_live_flag(self):
        self.assertIn("const LIVE = false;", build_page.build(FACTS))
        page = build_page.build(FACTS, live=True)
        self.assertIn("const LIVE = true;", page)
        self.assertIn("function initLive", page)

    def test_load_trace(self):
        facts = {"kernel": {"entry": 1, "sha256": "aa"}, "functions": [{"instructions": [{"address": 1}]}]}
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "boot.json"
            self.assertEqual(build_page.load_trace(path, facts), (None, None))
            path.write_text(json.dumps({"pcs": [1], "kernel_sha256": "aa"}))
            self.assertEqual(build_page.load_trace(path, facts)[0]["pcs"], [1])
            path.write_text(json.dumps({"pcs": [1], "kernel_sha256": "bb"}))
            trace, problem = build_page.load_trace(path, facts)
            self.assertIsNone(trace)
            self.assertIn("SHA-256", problem)

    def test_template_without_slot_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            static = Path(tmp)
            (static / "boot.html").write_text("<html>/*BOOT_CSS*/ /*ELFINFO*/null</html>")
            (static / "boot.css").write_text("")
            (static / "boot.js").write_text("")
            with self.assertRaises(ValueError):
                build_page.build(FACTS, static=static)


class TraceMismatch(unittest.TestCase):
    FACTS = {"kernel": {"entry": 0x100, "sha256": "aa"},
             "functions": [{"instructions": [{"address": 0x100}, {"address": 0x105}]}]}

    def mismatch(self, pcs, sha="aa", **extra):
        return build_page.trace_mismatch({"pcs": pcs, "kernel_sha256": sha, **extra}, self.FACTS)

    def test_matching_trace(self):
        self.assertIsNone(self.mismatch([0x100, 0x105]))

    def test_unknown_pc(self):
        self.assertIn("1 recorded PCs", self.mismatch([0x100, 0x999]))

    def test_wrong_start(self):
        self.assertIn("entry", self.mismatch([0x105]))

    def test_other_kernel_file(self):
        self.assertIn("SHA-256 differs", self.mismatch([0x100, 0x105], sha="bb"))

    def test_no_hash(self):
        self.assertIn("no SHA-256", self.mismatch([0x100], sha=None))

    def test_no_pcs(self):
        self.assertIn("no list", build_page.trace_mismatch({"kernel_sha256": "aa"}, self.FACTS))
        self.assertIn("no list", build_page.trace_mismatch([], self.FACTS))


if __name__ == "__main__":
    unittest.main()
