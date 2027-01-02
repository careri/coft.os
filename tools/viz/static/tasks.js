// The Tasks panel: the kernel's process view (TASK_VIEW, kernel/src/view.rs) as server.py sends it
// in each state, `tasks: {sequence, rows: [...]}`. Pure functions, tested by test_tasks_js.py.

const TASK_COLUMNS = ["pid", "ppid", "state", "ticks", "name", "cwd", "files", "waits"];

// The rows to show: each row's cells as text ("-" for none) and its classes: "running" for the
// running task, "changed" for a row whose values differ from `previous` (the last view shown),
// "new" for a pid `previous` did not have. No `previous` (the first view): nothing is marked.
function taskRows(tasks, previous) {
  if (!tasks) return [];
  const before = previous ? new Map(previous.rows.map((row) => [row.pid, row])) : null;
  const show = (value) => (value === null || value === undefined ? "-" : String(value));
  return tasks.rows.map((row) => {
    const classes = [];
    if (row.state === "running") classes.push("running");
    if (before) {
      const old = before.get(row.pid);
      if (!old) classes.push("new");
      else if (TASK_COLUMNS.some((column) => old[column] !== row[column])) classes.push("changed");
    }
    return {pid: row.pid, classes, cells: TASK_COLUMNS.map((column) => show(row[column]))};
  });
}
