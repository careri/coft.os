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


def embedded_facts(page: str) -> dict:
    match = re.search(r"const FACTS = (.*);\n</script>", page)
    # JSON allows "\/", so the escaped text parses back to the original.
    return json.loads(match.group(1).replace("<\\!--", "<!--"))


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

    def test_template_without_slot_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            static = Path(tmp)
            (static / "boot.html").write_text("<html>/*BOOT_CSS*/ /*ELFINFO*/null</html>")
            (static / "boot.css").write_text("")
            (static / "boot.js").write_text("")
            with self.assertRaises(ValueError):
                build_page.build(FACTS, static)


if __name__ == "__main__":
    unittest.main()
