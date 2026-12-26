// Replay of a recorded boot (TRACE, from tools/viz/timeline.py via build_page.py): firmware counts,
// the kernel call timeline, step controls, the call stack at the cursor, and the final screen and
// COM1 output. Uses helpers from boot.js (el, hex, functionsByAddress, showFunction, ...).
"use strict";

const CGA = ["#000000", "#0000aa", "#00aa00", "#00aaaa", "#aa0000", "#aa00aa", "#aa5500", "#aaaaaa",
             "#555555", "#5555ff", "#55ff55", "#55ffff", "#ff5555", "#ff55ff", "#ffff55", "#ffffff"];
const ROW = 17;  // timeline row height in CSS pixels

function initReplay() {
  if (!TRACE) return;
  document.getElementById("replay-none").hidden = true;
  document.getElementById("replay-body").hidden = false;

  const pcs = TRACE.pcs;
  const total = pcs.length;
  const spans = TRACE.spans.map(([kind, fn, start, end, depth, repeat, instructions]) =>
    ({kind, fn, start, end, depth, repeat, instructions}));
  // "interrupt" spans are handlers entered by an interrupt or exception; drawn like calls.
  const isCall = (s) => s.kind !== "loop";
  const calls = spans.filter(isCall);
  const loops = spans.filter((s) => s.kind === "loop").sort((a, b) => a.start - b.start);
  const callStarts = [...new Set(calls.map((s) => s.start))].sort((a, b) => a - b);
  const maxDepth = Math.max(0, ...spans.map((s) => s.depth + (s.kind === "loop" ? 1 : 0)));
  const functionOfPc = new Map();
  for (const fn of FACTS.functions) for (const ins of fn.instructions) functionOfPc.set(ins.address, fn.address);

  // Instructions really executed before collapsed position i: i, plus what each loop that ended
  // before i left out (only outermost ones: an outer loop's count already holds its inner loops).
  function realBefore(i) {
    let real = i, coveredTo = -1;
    for (const loop of loops) {
      if (loop.start >= i) break;
      if (loop.end > i || loop.start < coveredTo) continue;
      real += loop.instructions - (loop.end - loop.start);
      coveredTo = loop.end;
    }
    return real;
  }

  const stackAt = (i) => spans.filter((s) => s.start <= i && i < s.end)
    .sort((a, b) => a.depth - b.depth || (isCall(a) ? -1 : 1));
  const name = (address) => functionsByAddress.get(address)?.name ?? (address === null ? "?" : hex(address));

  // --------------------------------------------------------------------- about line, firmware

  const about = [`${TRACE.instructions.toLocaleString("en")} kernel instructions to halt_forever`,
                 `${total.toLocaleString("en")} with loops collapsed`, TRACE.qemu];
  if (TRACE.stop !== "breakpoint") about.push("stopped: " + TRACE.stop);
  if (TRACE.warnings.length) about.push(`${TRACE.warnings.length} call-stack warnings`);
  document.getElementById("replay-about").textContent = about.join(" · ");

  if (TRACE.firmware) {
    const box = document.getElementById("firmware");
    const top = Math.log10(Math.max(10, ...TRACE.firmware.map((r) => r.tbs)));
    const table = el("table");
    table.append(el("tr", {}, el("th", {}, "Region"), el("th", {}, "From"), el("th", {}, "Blocks run"), el("th", {}, "")));
    for (const region of TRACE.firmware) {
      table.append(el("tr", {class: region.name === "Kernel" ? "kernel" : ""},
        el("td", {}, region.name),
        el("td", {class: "mono"}, hex(region.start)),
        el("td", {class: "mono num"}, region.tbs.toLocaleString("en")),
        el("td", {class: "barcell"}, el("div", {class: "bar", style: `width:${100 * Math.log10(Math.max(1, region.tbs)) / top}%`}))));
    }
    box.append(el("h3", {}, "Before the kernel: firmware"),
               el("p", {class: "muted"}, "Translation blocks run per region (a block is a run of instructions up to a jump), in a second recording without the kernel filter. Log-scale bars."),
               table);
  }

  // --------------------------------------------------------------------------------- outputs

  const vga = document.getElementById("vga");
  for (let row = 0; row < 25; row++) {
    const line = el("div");
    for (let col = 0; col < 80; col++) {
      const cell = TRACE.vga[row * 80 + col] || 0;
      const code = cell & 0xff;
      const attr = cell >> 8;
      const ch = code >= 0x20 && code < 0x7f ? String.fromCharCode(code) : (code ? "·" : " ");
      line.append(el("span", {style: `color:${CGA[attr & 15]};background:${CGA[(attr >> 4) & 7]}`}, ch));
    }
    vga.append(line);
  }
  document.getElementById("com1").textContent = TRACE.com1;

  // -------------------------------------------------------------------------------- timeline

  const canvas = document.getElementById("timeline");
  const tip = document.getElementById("timeline-tip");
  const ctx = canvas.getContext("2d");
  const view = {x0: 0, x1: total};
  let cursor = 0;
  let width = 0;
  const height = (maxDepth + 2) * ROW;

  function colors() {
    const css = getComputedStyle(document.documentElement);
    const v = (name) => css.getPropertyValue(name).trim();
    return {ours: v("--code"), lib: v("--line"), loop: v("--accent"), text: v("--fg"), muted: v("--muted"),
            cursor: v("--accent"), stack: v("--rodata"), bg: v("--bg")};
  }
  let palette = colors();

  function resize() {
    width = canvas.parentElement.clientWidth;
    const ratio = window.devicePixelRatio || 1;
    canvas.width = width * ratio;
    canvas.height = height * ratio;
    canvas.style.width = width + "px";
    canvas.style.height = height + "px";
    ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
    draw();
  }

  const xOf = (index) => (index - view.x0) / (view.x1 - view.x0) * width;
  const indexOf = (x) => view.x0 + x / width * (view.x1 - view.x0);

  function draw() {
    ctx.clearRect(0, 0, width, height);
    ctx.font = "11px " + getComputedStyle(document.body).getPropertyValue("--mono");
    ctx.textBaseline = "middle";
    const onStack = new Set(stackAt(cursor));
    const marked = new Set();  // depth/pixel columns that already hold a mark for narrow calls
    for (const span of spans) {
      if (span.end <= view.x0 || span.start >= view.x1) continue;
      const x = Math.max(0, xOf(span.start));
      const w = Math.min(width, xOf(span.end)) - x;
      if (w < 0.3) {
        // Too narrow to draw: one 1 px mark per pixel column and depth, so busy areas do not look empty.
        const column = Math.floor(x), key = span.depth * 100000 + column;
        if (isCall(span) && !marked.has(key)) {
          marked.add(key);
          ctx.fillStyle = palette.lib;
          ctx.fillRect(column, span.depth * ROW + 1, 1, ROW - 2);
        }
        continue;
      }
      if (isCall(span)) {
        const fn = functionsByAddress.get(span.fn);
        ctx.fillStyle = onStack.has(span) ? palette.stack : fn && isOurs(fn) ? palette.ours : palette.lib;
        ctx.fillRect(x, span.depth * ROW + 1, Math.max(w - 0.5, 0.5), ROW - 2);
        if (w > 28) {
          ctx.fillStyle = palette.text;
          ctx.fillText(clip(name(span.fn), w - 6), x + 3, span.depth * ROW + ROW / 2);
        }
      } else {
        // A loop: a strip at the top of the row below its function, labelled with its repeat count.
        const y = (span.depth + 1) * ROW;
        ctx.fillStyle = palette.loop;
        ctx.fillRect(x, y, Math.max(w, 1), 3);
        if (w > 22) {
          ctx.fillStyle = palette.loop;
          ctx.fillText("×" + span.repeat, x + 2, y + 9);
        }
      }
    }
    const cx = xOf(cursor + 0.5);
    ctx.fillStyle = palette.cursor;
    ctx.fillRect(Math.round(cx) - 1, 0, 2, height);
  }

  const clipCache = new Map();
  function clip(text, room) {
    if (ctx.measureText(text).width <= room) return text;
    const key = text + "|" + Math.round(room);
    if (clipCache.has(key)) return clipCache.get(key);
    let lo = 0, hi = text.length;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (ctx.measureText(text.slice(0, mid) + "…").width <= room) lo = mid; else hi = mid - 1;
    }
    const result = lo ? text.slice(0, lo) + "…" : "";
    if (clipCache.size > 5000) clipCache.clear();
    clipCache.set(key, result);
    return result;
  }

  function spanAt(x, y) {
    const index = indexOf(x);
    const row = Math.floor(y / ROW);
    return calls.find((s) => s.depth === row && s.start <= index && index < s.end) || null;
  }

  function zoomTo(x0, x1) {
    const span = Math.max(20, x1 - x0);
    const middle = (x0 + x1) / 2;
    view.x0 = Math.max(0, middle - span / 2);
    view.x1 = Math.min(total, view.x0 + span);
    view.x0 = Math.max(0, view.x1 - span);
    draw();
  }

  canvas.addEventListener("wheel", (event) => {
    if (!event.ctrlKey && !event.shiftKey) return;  // a plain wheel scrolls the page
    event.preventDefault();
    const at = indexOf(event.offsetX);
    const factor = event.deltaY > 0 ? 1.25 : 0.8;
    zoomTo(at - (at - view.x0) * factor, at + (view.x1 - at) * factor);
  }, {passive: false});

  let drag = null;
  canvas.addEventListener("mousedown", (event) => { drag = {x: event.offsetX, x0: view.x0, x1: view.x1, moved: false}; });
  window.addEventListener("mouseup", (event) => {
    if (drag && !drag.moved && event.target === canvas) setCursor(Math.floor(indexOf(event.offsetX)));
    drag = null;
  });
  canvas.addEventListener("mousemove", (event) => {
    if (drag) {
      const dx = event.offsetX - drag.x;
      if (Math.abs(dx) > 3) drag.moved = true;
      if (drag.moved) {
        const shift = -dx / width * (drag.x1 - drag.x0);
        const clamped = Math.max(-drag.x0, Math.min(total - drag.x1, shift));
        view.x0 = drag.x0 + clamped;
        view.x1 = drag.x1 + clamped;
        draw();
      }
    }
    const span = spanAt(event.offsetX, event.offsetY);
    if (!span) { tip.hidden = true; return; }
    tip.hidden = false;
    tip.textContent = `${name(span.fn)}\n${span.instructions.toLocaleString("en")} instructions` +
      (span.end - span.start !== span.instructions ? ` (${(span.end - span.start).toLocaleString("en")} shown)` : "");
    tip.style.left = Math.min(event.offsetX + 12, width - 260) + "px";
    tip.style.top = event.offsetY + 14 + "px";
  });
  canvas.addEventListener("mouseleave", () => { tip.hidden = true; });
  canvas.addEventListener("dblclick", (event) => {
    const span = spanAt(event.offsetX, event.offsetY);
    if (span) zoomTo(span.start - (span.end - span.start) * 0.05, span.end + (span.end - span.start) * 0.05);
  });

  // ------------------------------------------------------------------------- cursor and state

  const slider = document.getElementById("go-slider");
  slider.max = total - 1;
  const marker = el("div", {class: "pc-marker"});
  document.getElementById("sections").append(marker);
  const {start: kStart, end: kEnd} = FACTS.kernel_range;

  function setCursor(index, {follow = true} = {}) {
    cursor = Math.max(0, Math.min(total - 1, index));
    slider.value = cursor;
    if (follow && (cursor < view.x0 || cursor >= view.x1)) {
      const span = view.x1 - view.x0;
      zoomTo(cursor - span / 2, cursor + span / 2);
    } else {
      draw();
    }
    showState();
  }

  function showState() {
    const pc = pcs[cursor];
    const fnAddress = functionOfPc.get(pc);
    const fn = functionsByAddress.get(fnAddress);
    const offset = fn ? pc - fn.address : 0;
    document.getElementById("position").textContent =
      `${(cursor + 1).toLocaleString("en")} / ${total.toLocaleString("en")} shown · instruction ` +
      `${(realBefore(cursor) + 1).toLocaleString("en")} of ${TRACE.instructions.toLocaleString("en")} · ` +
      `PC ${hex(pc)} · ${fn ? fn.name : "?"}${offset ? "+0x" + offset.toString(16) : ""}`;

    const list = document.getElementById("stack");
    list.replaceChildren();
    for (const span of stackAt(cursor)) {
      if (isCall(span)) {
        list.append(el("li", {onclick: () => zoomTo(span.start, span.end)},
          span.kind === "interrupt" ? el("span", {class: "muted"}, "interrupt: ") : null,
          el("span", {class: "mono"}, name(span.fn)),
          el("span", {class: "muted"}, `  ${span.instructions.toLocaleString("en")} instructions`)));
      } else {
        list.append(el("li", {class: "loop", onclick: () => zoomTo(span.start, span.end)},
          `loop ×${span.repeat}: first iteration shown`));
      }
    }

    if (fnAddress !== undefined) {
      if (shownFunction !== fnAddress) showFunction(fnAddress, {highlight: pc});
      else markInstruction(pc);
      document.querySelectorAll(".tree .fn.current").forEach((n) => n.classList.remove("current"));
      document.querySelectorAll(`.tree .fn[data-address="${fnAddress}"]`).forEach((n) => n.classList.add("current"));
    }
    marker.style.left = `${100 * (pc - kStart) / (kEnd - kStart)}%`;
  }

  // ----------------------------------------------------------------------------------- controls

  let playing = null;
  function stop() {
    if (playing) cancelAnimationFrame(playing.frame);
    playing = null;
    document.getElementById("go-play").textContent = "▶ Play";
  }
  function play() {
    if (playing) { stop(); return; }
    if (cursor >= total - 1) setCursor(0);
    playing = {last: performance.now(), carry: 0, frame: 0};
    document.getElementById("go-play").textContent = "⏸ Pause";
    const tick = (now) => {
      if (!playing) return;
      const rate = Number(document.getElementById("go-speed").value);
      playing.carry += (now - playing.last) / 1000 * rate;
      playing.last = now;
      const steps = Math.floor(playing.carry);
      if (steps) {
        playing.carry -= steps;
        setCursor(cursor + steps);
        if (cursor >= total - 1) { stop(); return; }
      }
      playing.frame = requestAnimationFrame(tick);
    };
    playing.frame = requestAnimationFrame(tick);
  }

  const nextCall = () => {
    const next = callStarts.find((s) => s > cursor);
    if (next !== undefined) setCursor(next);
  };
  const stepOut = () => {
    const inner = stackAt(cursor).filter(isCall).pop();
    if (inner) setCursor(inner.end);
  };

  document.getElementById("go-start").addEventListener("click", () => setCursor(0));
  document.getElementById("go-prev").addEventListener("click", () => setCursor(cursor - 1));
  document.getElementById("go-next").addEventListener("click", () => setCursor(cursor + 1));
  document.getElementById("go-play").addEventListener("click", play);
  document.getElementById("go-call").addEventListener("click", nextCall);
  document.getElementById("go-out").addEventListener("click", stepOut);
  document.getElementById("go-fit").addEventListener("click", () => zoomTo(0, total));
  slider.addEventListener("input", () => setCursor(Number(slider.value)));
  // Keys only while the focus is in the replay section, so the page keeps Space, Home and arrows.
  const section = document.getElementById("replay");
  section.addEventListener("keydown", (event) => {
    const tag = event.target.tagName;
    if (tag === "SELECT" || (tag === "INPUT" && event.target.type !== "range")) return;
    if (tag === "BUTTON" && event.key === " ") return;  // Space presses the focused button
    const keys = {
      ArrowRight: () => (event.shiftKey ? nextCall() : setCursor(cursor + 1)),
      ArrowLeft: () => setCursor(cursor - 1),
      ArrowUp: stepOut,
      Home: () => setCursor(0),
      " ": play,
    };
    if (keys[event.key]) { event.preventDefault(); keys[event.key](); }
  });
  window.addEventListener("resize", resize);
  window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => { palette = colors(); draw(); });

  resize();
  setCursor(0);
}

initReplay();
