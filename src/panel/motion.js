const reduce = matchMedia("(prefers-reduced-motion: reduce)"),
  quint = "cubic-bezier(.22,1,.36,1)",
  quart = "cubic-bezier(.25,1,.5,1)",
  slide = "cubic-bezier(.32,.72,0,1)";
const $all = (s) => [...document.querySelectorAll(s)];
let keyboard = false;
function animate(el, frames, ms = 240, delay = 0, easing = quint) {
  if (!el || reduce.matches || keyboard) return;
  return el.animate(frames, {
    duration: ms,
    delay: delay,
    easing,
    fill: "backwards",
  });
}
function stopMotion() {
  document.getAnimations().forEach((a) => {
    if (a instanceof Animation && !a.transitionProperty) a.cancel();
  });
}
function sweep(el, axis = "y", amount = 12, lag = 0, ms = 245) {
  const move = (n) => `translate${axis.toUpperCase()}(${n}px)`;
  animate(
    el,
    [
      { opacity: 0, transform: move(amount), filter: `url(#blur${axis}3)` },
      { offset: 0.5, opacity: 0.65, filter: `url(#blur${axis}2)` },
      { offset: 0.83, opacity: 1, filter: `url(#blur${axis}1)` },
      { opacity: 1, transform: move(0), filter: "none" },
    ],
    ms,
    lag,
  );
}
function rollDigits() {
  const matrix = $(".matrix");
  if (!matrix) return;
  const ns = matrix.namespaceURI;
  let prev = -20,
    group,
    index = -1;
  const cols = new Map();
  for (const node of [...matrix.children]) {
    const x = +node.getAttribute("cx");
    if (!cols.has(x)) {
      if (x - prev > 5) {
        group = document.createElementNS(ns, "g");
        matrix.append(group);
        index++;
        sweep(group, "y", index % 2 ? 14 : -14, 60 + index * 35, 290);
      }
      cols.set(x, group);
      prev = x;
    }
    cols.get(x).append(node);
  }
}
function arrive(k, old) {
  if (reduce.matches || keyboard) return;
  const intro = k === "open",
    changed = old.page !== page,
    back = page < old.page,
    base = intro ? 70 : 0,
    turn = k === "compact" || k === "settings" || old.compact !== compact;
  if (intro) {
    const shell = $(".shell");
    shell.style.transformOrigin = win ? "72% 100%" : "65% 0%";
    animate(
      shell,
      [
        {
          opacity: 0,
          transform: `translateY(${win ? 18 : -18}px) scale(.93)`,
          filter: "url(#blury3)",
        },
        { opacity: 0.9, filter: "url(#blury1)", offset: 0.7 },
        { opacity: 1, transform: "none", filter: "none" },
      ],
      290,
      0,
      slide,
    );
    $all(".brand svg path").forEach((el, i) =>
      sweep(el, "x", i ? 38 : -38, 60, 280),
    );
  }
  if (turn && !intro) {
    const shell = $(".shell"),
      rect = shell.getBoundingClientRect();
    shell.style.transformOrigin = "0 0";
    animate(
      shell,
      [
        {
          transform: `translate(${old.rect.left - rect.left}px,${old.rect.top - rect.top}px) scale(${old.rect.width / rect.width},${old.rect.height / rect.height})`,
          opacity: 0.55,
          filter: "url(#blury2)",
        },
        { transform: "none", opacity: 1, filter: "none" },
      ],
      290,
      0,
      slide,
    );
  }
  if (k === "pause") {
    sweep($(".linkState"), "y", -7, 0, 180);
    sweep($("[data-go=pause]"), "y", 6, 0, 180);
    return;
  }
  if (changed && !turn) {
    sweep($(".panelBody"), "x", back ? -24 : 24, 0, 255);
    const marker = $(".railmark");
    animate(
      marker,
      [
        { transform: `translateX(${old.page * 100}%)`, filter: "url(#blurx2)" },
        { transform: `translateX(${page * 100}%)`, filter: "none" },
      ],
      210,
      0,
      quart,
    );
  }
  if (k.startsWith("group") && !changed)
    sweep($(".roster"), "x", group < old.group ? -18 : 18);
  if (k.startsWith("range") || k.startsWith("group")) {
    const key = k.startsWith("range") ? "range" : "group",
      last = old[key],
      next = key === "range" ? range : group;
    const bar = $(".views");
    if (bar && last !== next && !changed) {
      const pill = document.createElement("i");
      pill.setAttribute("aria-hidden", "true");
      pill.style.cssText = `position:absolute;pointer-events:none;inset:4px auto 4px 3px;width:${bar.querySelector("button").offsetWidth}px;background:#ff5b22;mask:var(--mesh);border-radius:6px`;
      bar.style.position = "relative";
      bar.append(pill);
      const a = animate(
        pill,
        [
          {
            opacity: 0.36,
            transform: `translateX(${last * (pill.offsetWidth + 2)}px)`,
            filter: "url(#blurx2)",
          },
          {
            opacity: 0,
            transform: `translateX(${next * (pill.offsetWidth + 2)}px)`,
            filter: "none",
          },
        ],
        215,
      );
      if (a) a.onfinish = a.oncancel = () => pill.remove();
    }
  }
  if (settings) {
    $all(".setting,.done").forEach((el, i) => sweep(el, "y", 12, 35 * i));
    return;
  }
  if (!changed && !turn && !intro && k.startsWith("page")) return;
  if (intro || turn || changed) {
    rollDigits();
    sweep($(".rate"), "y", 10, base + 50);
    $all(
      ".summary button,.trio>div,.events .split,.countdown,.orbitList>*",
    ).forEach((el, i) => sweep(el, "y", 10, base + 45 + Math.min(i, 4) * 35));
    $all(".roster details,.line")
      .slice(0, 5)
      .forEach((el, i) => sweep(el, "y", 10, base + 60 + i * 36, 230));
  }
  $all(".track i,.rail i.on").forEach((el, i) => {
    el.style.transformOrigin = "left";
    animate(
      el,
      [
        { transform: "scaleX(.08)", filter: "url(#blurx2)" },
        { transform: "scaleX(1)", filter: "none" },
      ],
      290,
      base + 80 + i * 40,
    );
  });
  $all(".column").forEach((el, i) =>
    animate(
      el,
      [
        { transform: "scaleY(.04)", opacity: 0.25, filter: "url(#blury2)" },
        { transform: "scaleY(1)", opacity: 1, filter: "none" },
      ],
      235,
      base + Math.min(i * 3, 180),
    ),
  );
  animate(
    $(".stroke"),
    [
      { strokeDasharray: "1", strokeDashoffset: 1 },
      { strokeDasharray: "1", strokeDashoffset: 0 },
    ],
    500,
    base,
    quart,
  );
  animate($(".tip"), [{ opacity: 0 }, { opacity: 1 }], 180, base + 275);
  animate(
    $(".graphButton .reveal"),
    [{ clipPath: "inset(0 100% 0 0)" }, { clipPath: "inset(0 -4px 0 0)" }],
    500,
    base,
    quart,
  );
  $all(".dial>svg,.summary button>svg:first-child").forEach((el) => {
    el.style.transformOrigin = "center";
    animate(
      el,
      [
        {
          transform: "rotate(-56deg) scale(.83)",
          opacity: 0.35,
          filter: "url(#blurx1)",
        },
        { transform: "rotate(0) scale(1)", opacity: 1, filter: "none" },
      ],
      290,
      base + 60,
    );
  });
  $all(".dial svg path").forEach((el, i) =>
    animate(el, [{ opacity: 0.05 }, { opacity: 1 }], 160, base + i * 6),
  );
  sweep($(".center"), "y", 15, 90);
  $all(".roster circle[pathLength]")
    .slice(0, 5)
    .forEach((el, i) =>
      animate(
        el,
        [
          { strokeDasharray: "0 100" },
          { strokeDasharray: el.getAttribute("stroke-dasharray") },
        ],
        285,
        40 + i * 32,
      ),
    );
}
