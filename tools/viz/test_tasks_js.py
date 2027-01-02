#!/usr/bin/env python3
"""Runs static/tasks.js (the live page's Tasks panel): taskRows() on views as server.py sends them.
In node if it is installed, else in headless Chrome; skipped when neither is found.

    tools/viz/test_tasks_js.py
"""

import json
import shutil
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import tasks  # noqa: E402
import test_isa_js  # noqa: E402
import test_tasks  # noqa: E402

TASKS_JS = HERE / "static/tasks.js"


def view(data: bytes) -> dict:
    return tasks.parse(data)


FIRST = view(test_tasks.SAMPLE)
# Later: sh unchanged, spin ran (ticks, state), kmain's ticks grew, a new task 5.
LATER = view(test_tasks.table([
    test_tasks.row(0, ticks=1600, name=b"kmain"),
    test_tasks.row(3, state=2, ticks=41, flags=tasks.FLAG_PROCESS, name=b"sh", cwd=b"/bin", waits=4),
    test_tasks.row(4, ppid=3, state=1, ticks=900, files=1, flags=tasks.FLAG_PROCESS | tasks.FLAG_CWD_CUT,
                   name=b"spin", cwd=b"b/c"),
    test_tasks.row(5, state=0, name=b"count-a"),
]))


def script() -> str:
    return (f"{TASKS_JS.read_text()}\n"
            f"const tasksResult = {{first: taskRows({json.dumps(FIRST)}, null),"
            f" later: taskRows({json.dumps(LATER)}, {json.dumps(FIRST)}), none: taskRows(null, null)}};\n")


class TasksJs(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        node = shutil.which("node")
        chrome = next((c for c in ("google-chrome", "chromium", "chromium-browser") if shutil.which(c)), None)
        if node:
            cls.result = test_isa_js.run_node(node, script(), "tasksResult")
        elif chrome:
            cls.result = test_isa_js.run_chrome(chrome, script(), "tasksResult")
        else:
            raise unittest.SkipTest("neither node nor Chrome found")

    def test_cells_in_column_order(self):
        kmain, sh, spin = self.result["first"]
        self.assertEqual(kmain["cells"], ["0", "-", "running", "1523", "kmain", "-", "-", "-"])
        self.assertEqual(sh["cells"], ["3", "-", "blocked", "41", "sh", "/bin", "0", "4"])
        self.assertEqual(spin["cells"], ["4", "3", "ready", "880", "spin", "...b/c", "1", "-"])

    def test_first_view_marks_only_the_running_task(self):
        self.assertEqual([row["classes"] for row in self.result["first"]], [["running"], [], []])

    def test_later_view_marks_changes_and_new_rows(self):
        self.assertEqual([row["classes"] for row in self.result["later"]],
                         [["running", "changed"], [], ["running", "changed"], ["new"]])

    def test_no_view_no_rows(self):
        self.assertEqual(self.result["none"], [])


if __name__ == "__main__":
    unittest.main()
