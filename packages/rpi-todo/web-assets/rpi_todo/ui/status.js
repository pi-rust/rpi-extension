const y = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 11l3 3L22 4"/><path d="M21 12v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11"/></svg>';
function g(t, n, o) {
  return (document.documentElement.lang || navigator.language || "").toLowerCase().startsWith("zh") ? n : o;
}
let x = !1;
function C(t) {
  if (x) return;
  x = !0;
  const n = r("link");
  n.rel = "stylesheet", n.href = t, document.head.appendChild(n);
}
function r(t, n, o) {
  const e = document.createElement(t);
  return n && (e.className = n), o !== void 0 && (e.textContent = o), e;
}
function w(t, n, o) {
  const e = r("div", `rpi-ext-panel rpi-ext-panel-${n}`);
  e.dataset.extensionPanel = n, e.hidden = !0;
  const s = r("div", "rpi-ext-panel-card");
  s.setAttribute("role", "dialog"), s.setAttribute("aria-modal", "false"), s.setAttribute("aria-label", o);
  const i = r("div", "rpi-ext-panel-head");
  i.appendChild(r("strong", "rpi-ext-panel-title", o));
  const a = r("button", "icon-button rpi-ext-panel-close");
  a.type = "button", a.textContent = "×", a.addEventListener("click", () => p()), i.appendChild(a);
  const d = r("div", "rpi-ext-panel-body");
  s.append(i, d), e.appendChild(s), document.body.appendChild(e);
  const u = (l) => {
    l.target === e && p();
  }, m = (l) => {
    l.key === "Escape" && !e.hidden && p();
  };
  e.addEventListener("pointerdown", u), document.addEventListener("keydown", m);
  function c() {
    e.hidden = !1, a.focus();
  }
  function p() {
    e.hidden = !0;
  }
  function f(l) {
    d.replaceChildren(l);
  }
  function h() {
    e.removeEventListener("pointerdown", u), document.removeEventListener("keydown", m), e.remove();
  }
  return { show: c, hide: p, setContent: f, dispose: h };
}
function b(t, n) {
  let o = !1, e = "", s = 0;
  const i = () => {
    const d = t.getSessionId?.() ?? "";
    if (!d || !t.readCommand) {
      e && (e = "", n(""));
      return;
    }
    if (d === e) return;
    e = d;
    const u = ++s;
    n(d).catch(() => {
      !o && u === s && n(d).catch(() => {
      });
    });
  };
  document.addEventListener("rpi-web-session-change", i);
  const a = window.setInterval(i, 1e3);
  return i(), () => {
    o = !0, document.removeEventListener("rpi-web-session-change", i), window.clearInterval(a);
  };
}
function k(t, n) {
  return t.readCommand ? t.readCommand("get_session_branch", {
    customTypes: n,
    order: "oldestFirst"
  }).then(
    (o) => Array.isArray(o?.entries) ? o.entries : []
  ) : Promise.resolve([]);
}
function E(t) {
  const n = t ?? {};
  return Array.isArray(n.todos) ? n.todos.slice(0, 200).flatMap((o) => {
    if (!o || typeof o != "object") return [];
    const e = o, s = typeof e.text == "string" ? e.text.trim() : "";
    if (!s) return [];
    const i = e.done === !0 || e.status === "completed" || e.status === "done", a = !i && e.status === "in_progress";
    return [
      {
        id: typeof e.id == "number" ? e.id : 0,
        text: s.slice(0, 2e3),
        done: i,
        inProgress: a
      }
    ];
  }) : [];
}
function T(t) {
  C("/extensions/rpi-todo/ui/style.css");
  const n = g(t, "查看当前会话的 To Do 进展", "View current To Do progress"), o = w(
    t,
    "todo",
    g(t, "To Do · 当前会话", "To Do · Current session")
  ), e = t.registerToolbar({
    id: "todo-status",
    title: n,
    icon: y,
    order: 10,
    onPress: () => {
      o.show(), i(t.getSessionId?.() ?? "");
    }
  });
  let s = "";
  async function i(d) {
    if (s = d, !d || !t.readCommand) {
      t.setToolbarBadge?.("todo-status", ""), o.setContent(
        r(
          "p",
          "rpi-ext-panel-empty",
          g(t, "当前没有打开的会话。", "No active session.")
        )
      );
      return;
    }
    const u = await k(t, ["todo-state"]);
    if (s !== d) return;
    const m = u[u.length - 1], c = E(m?.data), p = c.filter((h) => h.done).length;
    t.setToolbarBadge?.("todo-status", c.length ? `${p}/${c.length}` : "");
    const f = r("div", "rpi-ext-todo");
    if (f.appendChild(
      r(
        "p",
        "rpi-ext-panel-summary",
        g(t, `已完成 ${p} / ${c.length} 项`, `${p} of ${c.length} completed`)
      )
    ), !c.length)
      f.appendChild(
        r(
          "p",
          "rpi-ext-panel-empty",
          g(
            t,
            "当前会话还没有任务。让助手使用 todo 工具添加任务。",
            "No tasks yet. Ask the assistant to use the todo tool."
          )
        )
      );
    else {
      const h = r("ul", "rpi-ext-todo-list");
      for (const l of c) {
        const v = r(
          "li",
          `rpi-ext-todo-item${l.done ? " is-done" : l.inProgress ? " is-progress" : ""}`
        );
        v.appendChild(
          r(
            "span",
            "rpi-ext-todo-mark",
            l.done ? "✓" : l.inProgress ? "•" : "○"
          )
        ), v.appendChild(r("span", "rpi-ext-todo-text", l.text)), h.appendChild(v);
      }
      f.appendChild(h);
    }
    o.setContent(f);
  }
  const a = b(t, (d) => i(d));
  return () => {
    a(), e(), o.dispose();
  };
}
export {
  T as register
};
