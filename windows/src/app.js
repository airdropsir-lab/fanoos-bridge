(() => {
  const tauri = window.__TAURI__;
  const invoke = tauri ? tauri.core.invoke : async () => { throw new Error("no tauri"); };
  const listen = tauri ? tauri.event.listen : async () => {};
  const $ = (id) => document.getElementById(id);

  let lang = localStorage.getItem("lang") || ((navigator.language || "").startsWith("fa") ? "fa" : "en");
  let ov = null; // overview from Rust
  const batteries = {}; // deviceId -> {level, charging}
  let notes = []; // newest first
  let pairTimer = null;
  let pairLeft = 0;
  let removeArmed = null;

  const t = (key, vars = {}) => {
    let s = (I18N[lang] && I18N[lang][key]) || I18N.en[key] || key;
    for (const [k, v] of Object.entries(vars)) s = s.replace(`{${k}}`, v);
    return s;
  };

  function el(tag, attrs = {}, ...children) {
    const e = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs)) {
      if (k === "class") e.className = v;
      else if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
      else e.setAttribute(k, v);
    }
    for (const c of children) if (c != null) e.append(c);
    return e;
  }

  function applyLang() {
    document.documentElement.lang = lang;
    document.documentElement.dir = I18N[lang].dir;
    document.querySelectorAll("[data-t]").forEach((n) => (n.textContent = t(n.dataset.t)));
    document.title = t("appName");
    const sel = $("lang");
    sel.innerHTML = "";
    for (const [code, d] of Object.entries(I18N)) sel.append(el("option", { value: code }, d.langName));
    sel.value = lang;
    renderAll();
  }

  function toast(msg) {
    const n = $("toast");
    n.textContent = msg;
    n.hidden = false;
    clearTimeout(n._t);
    n._t = setTimeout(() => (n.hidden = true), 2600);
  }

  async function copy(text) {
    try {
      await invoke("copy_text", { text });
      toast(t("copied"));
    } catch (e) {
      console.error(e);
    }
  }

  function ago(ms) {
    const m = Math.floor((Date.now() - ms) / 60000);
    if (!ms || m < 1) return t("justNow");
    if (m < 60) return t("minutesAgo", { n: m });
    return new Date(ms).toLocaleTimeString(lang === "fa" ? "fa-IR" : undefined, { hour: "2-digit", minute: "2-digit" });
  }

  function deviceName(id) {
    const d = ov && ov.devices.find((x) => x.id === id);
    return d ? d.name : "";
  }

  function renderStatus() {
    const s = $("status");
    if (!ov) return;
    if (ov.ips.length) {
      s.className = "status";
      s.textContent = t("ready", { addr: `${ov.ips[0]}:${ov.port}` });
    } else {
      s.className = "status bad";
      s.textContent = t("noNetwork");
    }
  }

  function renderDevices() {
    const box = $("devices");
    box.innerHTML = "";
    if (!ov || !ov.devices.length) {
      box.append(el("div", { class: "empty" }, t("noPhones")));
      return;
    }
    const list = [...ov.devices].sort((a, b) => (b.connected - a.connected) || (b.pairedAt - a.pairedAt));
    for (const d of list) {
      const bat = batteries[d.id];
      const meta = [];
      if (bat) meta.push(t("battery", { n: bat.level }) + (bat.charging ? ` · ${t("charging")}` : ""));
      const armed = removeArmed === d.id;
      box.append(
        el("div", { class: "device" },
          el("div", { class: "row1" },
            el("span", { class: "dname" }, d.name),
            el("span", { class: "pill" + (d.connected ? "" : " off") }, d.connected ? t("connected") : t("offline"))),
          el("div", { class: "meta" }, meta.join(" · ") || " "),
          el("button", {
            class: "btn small ghost danger",
            onclick: async () => {
              if (!armed) { removeArmed = d.id; renderDevices(); setTimeout(() => { if (removeArmed === d.id) { removeArmed = null; renderDevices(); } }, 4000); return; }
              removeArmed = null;
              await invoke("remove_device", { id: d.id });
              await refresh();
            },
          }, armed ? t("removeSure") : t("remove")))
      );
    }
  }

  function codeIn(text) {
    const m = (text || "").match(/(?<![\d])(\d{4,8})(?![\d])/);
    return m ? m[1] : null;
  }

  function renderFeed() {
    const box = $("feed");
    box.innerHTML = "";
    if (!notes.length) {
      box.append(el("div", { class: "empty" }, t("noNotifications")));
      return;
    }
    for (const n of notes) {
      const icon = n.icon ? el("img", { src: `data:image/png;base64,${n.icon}`, alt: "" }) : el("div", { class: "ph" });
      const code = codeIn(`${n.title} ${n.text}`);
      const tools = el("div", { class: "tools" });
      if (code) tools.append(el("button", { class: "btn small primary", onclick: () => copy(code) }, t("copyCode", { code })));
      if (n.text) tools.append(el("button", { class: "btn small ghost", onclick: () => copy(n.text) }, t("copy")));
      box.append(
        el("div", { class: "note" }, icon,
          el("div", { class: "body" },
            el("div", { class: "head" }, el("span", {}, n.appName || n.pkg), el("span", {}, ago(n.time))),
            n.title ? el("div", { class: "title", dir: "auto" }, n.title) : null,
            n.text ? el("div", { class: "text", dir: "auto" }, n.text) : null,
            tools))
      );
    }
  }

  function renderSettings() {
    if (!ov) return;
    $("optClipboard").checked = ov.clipboardSync;
    $("optToasts").checked = ov.toasts;
    $("fp").textContent = ov.fingerprint.match(/.{1,2}/g).join(":");
    $("version").textContent = t("version", { v: ov.version });
  }

  function renderAll() {
    renderStatus();
    renderDevices();
    renderFeed();
    renderSettings();
    renderExpiry();
  }

  async function refresh() {
    try {
      ov = await invoke("overview");
    } catch (e) {
      console.error(e);
    }
    renderAll();
  }

  // ---------- pairing ----------
  function renderExpiry() {
    if (!$("pairModal").hidden) {
      const m = Math.floor(pairLeft / 60), s = String(pairLeft % 60).padStart(2, "0");
      $("expires").textContent = t("expires", { t: `${m}:${s}` });
    }
  }

  async function newCode() {
    try {
      const p = await invoke("new_pairing");
      $("qr").innerHTML = p.svg; // generated locally by the Rust QR encoder
      pairLeft = p.expiresInSecs;
      renderExpiry();
    } catch (e) {
      $("qr").textContent = String(e);
    }
  }

  function openPair() {
    $("pairModal").hidden = false;
    newCode();
    clearInterval(pairTimer);
    pairTimer = setInterval(() => {
      pairLeft = Math.max(0, pairLeft - 1);
      if (pairLeft === 0) newCode();
      renderExpiry();
    }, 1000);
  }

  function closePair() {
    $("pairModal").hidden = true;
    clearInterval(pairTimer);
  }

  // ---------- events from Rust ----------
  function onBridge(ev) {
    switch (ev.kind) {
      case "device_paired":
        closePair();
        toast(t("pairedOk", { name: ev.device.name }));
        refresh();
        break;
      case "device_connected":
      case "device_disconnected":
        refresh();
        break;
      case "notification": {
        const n = { ...ev.notification, deviceId: ev.deviceId };
        notes = notes.filter((x) => !(x.deviceId === n.deviceId && x.key === n.key));
        notes.unshift(n);
        notes = notes.slice(0, 200);
        renderFeed();
        break;
      }
      case "notification_removed":
        // Keep it in the feed (history); the phone dismissed it.
        break;
      case "clipboard":
        toast(t("phoneClipboard", { name: deviceName(ev.deviceId) }));
        break;
      case "battery":
        batteries[ev.deviceId] = { level: ev.level, charging: ev.charging };
        renderDevices();
        break;
    }
  }

  // ---------- wire up ----------
  $("btnPair").onclick = openPair;
  $("btnPairClose").onclick = closePair;
  $("btnNewCode").onclick = newCode;
  $("btnSettings").onclick = () => { renderSettings(); $("settingsModal").hidden = false; };
  $("btnSettingsClose").onclick = () => ($("settingsModal").hidden = true);
  $("btnClear").onclick = () => { notes = []; renderFeed(); };
  $("lang").onchange = (e) => { lang = e.target.value; localStorage.setItem("lang", lang); applyLang(); };
  $("optClipboard").onchange = async (e) => { await invoke("set_clipboard_sync", { enabled: e.target.checked }); refresh(); };
  $("optToasts").onchange = async (e) => { await invoke("set_toasts", { enabled: e.target.checked }); refresh(); };
  for (const m of ["pairModal", "settingsModal"]) {
    $(m).addEventListener("click", (e) => { if (e.target.id === m) (m === "pairModal" ? closePair() : ($(m).hidden = true)); });
  }
  setInterval(() => { renderFeed(); renderStatus(); }, 60000);
  setInterval(refresh, 15000); // picks up network/IP changes

  listen("bridge", (e) => onBridge(e.payload));
  applyLang();
  refresh();
})();
