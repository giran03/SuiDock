(() => {
  const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  const $ = (s, r = document) => r.querySelector(s);
  const $$ = (s, r = document) => Array.from(r.querySelectorAll(s));
  const el = (tag, cls, html) => {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (html != null) n.innerHTML = html;
    return n;
  };
  const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);

  /* ---------- Segmented controls with a gliding pill ---------- */
  function placePill(seg) {
    let pill = $(".pill", seg);
    if (!pill) { pill = el("span", "pill"); seg.prepend(pill); }
    const on = $('button[aria-pressed="true"]', seg);
    if (!on) return;
    pill.style.left = on.offsetLeft + "px";
    pill.style.width = on.offsetWidth + "px";
  }

  /* ---------- Playground dock ---------- */
  const dock = $("#dock");
  const stage = $("#stage");
  const tip = $("#tip");
  const state = { style: "liquid", shape: "floating", size: "m", hover: "magnify", edge: "bottom" };

  function applyDock() {
    dock.className = "dock";
    if (state.style !== "liquid") dock.classList.add("style-" + state.style);
    if (state.shape !== "floating") dock.classList.add("shape-" + state.shape);
    if (state.size !== "m") dock.classList.add("size-" + state.size);
    if (state.edge === "top") dock.classList.add("top");
    if ($("#pulse-toggle").getAttribute("aria-pressed") === "true") dock.classList.add("pulse");
    resetTiles();
  }

  $$(".seg").forEach((seg) => {
    const key = seg.dataset.ctl;
    $$("button", seg).forEach((b) => {
      b.addEventListener("click", () => {
        $$("button", seg).forEach((x) => x.setAttribute("aria-pressed", String(x === b)));
        placePill(seg);
        if (key) { state[key] = b.dataset.v; applyDock(); }
      });
    });
  });
  const placeAll = () => $$(".seg").forEach(placePill);
  window.addEventListener("resize", placeAll);
  document.fonts && document.fonts.ready.then(placeAll);
  placeAll();

  $("#pulse-toggle").addEventListener("click", (e) => {
    const b = e.currentTarget;
    b.setAttribute("aria-pressed", String(b.getAttribute("aria-pressed") !== "true"));
    applyDock();
  });

  // Hover effects on app tiles.
  const tiles = $$("#apps .tile");
  function resetTiles() { tiles.forEach((t) => { t.style.transform = ""; }); }
  const apps = $("#apps");
  const sign = () => (state.edge === "top" ? 1 : -1);
  apps.addEventListener("mousemove", (e) => {
    if (reduce && state.hover !== "magnify") return;
    tiles.forEach((t, i) => {
      const r = t.getBoundingClientRect();
      const cx = r.left + r.width / 2;
      const d = (e.clientX - cx) / r.width; // distance in tiles
      const near = Math.max(0, 1 - Math.abs(d) / 2.2);
      const hit = Math.abs(d) < 0.5;
      switch (state.hover) {
        case "magnify": t.style.transform = `scale(${(1 + 0.55 * near * near).toFixed(3)})`; break;
        case "lift": t.style.transform = hit ? `translateY(${sign() * 10}px)` : ""; break;
        case "wave": t.style.transform = `translateY(${(sign() * 12 * near * near).toFixed(1)}px)`; break;
        case "jelly": t.style.transform = hit ? "scale(1.18, 0.88)" : ""; break;
        case "tilt": {
          const ry = Math.max(-1, Math.min(1, d)) * 28;
          t.style.transform = hit ? `perspective(200px) rotateY(${ry.toFixed(1)}deg) rotateX(${sign() * -12}deg) scale(1.08)` : "";
          break;
        }
      }
    });
  });
  apps.addEventListener("mouseleave", resetTiles);
  tiles.forEach((t) => t.addEventListener("click", () => {
    t.animate([{ transform: t.style.transform || "none" }, { transform: `translateY(${sign() * 14}px)` }, { transform: t.style.transform || "none" }], { duration: reduce ? 0 : 420, easing: "cubic-bezier(.2,.8,.2,1)" });
    tiles.forEach((x) => x.classList.toggle("active", x === t));
    t.classList.add("run");
  }));

  // Tooltips.
  $$("[data-tip]", dock).forEach((n) => {
    n.addEventListener("mouseenter", () => {
      const s = stage.getBoundingClientRect();
      const r = n.getBoundingClientRect();
      tip.textContent = n.dataset.tip;
      tip.style.left = r.left - s.left + r.width / 2 + "px";
      const top = state.edge === "top";
      tip.style.top = (top ? r.bottom - s.top + 14 : r.top - s.top - 40) + "px";
      tip.classList.add("show");
    });
    n.addEventListener("mouseleave", () => tip.classList.remove("show"));
  });

  // Live clock and a gently changing CPU reading (sample data).
  const pad = (n) => String(n).padStart(2, "0");
  function tick() {
    const d = new Date();
    $("#clock").textContent = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
    $("#date").textContent = d.toLocaleDateString("en-GB", { weekday: "short", day: "numeric", month: "short" }).replace(",", "");
  }
  tick();
  setInterval(tick, 15000);
  let cpu = 12;
  setInterval(() => { cpu = Math.max(3, Math.min(38, cpu + Math.round((Math.random() - 0.5) * 8))); $("#cpu").textContent = cpu + "%"; }, 2200);

  /* ---------- Pulse bars ---------- */
  const bars = $("#bars");
  for (let i = 0; i < 28; i++) {
    const b = el("i");
    b.style.animationDelay = (-(i * 137) % 1000) + "ms";
    b.style.animationDuration = 600 + ((i * 211) % 500) + "ms";
    bars.appendChild(b);
  }

  /* ---------- Command Bar demo ---------- */
  const PREFIXES = [
    ["=", "Calculator", "=128*4"], [")", "Time and dates", ")"], [">", "Commands", ">"], ["<", "Open windows", "<"],
    [":", "Registry", ":"], ["$", "Settings", "$"], ["??", "The web", "?? "], ["file ", "Files", "file report"],
    ["clip ", "Clipboard history", "clip "], ["bm ", "Bookmarks", "bm "], ["svc ", "Services", "svc "],
    ["rdp ", "Remote Desktop hosts", "rdp "], ["script ", "Your own commands", "script "],
  ];
  const SAMPLE = {
    ")": [["schedule", "14:32 · Saturday 28 November", "Local time"], ["public", "23:32 in Tokyo", "World clocks"], ["event", "In 30 days: Monday 28 December", "Date maths"]],
    ">": [["lock", "Lock", "System command"], ["bedtime", "Sleep", "System command"], ["restart_alt", "Restart", "System command"]],
    "<": [["public", "Release notes — Browser", "Window"], ["code", "main.rs — Code editor", "Window"], ["terminal", "Terminal", "Window"]],
    ":": [["account_tree", "HKEY_CURRENT_USER\\Software", "Registry key"], ["account_tree", "HKEY_LOCAL_MACHINE\\SOFTWARE", "Registry key"]],
    "$": [["settings", "Display", "Settings"], ["settings", "Bluetooth & devices", "Settings"], ["settings", "Personalization", "Settings"]],
    "??": [["travel_explore", "Search the web", "Opens your browser on Enter"]],
    "file ": [["picture_as_pdf", "Q3-report.pdf", "Documents"], ["description", "report-draft.docx", "Downloads"], ["image", "report-chart.png", "Screenshots"]],
    "clip ": [["content_paste", "npm run build", "Copied 2 min ago"], ["content_paste", "#3ba7ff", "Copied 10 min ago"], ["content_paste", "Meeting moved to 15:00", "Copied 1 h ago"]],
    "bm ": [["bookmark", "Project board", "Bookmark"], ["bookmark", "Design system", "Bookmark"]],
    "svc ": [["dns", "Print Spooler", "Running"], ["dns", "Windows Update", "Stopped"]],
    "rdp ": [["computer", "build-server", "Remote Desktop host"], ["computer", "home-lab", "Remote Desktop host"]],
    "script ": [["play_arrow", "Deploy", "pwsh.exe -File deploy.ps1"], ["play_arrow", "Open notes folder", "explorer.exe"]],
  };
  const DEFAULT = [["apps", "Apps, Settings, files, windows", "Type to search"], ["content_paste", "Clipboard history", "clip"], ["bookmark", "Bookmarks", "bm"]];
  const input = $("#cmd-input");
  const res = $("#cmd-res");
  const chips = $("#prefixes");

  PREFIXES.forEach(([p, label, example]) => {
    const b = el("button", "chip", `<code>${esc(p.trim())}</code>${esc(label)}`);
    b.type = "button";
    b.addEventListener("click", () => { input.value = example; render(); input.focus(); });
    chips.appendChild(b);
  });

  // Small safe arithmetic parser (no eval): + - * / % ^ and parentheses.
  function calc(src) {
    const s = src.replace(/\s+/g, "").replace(/×/g, "*").replace(/÷/g, "/");
    let i = 0;
    const peek = () => s[i];
    function num() {
      const m = /^\d*\.?\d+(e[+-]?\d+)?/i.exec(s.slice(i));
      if (!m) throw 0;
      i += m[0].length;
      return parseFloat(m[0]);
    }
    function atom() {
      if (peek() === "-") { i++; return -atom(); }
      if (peek() === "+") { i++; return atom(); }
      if (peek() === "(") { i++; const v = expr(); if (peek() !== ")") throw 0; i++; return v; }
      return num();
    }
    function pow() { let v = atom(); if (peek() === "^") { i++; v = Math.pow(v, pow()); } return v; }
    function term() {
      let v = pow();
      while (peek() === "*" || peek() === "/" || peek() === "%") {
        const op = s[i++]; const r = pow();
        v = op === "*" ? v * r : op === "/" ? v / r : v % r;
      }
      return v;
    }
    function expr() {
      let v = term();
      while (peek() === "+" || peek() === "-") { const op = s[i++]; const r = term(); v = op === "+" ? v + r : v - r; }
      return v;
    }
    const v = expr();
    if (i !== s.length || !isFinite(v)) throw 0;
    return v;
  }

  function rows(list, q) {
    res.innerHTML = "";
    list.forEach(([icon, title, meta], i) => {
      const r = el("div", "row" + (i === 0 ? " sel" : ""), `<span class="ri ms">${esc(icon)}</span><div>${esc(title)}<small>${esc(meta)}</small></div>${i === 0 ? '<span class="meta">Enter</span>' : ""}`);
      r.style.animationDelay = i * 40 + "ms";
      res.appendChild(r);
    });
    $$(".chip", chips).forEach((c, idx) => c.setAttribute("aria-pressed", String(q != null && PREFIXES[idx][0] === q)));
  }

  function render() {
    const v = input.value;
    if (!v.trim()) return rows(DEFAULT, null);
    if (v.startsWith("=")) {
      const e = v.slice(1);
      let out;
      try { out = e.trim() ? calc(e) : null; } catch { out = undefined; }
      res.innerHTML = "";
      const r = el("div", "row big");
      r.innerHTML = out == null ? `…<small>Type a sum, for example 128*4</small>` :
        out === undefined ? `?<small>Not a sum SuiDock's calculator can read in this demo</small>` :
        `${esc(+out.toFixed(10))}<small>${esc(e)} · Enter copies the result</small>`;
      res.appendChild(r);
      $$(".chip", chips).forEach((c, idx) => c.setAttribute("aria-pressed", String(PREFIXES[idx][0] === "=")));
      return;
    }
    const hit = PREFIXES.map((p) => p[0]).sort((a, b) => b.length - a.length).find((p) => v.startsWith(p) || (p.endsWith(" ") && v === p.trim()));
    if (hit && SAMPLE[hit]) {
      const term = v.slice(hit.length).trim().toLowerCase();
      const list = SAMPLE[hit].filter((x) => !term || x[1].toLowerCase().includes(term) || hit === "file " || hit === "??");
      return rows(list.length ? list : [["search_off", "No sample results", "This demo has a few sample rows only"]], hit);
    }
    const all = Object.values(SAMPLE).flat().filter((x) => x[1].toLowerCase().includes(v.toLowerCase()));
    rows(all.length ? all.slice(0, 4) : [["travel_explore", `Search the web for “${v}”`, "Opens your browser on Enter"]], null);
  }
  input.addEventListener("input", render);
  render();

  /* ---------- Widgets catalogue ---------- */
  const W = {
    Shell: [["Start", "water_drop"], ["Apps", "apps"], ["Show desktop", "desktop_windows"], ["Notifications", "notifications"], ["System tray", "grid_view"], ["Pinned tray apps", "push_pin"], ["Virtual desktops", "view_carousel"], ["Command Bar", "bolt"]],
    Monitors: [["CPU", "memory"], ["Memory", "memory_alt"], ["Network", "swap_vert"], ["Storage", "storage"], ["Temperature", "thermostat"]],
    Controls: [["Battery", "battery_5_bar"], ["Wi-Fi", "wifi"], ["Bluetooth", "bluetooth"], ["Airplane mode", "airplanemode_active"], ["Mobile hotspot", "wifi_tethering"], ["Brightness", "brightness_6"], ["Dark mode", "dark_mode"], ["Do not disturb", "do_not_disturb_on"], ["Keyboard language", "language"], ["Touch keyboard", "keyboard"]],
    Audio: [["Volume", "volume_up"], ["Audio output", "headphones"], ["Microphone", "mic"], ["Now playing", "music_note"]],
    Time: [["Clock with calendar", "calendar_month"], ["World clocks", "public"], ["Sunrise and sunset", "wb_twilight"], ["Pomodoro", "timer"], ["Timer", "hourglass_top"], ["Stopwatch", "avg_pace"], ["Screen time", "monitor_heart"], ["Day timeline", "view_timeline"]],
    Productivity: [["Todos", "checklist"], ["Notes", "sticky_note_2"], ["Commands", "terminal"], ["Clipboard history", "content_paste"]],
    Files: [["Downloads", "download"], ["Screenshots", "screenshot_monitor"], ["Recent files", "history"], ["Folder stack", "folder_open"], ["Recycle Bin", "delete"]],
  };
  const total = Object.values(W).reduce((n, g) => n + g.length, 0);
  $("#wcount").textContent = total;
  const tabs = $("#wtabs");
  const grid = $("#wgrid");
  function showGroup(g) {
    grid.innerHTML = "";
    const groups = g === "All" ? Object.keys(W) : [g];
    let k = 0;
    groups.forEach((name) => W[name].forEach(([label, icon]) => {
      const c = el("div", "wcard", `<span class="ms">${esc(icon)}</span><div><b>${esc(label)}</b><span>${esc(name)}</span></div>`);
      c.style.animationDelay = Math.min(k++, 20) * 18 + "ms";
      grid.appendChild(c);
    }));
    $$(".chip", tabs).forEach((c) => c.setAttribute("aria-pressed", String(c.dataset.g === g)));
  }
  ["All", ...Object.keys(W)].forEach((g) => {
    const n = g === "All" ? total : W[g].length;
    const b = el("button", "chip", `${esc(g)} <code>${n}</code>`);
    b.type = "button";
    b.dataset.g = g;
    b.setAttribute("role", "tab");
    b.addEventListener("click", () => showGroup(g));
    tabs.appendChild(b);
  });
  showGroup("All");

  /* ---------- Reveal on scroll ---------- */
  const io = new IntersectionObserver((entries) => entries.forEach((e) => { if (e.isIntersecting) { e.target.classList.add("in"); io.unobserve(e.target); } }), { rootMargin: "0px 0px -8% 0px" });
  $$(".reveal").forEach((n) => io.observe(n));

  /* ---------- 3D tilt: hero media and feature cards ---------- */
  if (!reduce && window.matchMedia("(hover: hover)").matches) {
    const frame = $("#hero-frame");
    document.addEventListener("mousemove", (e) => {
      if (window.innerWidth < 1080) return;
      const x = e.clientX / window.innerWidth - 0.5;
      const y = e.clientY / window.innerHeight - 0.5;
      frame.style.transform = `rotateY(${(-9 + x * 10).toFixed(2)}deg) rotateX(${(4 - y * 8).toFixed(2)}deg)`;
    });
    $$(".card.tilt").forEach((c) => {
      c.addEventListener("mousemove", (e) => {
        const r = c.getBoundingClientRect();
        const x = (e.clientX - r.left) / r.width - 0.5;
        const y = (e.clientY - r.top) / r.height - 0.5;
        c.style.transform = `perspective(700px) rotateY(${(x * 10).toFixed(2)}deg) rotateX(${(-y * 10).toFixed(2)}deg) translateZ(6px)`;
      });
      c.addEventListener("mouseleave", () => { c.style.transform = ""; });
    });
  }

  /* ---------- Section highlight in the nav ---------- */
  const navLinks = $$(".nav-links a");
  const secIO = new IntersectionObserver((entries) => entries.forEach((e) => {
    if (!e.isIntersecting) return;
    navLinks.forEach((a) => a.classList.toggle("active", a.getAttribute("href") === "#" + e.target.id));
  }), { rootMargin: "-45% 0px -50% 0px" });
  navLinks.forEach((a) => { const s = $(a.getAttribute("href")); if (s) secIO.observe(s); });

  /* ---------- Direct .exe download from the latest release ----------
     Every [data-download-exe] link points at the installer of the latest GitHub release
     (SuiDock-<version>-Setup.exe, the name the in-app updater expects). The answer is cached for
     the session, a click made before the lookup finishes waits for it, and the Releases page is
     used only when GitHub cannot be reached or a release has no installer. */
  const RELEASES = "https://github.com/giran03/SuiDock/releases/latest";
  const CACHE_KEY = "suidock-release-v1";
  const dlLinks = $$("a[data-download-exe]");

  function pickInstaller(rel) {
    const assets = Array.isArray(rel.assets) ? rel.assets.filter((x) => x && x.browser_download_url) : [];
    const version = String(rel.tag_name || "").replace(/^v/i, "");
    const exact = `suidock-${version}-setup.exe`;
    return assets.find((x) => (x.name || "").toLowerCase() === exact) ||
      assets.find((x) => /setup\.exe$/i.test(x.name || "")) ||
      assets.find((x) => /\.exe$/i.test(x.name || "")) || null;
  }

  function applyRelease(info) {
    if (info.tag) $("#hero-version").textContent = info.tag;
    if (!info.url) return;
    dlLinks.forEach((link) => {
      link.href = info.url;
      link.removeAttribute("target");
      link.setAttribute("download", info.name);
      link.dataset.resolved = "1";
      const label = link.getAttribute("data-download-label");
      if (label && info.tag) link.lastChild.textContent = `${label} (${info.tag})`;
    });
  }

  function readCache() {
    try {
      const c = JSON.parse(sessionStorage.getItem(CACHE_KEY) || "null");
      return c && c.url && Date.now() - c.ts < 10 * 60 * 1000 ? c : null;
    } catch { return null; }
  }

  async function lookUp() {
    const r = await fetch("https://api.github.com/repos/giran03/SuiDock/releases/latest", { headers: { Accept: "application/vnd.github+json" } });
    if (!r.ok) throw new Error("release lookup " + r.status);
    const rel = await r.json();
    const exe = pickInstaller(rel);
    const info = { tag: rel.tag_name || "", url: exe ? exe.browser_download_url : "", name: exe ? exe.name : "", ts: Date.now() };
    if (info.url) { try { sessionStorage.setItem(CACHE_KEY, JSON.stringify(info)); } catch { /* storage blocked */ } }
    return info;
  }

  const cached = readCache();
  if (cached) applyRelease(cached);
  const pending = cached ? Promise.resolve(cached) : lookUp().then((info) => { applyRelease(info); return info; }).catch(() => null);

  // A click before the lookup finishes waits for it (up to 4 s) instead of opening the Releases page.
  dlLinks.forEach((link) => link.addEventListener("click", async (e) => {
    if (link.dataset.resolved || e.ctrlKey || e.metaKey || e.shiftKey || e.button !== 0) return;
    e.preventDefault();
    const info = await Promise.race([pending, new Promise((res) => setTimeout(() => res(null), 4000))]);
    if (info && info.url) window.location.assign(info.url);
    else window.open(RELEASES, "_blank", "noopener");
  }));
})();
