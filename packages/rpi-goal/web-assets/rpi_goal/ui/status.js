const y = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="5"/><circle cx="12" cy="12" r="1"/></svg>';
function d(t, e, i) {
  return (document.documentElement.lang || navigator.language || "").toLowerCase().startsWith("zh") ? e : i;
}
let m = !1;
function b(t) {
  if (m) return;
  m = !0;
  const e = o("link");
  e.rel = "stylesheet", e.href = t, document.head.appendChild(e);
}
function o(t, e, i) {
  const n = document.createElement(t);
  return e && (n.className = e), i !== void 0 && (n.textContent = i), n;
}
function w(t, e, i) {
  const n = o("div", `rpi-ext-panel rpi-ext-panel-${e}`);
  n.dataset.extensionPanel = e, n.hidden = !0;
  const r = o("div", "rpi-ext-panel-card");
  r.setAttribute("role", "dialog"), r.setAttribute("aria-modal", "false"), r.setAttribute("aria-label", i);
  const u = o("div", "rpi-ext-panel-head");
  u.appendChild(o("strong", "rpi-ext-panel-title", i));
  const s = o("button", "icon-button rpi-ext-panel-close");
  s.type = "button", s.textContent = "×", s.addEventListener("click", () => a()), u.appendChild(s);
  const c = o("div", "rpi-ext-panel-body");
  r.append(u, c), n.appendChild(r), document.body.appendChild(n);
  const p = (g) => {
    g.target === n && a();
  }, l = (g) => {
    g.key === "Escape" && !n.hidden && a();
  };
  n.addEventListener("pointerdown", p), document.addEventListener("keydown", l);
  function f() {
    n.hidden = !1, s.focus();
  }
  function a() {
    n.hidden = !0;
  }
  function v(g) {
    c.replaceChildren(g);
  }
  function h() {
    n.removeEventListener("pointerdown", p), document.removeEventListener("keydown", l), n.remove();
  }
  return { show: f, hide: a, setContent: v, dispose: h };
}
function x(t, e) {
  let i = !1, n = "", r = 0;
  const u = () => {
    const c = t.getSessionId?.() ?? "";
    if (!c || !t.readCommand) {
      n && (n = "", e(""));
      return;
    }
    if (c === n) return;
    n = c;
    const p = ++r;
    e(c).catch(() => {
      !i && p === r && e(c).catch(() => {
      });
    });
  };
  document.addEventListener("rpi-web-session-change", u);
  const s = window.setInterval(u, 1e3);
  return u(), () => {
    i = !0, document.removeEventListener("rpi-web-session-change", u), window.clearInterval(s);
  };
}
function C(t, e) {
  return t.readCommand ? t.readCommand("get_session_branch", {
    customTypes: e,
    order: "oldestFirst"
  }).then(
    (i) => Array.isArray(i?.entries) ? i.entries : []
  ) : Promise.resolve([]);
}
const k = {
  active: ["进行中", "active"],
  paused: ["已暂停", "paused"],
  blocked: ["受阻", "blocked"],
  waiting: ["等待中", "waiting"],
  usage_limited: ["用量受限", "usage limited"],
  budget_limited: ["预算受限", "budget limited"],
  complete: ["已完成", "complete"]
};
function $(t, e) {
  const i = k[e];
  return i ? d(t, i[0], i[1]) : e;
}
function L(t) {
  switch (t) {
    case "active":
      return "●";
    case "paused":
      return "‖";
    case "waiting":
      return "…";
    case "blocked":
      return "!";
    case "complete":
      return "✓";
    default:
      return "○";
  }
}
function A(t) {
  if (!t || typeof t != "object") return {};
  const e = t, i = e.active && typeof e.active == "object" ? e.active : null, n = Array.isArray(e.archived) ? e.archived.slice(-10).filter((r) => !!(r && typeof r == "object")) : [];
  return { active: i, archived: n };
}
function E(t, e) {
  const i = [], n = typeof e.turnsUsed == "number" ? e.turnsUsed : 0;
  if (typeof e.maxTurns == "number" ? i.push(d(t, `轮次 ${n}/${e.maxTurns}`, `turns ${n}/${e.maxTurns}`)) : i.push(d(t, `轮次 ${n}（不限）`, `turns ${n} (unlimited)`)), typeof e.tokenBudget == "number" && i.push(
    d(
      t,
      `令牌 ${e.tokensUsed ?? 0}/${e.tokenBudget}`,
      `tokens ${e.tokensUsed ?? 0}/${e.tokenBudget}`
    )
  ), typeof e.deadlineMs == "number") {
    const r = e.deadlineMs - Date.now();
    i.push(
      r <= 0 ? d(t, "时间已到", "time is up") : d(t, `剩余 ${Math.ceil(r / 6e4)} 分钟`, `${Math.ceil(r / 6e4)} min left`)
    );
  }
  return i.join(" · ");
}
function S(t) {
  b("/extensions/rpi-goal/ui/style.css");
  const e = w(
    t,
    "goal",
    d(t, "Goal · 当前会话", "Goal · Current session")
  ), i = t.registerToolbar({
    id: "goal-status",
    title: d(t, "查看当前会话的 Goal 执行情况", "View current Goal progress"),
    icon: y,
    order: 11,
    onPress: () => {
      e.show(), r(t.getSessionId?.() ?? "");
    }
  });
  let n = "";
  async function r(s) {
    if (n = s, !s || !t.readCommand) {
      t.setToolbarBadge?.("goal-status", ""), e.setContent(
        o(
          "p",
          "rpi-ext-panel-empty",
          d(t, "当前没有打开的会话。", "No active session.")
        )
      );
      return;
    }
    const c = await C(t, ["goal-state"]);
    if (n !== s) return;
    const p = A(c[c.length - 1]?.data), l = p.active, f = typeof l?.status == "string" ? l.status : "";
    t.setToolbarBadge?.("goal-status", f ? L(f) : "");
    const a = o("div", "rpi-ext-goal");
    if (!l)
      a.appendChild(
        o(
          "p",
          "rpi-ext-panel-empty",
          d(
            t,
            "当前会话没有活动目标。用 /goal <目标> 启动。",
            "No active goal. Start one with /goal <objective>."
          )
        )
      );
    else {
      a.appendChild(
        o(
          "h3",
          "rpi-ext-goal-title",
          typeof l.title == "string" ? l.title : "(untitled)"
        )
      ), a.appendChild(
        o(
          "p",
          `rpi-ext-goal-status is-${f || "unknown"}`,
          f ? $(t, f) : "unknown"
        )
      );
      const v = typeof l.notes == "string" ? l.notes.trim() : "";
      a.appendChild(
        o(
          "p",
          "rpi-ext-goal-notes",
          v || d(t, "（无备注）", "(no notes)")
        )
      ), a.appendChild(o("p", "rpi-ext-panel-summary", E(t, l)));
    }
    p.archived.length && a.appendChild(
      o(
        "p",
        "rpi-ext-goal-archived",
        d(t, `历史目标：${p.archived.length}`, `Archived: ${p.archived.length}`)
      )
    ), a.appendChild(
      o(
        "p",
        "rpi-ext-panel-hint",
        d(
          t,
          "只读概览；使用 /goal status、/goal pause 或 /goal resume 管理目标。",
          "Read-only overview; use /goal status, /goal pause or /goal resume to manage it."
        )
      )
    ), e.setContent(a);
  }
  const u = x(t, (s) => r(s));
  return () => {
    u(), i(), e.dispose();
  };
}
export {
  S as register
};
