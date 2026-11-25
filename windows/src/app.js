(() => {
  const tauri = window.__TAURI__;
  const invoke = tauri ? tauri.core.invoke : async () => { throw new Error("no tauri"); };
  const listen = tauri ? tauri.event.listen : async () => {};
  const $ = (id) => document.getElementById(id);

  // Persian by default; the user can switch in Settings.
  let lang = localStorage.getItem("lang") || "fa";
  if (!I18N[lang]) lang = "fa";

  let ov = null;               // overview from Rust
  let apps = [];               // [{pkg, appName, count, lastTime, icon}]
  const batteries = {};        // deviceId -> {level, charging}
  let view = { type: "all" };  // all | app {pkg} | sms | thread {deviceId, thread, title}
  let rows = [];               // notifications currently listed
  let hasMore = false;
  let search = "";
  let pairTimer = null;
  let pairLeft = 0;
  const armed = {};            // two-step confirm buttons
  let liveTimer = null;
  const replyable = new Set(); // "deviceId|key" of notifications that can be answered now
  let replyOpen = null;        // note id with the reply box open
  const media = {};           // deviceId -> {active, playing, app, title, artist}
  const ringing = {};         // deviceId -> timer while "find my phone" is ringing
  let call = null;            // {deviceId, state, number, name} while a call rings        // id -> {name, done, size, incoming, ok, path, finished}

  const t = (key, vars = {}) => {
    let s = (I18N[lang] && I18N[lang][key]) || I18N.en[key] || key;
    for (const [k, v] of Object.entries(vars)) s = s.replace(`{${k}}`, v);
    return s;
  };
  const loc = () => I18N[lang].locale;
  const num = (n) => Number(n).toLocaleString(loc());

  function el(tag, attrs = {}, ...children) {
    const e = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs)) {
      if (v == null || v === false) continue;
      if (k === "class") e.className = v;
      else if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
      else e.setAttribute(k, v === true ? "" : v);
    }
    for (const c of children) if (c != null) e.append(c);
    return e;
  }

  /** Text with the search term highlighted (built from text nodes, never HTML). */
  function hl(text) {
    const frag = document.createDocumentFragment();
    const q = search.trim();
    if (!q || !text) { frag.append(text || ""); return frag; }
    const lower = text.toLowerCase(), ql = q.toLowerCase();
    let i = 0, j;
    while ((j = lower.indexOf(ql, i)) !== -1) {
      frag.append(text.slice(i, j), el("mark", {}, text.slice(j, j + q.length)));
      i = j + q.length;
    }
    frag.append(text.slice(i));
    return frag;
  }

  function toast(msg) {
    const n = $("toast");
    n.textContent = msg;
    n.hidden = false;
    clearTimeout(n._t);
    n._t = setTimeout(() => (n.hidden = true), 2600);
  }

  async function copy(text) {
    try { await invoke("copy_text", { text }); toast(t("copied")); } catch (e) { console.error(e); }
  }

  /** Two-step confirm: first click arms the button for 4 s, second click runs. */
  function confirmBtn(id, label, sureLabel, run, cls = "btn small ghost danger") {
    return el("button", {
      class: cls,
      onclick: async () => {
        if (!armed[id]) {
          armed[id] = setTimeout(() => { delete armed[id]; renderViewActions(); renderDevices(); renderSettingsButtons(); }, 4000);
          renderViewActions(); renderDevices(); renderSettingsButtons();
          return;
        }
        clearTimeout(armed[id]); delete armed[id];
        await run();
      },
    }, armed[id] ? sureLabel : label);
  }

  function dayKey(ms) { const d = new Date(ms); return `${d.getFullYear()}-${d.getMonth()}-${d.getDate()}`; }
  function dayLabel(ms) {
    const now = new Date(), d = new Date(ms);
    if (dayKey(ms) === dayKey(now.getTime())) return t("today");
    if (dayKey(ms) === dayKey(now.getTime() - 864e5)) return t("yesterday");
    return d.toLocaleDateString(loc(), { weekday: "long", day: "numeric", month: "long", year: d.getFullYear() === now.getFullYear() ? undefined : "numeric" });
  }
  const clock = (ms) => new Date(ms).toLocaleTimeString(loc(), { hour: "2-digit", minute: "2-digit" });
  function shortDate(ms) {
    if (dayKey(ms) === dayKey(Date.now())) return clock(ms);
    return new Date(ms).toLocaleDateString(loc(), { day: "numeric", month: "short" });
  }

  function iconFor(pkg) {
    const a = apps.find((x) => x.pkg === pkg);
    return a && a.icon ? el("img", { src: `data:image/png;base64,${a.icon}`, alt: "" }) : el("div", { class: "ph" });
  }
  function appName(pkg) { const a = apps.find((x) => x.pkg === pkg); return a ? a.appName : pkg; }
  function deviceName(id) { const d = ov && ov.devices.find((x) => x.id === id); return d ? d.name : ""; }
  const isMuted = (pkg) => !!(ov && ov.mutedApps.includes(pkg));

  // ---------------------------------------------------------------- header + side

  function renderStatus() {
    const s = $("status");
    if (!ov) return;
    if (ov.ips.length) { s.className = "status"; s.textContent = t("ready", { addr: `${ov.ips[0]}:${ov.port}` }); }
    else { s.className = "status bad"; s.textContent = t("noNetwork"); }
  }

  function renderDevices() {
    renderMedia();
    const box = $("devices");
    box.innerHTML = "";
    if (!ov || !ov.devices.length) { box.append(el("div", { class: "empty" }, t("noPhones"))); return; }
    const list = [...ov.devices].sort((a, b) => (b.connected - a.connected) || (b.pairedAt - a.pairedAt));
    for (const d of list) {
      const bat = batteries[d.id];
      const meta = bat ? t("battery", { n: num(bat.level) }) + (bat.charging ? ` · ${t("charging")}` : "") : " ";
      box.append(el("div", { class: "device" },
        el("div", { class: "row1" },
          el("span", { class: "dname" }, d.name),
          el("span", { class: "pill" + (d.connected ? "" : " off") }, d.connected ? (d.remote ? t("connectedRemote") : t("connected")) : t("offline"))),
        el("div", { class: "meta" }, meta),
        el("div", { class: "dev-actions" },
          d.connected ? el("button", { class: "btn small ghost", onclick: () => openMirror(d) }, "🖥 " + t("showScreen")) : null,
          d.connected ? el("button", { class: "btn small " + (ringing[d.id] ? "primary" : "ghost"), onclick: () => ringPhone(d.id) },
            ringing[d.id] ? "🔕 " + t("stopRing") : "🔔 " + t("findPhone")) : null,
          confirmBtn(`rm-${d.id}`, t("remove"), t("removeSure"), async () => { await invoke("remove_device", { id: d.id }); refresh(); }))));
    }
  }

  async function ringPhone(id) {
    const on = !ringing[id];
    const ok = await invoke("ring_phone", { deviceId: id, on }).catch(() => false);
    if (!ok) { toast(t("syncNoPhone")); return; }
    clearTimeout(ringing[id]);
    if (on) { ringing[id] = setTimeout(() => { delete ringing[id]; renderDevices(); }, 30000); toast(t("ringing")); }
    else delete ringing[id];
    renderDevices();
  }

  function renderMedia() {
    const box = $("mediaCard");
    const entry = Object.entries(media).find(([id, m]) => m.active && ov && ov.devices.some((d) => d.id === id && d.connected));
    box.hidden = !entry;
    if (!entry) return;
    const [id, m] = entry;
    const cmd = (action) => invoke("media_cmd", { deviceId: id, action });
    $("mediaTitle").textContent = m.title || m.app || "—";
    $("mediaSub").textContent = [m.artist, m.app].filter(Boolean).join(" · ");
    $("mediaToggle").textContent = m.playing ? "⏸" : "▶";
    $("mediaPrev").onclick = () => cmd("previous");
    $("mediaToggle").onclick = () => cmd("toggle");
    $("mediaNext").onclick = () => cmd("next");
  }

  // ---------------------------------------------------------------- screen sharing

  const mir = { device: null, decoder: null, configured: false, width: 0, height: 0, control: false, down: null, textBuf: "", textTimer: null };

  function openMirror(d) {
    mir.device = d;
    $("mirrorName").textContent = d.name;
    $("mirror").hidden = false;
    audioContext(); // created on the click, so the browser lets it play
    startMirror();
  }

  async function startMirror() {
    resetDecoder();
    setMirrorStatus(t("mirrorWaiting"));
    const ch = new tauri.core.Channel();
    ch.onmessage = (msg) => {
      const buf = msg instanceof ArrayBuffer ? msg : new Uint8Array(msg).buffer;
      if (new Uint8Array(buf, 0, 1)[0] === 2) onAudio(buf); else onVideo(buf);
    };
    const q = { fast: [960, 1_500_000], balanced: [1280, 3_000_000], high: [1920, 8_000_000] }[$("mirrorQuality").value] || [1280, 3_000_000];
    const ok = await invoke("mirror_start", {
      deviceId: mir.device.id,
      maxSize: q[0],
      bitrate: Math.round((mir.device.remote ? 0.5 : 1) * q[1]),
      channel: ch,
    }).catch(() => false);
    if (!ok) { setMirrorStatus(t("syncNoPhone")); }
  }

  function closeMirror() {
    if (mir.device) invoke("mirror_stop", { deviceId: mir.device.id }).catch(() => {});
    resetDecoder();
    mir.device = null;
    $("mirror").hidden = true;
  }

  // ---- Phone sound: Opus (or raw PCM) packets, played with a small, bounded delay.
  const aud = { ctx: null, gain: null, decoder: null, at: 0, muted: localStorage.getItem("fb.mute") === "1" };

  function audioContext() {
    if (!aud.ctx) {
      try {
        aud.ctx = new AudioContext({ sampleRate: 48000, latencyHint: "interactive" });
        aud.gain = aud.ctx.createGain();
        aud.gain.connect(aud.ctx.destination);
      } catch (e) { return null; }
    }
    aud.gain.gain.value = aud.muted ? 0 : 1;
    if (aud.ctx.state === "suspended") aud.ctx.resume().catch(() => {});
    return aud.ctx;
  }

  function resetAudio() {
    try { aud.decoder && aud.decoder.state !== "closed" && aud.decoder.close(); } catch (e) {}
    aud.decoder = null; aud.at = 0;
  }

  function playPcm(channels, frames, fill) {
    const ctx = aud.ctx;
    if (!ctx || !frames) return;
    const b = ctx.createBuffer(channels, frames, 48000);
    fill(b);
    const now = ctx.currentTime;
    // Keep about 80 ms of sound queued; if we fall behind or pile up, start fresh.
    if (aud.at < now + 0.02 || aud.at > now + 0.4) aud.at = now + 0.08;
    const src = ctx.createBufferSource();
    src.buffer = b; src.connect(aud.gain); src.start(aud.at);
    aud.at += b.duration;
  }

  function onAudio(buf) {
    if (!mir.device || buf.byteLength < 11 || !audioContext()) return;
    const u8 = new Uint8Array(buf);
    const flags = u8[1];
    if (flags & 1) return; // Opus header: not needed for plain stereo
    const ts = Number(new DataView(buf).getBigUint64(2));
    if (flags & 4) { // raw 16-bit stereo
      const pcm = new Int16Array(buf.slice(10));
      const frames = pcm.length / 2;
      playPcm(2, frames, (b) => {
        const l = b.getChannelData(0), r = b.getChannelData(1);
        for (let i = 0; i < frames; i++) { l[i] = pcm[2 * i] / 32768; r[i] = pcm[2 * i + 1] / 32768; }
      });
      return;
    }
    if (typeof AudioDecoder === "undefined") return;
    if (!aud.decoder) {
      aud.decoder = new AudioDecoder({
        output: (d) => {
          const ch = d.numberOfChannels, frames = d.numberOfFrames;
          playPcm(ch, frames, (b) => {
            for (let c = 0; c < ch; c++) d.copyTo(b.getChannelData(c), { planeIndex: c, format: "f32-planar" });
          });
          d.close();
        },
        error: (e) => { console.error(e); aud.decoder = null; },
      });
      aud.decoder.configure({ codec: "opus", sampleRate: 48000, numberOfChannels: 2 });
    }
    try { aud.decoder.decode(new EncodedAudioChunk({ type: "key", timestamp: ts, data: u8.subarray(10) })); }
    catch (e) { console.error(e); resetAudio(); }
  }

  function setMute(m) {
    aud.muted = m;
    localStorage.setItem("fb.mute", m ? "1" : "0");
    if (aud.gain) aud.gain.gain.value = m ? 0 : 1;
    $("mirrorSound").textContent = m ? "🔇" : "🔊";
  }

  function resetDecoder() {
    resetAudio();
    try { mir.decoder && mir.decoder.state !== "closed" && mir.decoder.close(); } catch (e) {}
    mir.decoder = null; mir.configured = false;
  }

  function setMirrorStatus(text) {
    $("mirrorStatus").textContent = text || "";
    $("mirrorStatus").hidden = !text;
  }

  // H.264 codec string ("avc1.PPCCLL") from the SPS in an Annex-B packet.
  function avcCodec(u8) {
    for (let i = 0; i + 7 < u8.length; i++) {
      if (u8[i] === 0 && u8[i + 1] === 0 && u8[i + 2] === 1 && (u8[i + 3] & 0x1f) === 7) {
        const h = (b) => b.toString(16).padStart(2, "0");
        return "avc1." + h(u8[i + 4]) + h(u8[i + 5]) + h(u8[i + 6]);
      }
    }
    return null;
  }

  function onVideo(buf) {
    if (!mir.device || buf.byteLength < 11) return;
    const u8 = new Uint8Array(buf);
    const flags = u8[1];
    if (flags & 1) return; // codec config alone (key frames carry it too)
    const key = (flags & 2) !== 0;
    const ts = Number(new DataView(buf).getBigUint64(2));
    const data = u8.subarray(10);
    if (!mir.configured) {
      if (!key) return;
      const codec = avcCodec(data);
      if (!codec || typeof VideoDecoder === "undefined") { setMirrorStatus(t("mirrorUnsupported")); return; }
      const canvas = $("mirrorCanvas");
      const ctx = canvas.getContext("2d");
      mir.decoder = new VideoDecoder({
        output: (frame) => {
          if (canvas.width !== frame.displayWidth || canvas.height !== frame.displayHeight) {
            canvas.width = frame.displayWidth; canvas.height = frame.displayHeight;
          }
          ctx.drawImage(frame, 0, 0);
          frame.close();
          setMirrorStatus("");
        },
        error: (e) => { console.error(e); mir.configured = false; },
      });
      mir.decoder.configure({ codec, optimizeForLatency: true, hardwareAcceleration: "prefer-hardware" });
      mir.configured = true;
      mir.waitKey = false;
    }
    // Falling behind: drop frames until the next key frame so the picture stays live.
    if (key) mir.waitKey = false;
    else if (mir.waitKey) return;
    if (!key && mir.decoder.decodeQueueSize > 3) { mir.waitKey = true; return; }
    try { mir.decoder.decode(new EncodedVideoChunk({ type: key ? "key" : "delta", timestamp: ts, data })); }
    catch (e) { console.error(e); mir.configured = false; }
  }

  function onMirrorState(ev) {
    if (!mir.device || ev.deviceId !== mir.device.id) return;
    mir.control = ev.control;
    $("mirrorHint").hidden = ev.state !== "started" || ev.control;
    switch (ev.state) {
      case "waiting": setMirrorStatus(t("mirrorWaiting")); break;
      case "started": mir.width = ev.width; mir.height = ev.height; resetDecoder(); setMirrorStatus(t("mirrorLoading")); break;
      case "denied": setMirrorStatus(t("mirrorDenied")); break;
      case "stopped": setMirrorStatus(t("mirrorStopped")); break;
    }
  }

  function sendInput(input) {
    if (!mir.device) return;
    invoke("mirror_input", { deviceId: mir.device.id, input: { x: 0, y: 0, x2: 0, y2: 0, ms: 0, ...input } }).catch(() => {});
  }

  function canvasPoint(e) {
    const r = $("mirrorCanvas").getBoundingClientRect();
    return { x: Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)), y: Math.min(1, Math.max(0, (e.clientY - r.top) / r.height)) };
  }

  function flushText() {
    if (mir.textBuf) { sendInput({ kind: "text", text: mir.textBuf }); mir.textBuf = ""; }
  }

  function setupMirrorInput() {
    const c = $("mirrorCanvas");
    c.addEventListener("pointerdown", (e) => { if (e.button !== 0) return; c.setPointerCapture(e.pointerId); mir.down = { ...canvasPoint(e), t: performance.now() }; });
    c.addEventListener("pointerup", (e) => {
      if (!mir.down || e.button !== 0) return;
      const p = canvasPoint(e), d = mir.down; mir.down = null;
      const ms = Math.round(performance.now() - d.t);
      const moved = Math.hypot((p.x - d.x) * c.clientWidth, (p.y - d.y) * c.clientHeight) > 8;
      if (!moved) sendInput({ kind: ms > 500 ? "long" : "tap", x: d.x, y: d.y });
      else sendInput({ kind: "swipe", x: d.x, y: d.y, x2: p.x, y2: p.y, ms: Math.min(1500, Math.max(80, ms)) });
    });
    c.addEventListener("contextmenu", (e) => { e.preventDefault(); sendInput({ kind: "key", key: "back" }); });
    c.addEventListener("wheel", (e) => {
      e.preventDefault();
      const p = canvasPoint(e);
      const dy = Math.max(-0.4, Math.min(0.4, -e.deltaY / 1000));
      sendInput({ kind: "swipe", x: p.x, y: p.y, x2: p.x, y2: Math.min(0.98, Math.max(0.02, p.y + dy)), ms: 150 });
    }, { passive: false });
    document.addEventListener("keydown", (e) => {
      if ($("mirror").hidden || e.ctrlKey || e.altKey || e.metaKey) return;
      if (e.target && e.target.tagName === "SELECT") return;
      const special = { Backspace: "backspace", Enter: "enter", Escape: "back" }[e.key];
      if (special) { flushText(); sendInput({ kind: "key", key: special }); e.preventDefault(); return; }
      if (e.key.length === 1) {
        mir.textBuf += e.key;
        clearTimeout(mir.textTimer);
        mir.textTimer = setTimeout(flushText, 120);
        e.preventDefault();
      }
    });
    $("mirrorBack").onclick = () => sendInput({ kind: "key", key: "back" });
    $("mirrorHome").onclick = () => sendInput({ kind: "key", key: "home" });
    $("mirrorRecents").onclick = () => sendInput({ kind: "key", key: "recents" });
    $("mirrorNotif").onclick = () => sendInput({ kind: "key", key: "notifications" });
    $("mirrorClose").onclick = closeMirror;
    setMute(aud.muted);
    $("mirrorSound").onclick = () => { audioContext(); setMute(!aud.muted); };
    $("mirrorQuality").onchange = () => { if (mir.device) { invoke("mirror_stop", { deviceId: mir.device.id }).catch(() => {}); setTimeout(startMirror, 400); } };
  }

  function onCall(ev) {
    if (ev.call.state === "ringing") {
      call = { deviceId: ev.deviceId, ...ev.call };
      $("callWho").textContent = ev.call.name || ev.call.number || t("unknownCaller");
      $("callNum").textContent = ev.call.name ? ev.call.number : "";
      renderQuickReplies();
      $("callModal").hidden = false;
    } else if (call && call.deviceId === ev.deviceId) {
      call = null;
      $("callModal").hidden = true;
    }
  }

  const QUICK_REPLIES = ["qr1", "qr2", "qr3"];
  function renderQuickReplies() {
    const box = $("callReplies");
    box.innerHTML = "";
    if (!call || !call.number) { box.hidden = true; return; }
    box.hidden = false;
    const rejectWith = async (text) => {
      if (!text.trim() || !call) return;
      const c = call;
      await invoke("reject_call", { deviceId: c.deviceId }).catch(() => false);
      await sendSms(c.deviceId, c.number, text);
      $("callModal").hidden = true;
    };
    box.append(el("div", { class: "muted small" }, t("rejectWithSms")));
    for (const k of QUICK_REPLIES) box.append(el("button", { class: "btn small ghost qreply", onclick: () => rejectWith(t(k)) }, t(k)));
    const input = el("input", { class: "reply-input", dir: "auto", placeholder: t("customReply") });
    input.addEventListener("keydown", (e) => { if (e.key === "Enter") rejectWith(input.value); });
    box.append(el("div", { class: "reply-box" }, input, el("button", { class: "btn small primary", onclick: () => rejectWith(input.value) }, t("send"))));
  }

  function renderSources() {
    const box = $("sources");
    box.innerHTML = "";
    const total = apps.reduce((s, a) => s + a.count, 0);
    const item = (active, icon, label, count, onclick, extra) =>
      el("div", { class: "src" + (active ? " active" : ""), onclick }, icon, el("span", { class: "label" }, label), extra, count != null ? el("span", { class: "count" }, num(count)) : null);
    box.append(item(view.type === "all", el("div", { class: "ph" }, "🔔"), t("all"), total, () => go({ type: "all" })));
    box.append(item(view.type === "sms" || view.type === "thread", el("div", { class: "ph" }, "✉️"), t("sms"), ov ? ov.smsThreads : 0, () => go({ type: "sms" })));
    if (apps.length) box.append(el("div", { class: "sep" }));
    for (const a of apps) {
      box.append(item(view.type === "app" && view.pkg === a.pkg, iconFor(a.pkg), a.appName || a.pkg, a.count,
        () => go({ type: "app", pkg: a.pkg }), isMuted(a.pkg) ? el("span", { class: "mute", title: t("muted") }, "🔕") : null));
    }
  }

  // ---------------------------------------------------------------- main view

  function go(v) {
    view = v;
    if (v.type !== "thread") { search = ""; $("search").value = ""; }
    renderSources();
    renderToolbar();
    load(true);
  }

  function renderToolbar() {
    const title = $("viewTitle");
    title.innerHTML = "";
    $("btnBack").hidden = view.type !== "thread";
    $("btnBack").textContent = (I18N[lang].dir === "rtl" ? "→ " : "← ") + t("back");
    $("search").hidden = view.type === "thread";
    $("search").placeholder = t("searchPlaceholder");
    if (view.type === "all") title.append(t("all"));
    else if (view.type === "app") title.append(iconFor(view.pkg), appName(view.pkg));
    else if (view.type === "sms") title.append(t("sms"));
    else title.append(view.title);
    renderViewActions();
  }

  function renderViewActions() {
    const box = $("viewActions");
    box.innerHTML = "";
    if (view.type === "app") {
      const m = isMuted(view.pkg);
      box.append(el("button", {
        class: "btn small ghost",
        onclick: async () => { await invoke("set_app_muted", { pkg: view.pkg, muted: !m }); await refresh(); renderToolbar(); },
      }, m ? "🔔 " + t("unmute") : "🔕 " + t("mute")));
      box.append(confirmBtn(`del-${view.pkg}`, t("deleteHistory"), t("deleteSure"), async () => {
        await invoke("delete_app_history", { pkg: view.pkg });
        await loadApps();
        go({ type: "all" });
      }));
    }
    if (view.type === "sms") {
      box.append(el("button", { class: "btn small primary", onclick: openNewSms }, "✎ " + t("newSms")));
    }
    if (view.type === "sms" || view.type === "thread") {
      box.append(el("button", { class: "btn small ghost", onclick: syncSms }, "⟳ " + t("syncSms")));
    }
  }

  // Phone name next to notifications when more than one phone is paired.
  function deviceTag(id) {
    if (!ov || ov.devices.length < 2) return null;
    const d = ov.devices.find((x) => x.id === id);
    return d ? el("span", { class: "dev-tag" }, d.name) : null;
  }

  function connectedDevice() { return ov && ov.devices.find((d) => d.connected); }

  async function sendSms(deviceId, to, text) {
    if (!to.trim() || !text.trim()) return false;
    const id = await invoke("send_sms", { deviceId, to, text }).catch(() => null);
    toast(id ? t("smsSending") : t("syncNoPhone"));
    return !!id;
  }

  function openNewSms() {
    const d = connectedDevice();
    if (!d) { toast(t("syncNoPhone")); return; }
    $("smsTo").value = ""; $("smsText").value = "";
    $("smsModal").hidden = false;
    $("smsTo").focus();
  }

  async function syncSms() {
    const n = await invoke("sync_sms").catch(() => 0);
    toast(n ? t("syncAsked") : t("syncNoPhone"));
  }

  async function load(reset) {
    const list = $("list");
    try {
      if (view.type === "all" || view.type === "app") {
        const before = reset || !rows.length ? null : rows[rows.length - 1].id;
        const page = await invoke("notifications", {
          pkg: view.type === "app" ? view.pkg : null,
          search: search.trim() || null,
          beforeId: before,
          limit: 60,
        });
        rows = reset ? page : rows.concat(page);
        hasMore = page.length === 60;
        renderNotes(list);
      } else if (view.type === "sms") {
        const threads = await invoke("sms_threads", { search: search.trim() || null });
        renderThreads(list, threads);
      } else {
        const msgs = await invoke("sms_messages", { deviceId: view.deviceId, thread: view.thread });
        renderBubbles(list, msgs);
      }
    } catch (e) {
      list.innerHTML = "";
      list.append(el("div", { class: "empty" }, String(e)));
    }
  }

  function codeIn(text) {
    const m = (text || "").match(/(?<![\d۰-۹])([\d]{4,8}|[۰-۹]{4,8})(?![\d۰-۹])/);
    if (!m) return null;
    return m[1].replace(/[۰-۹]/g, (c) => "۰۱۲۳۴۵۶۷۸۹".indexOf(c));
  }

  function renderNotes(list, freshId) {
    const top = list.scrollTop;
    list.innerHTML = "";
    if (!rows.length) {
      list.append(el("div", { class: "empty" }, search.trim() ? t("noResults") : t("noNotifications")));
      return;
    }
    let lastDay = null;
    for (const n of rows) {
      const dk = dayKey(n.time);
      if (dk !== lastDay) { list.append(el("div", { class: "day" }, dayLabel(n.time))); lastDay = dk; }
      const code = codeIn(`${n.title} ${n.text}`);
      const tools = el("div", { class: "tools" });
      if (code) tools.append(el("button", { class: "btn small primary", onclick: () => copy(code) }, t("copyCode", { code })));
      if (n.text) tools.append(el("button", { class: "btn small ghost", onclick: () => copy(n.text) }, t("copy")));
      const canReply = replyable.has(`${n.deviceId}|${n.key}`);
      if (canReply) tools.append(el("button", { class: "btn small ghost", onclick: () => { replyOpen = replyOpen === n.id ? null : n.id; renderNotes(list); } }, "↩ " + t("reply")));
      let box = null;
      if (canReply && replyOpen === n.id) {
        const input = el("input", { class: "reply-input", dir: "auto", placeholder: t("replyPlaceholder") });
        const send = async () => {
          const text = input.value;
          if (!text.trim()) return;
          const ok = await invoke("reply", { deviceId: n.deviceId, key: n.key, text }).catch(() => false);
          toast(ok ? t("replySending") : t("syncNoPhone"));
          if (ok) { replyOpen = null; renderNotes(list); }
        };
        input.addEventListener("keydown", (e) => { if (e.key === "Enter") send(); });
        box = el("div", { class: "reply-box" }, input, el("button", { class: "btn small primary", onclick: send }, t("send")));
        setTimeout(() => input.focus(), 0);
      }
      list.append(el("div", { class: "note" + (n.id === freshId ? " fresh" : "") }, iconFor(n.pkg),
        el("div", { class: "body" },
          el("div", { class: "head" }, el("span", {}, n.appName || n.pkg, deviceTag(n.deviceId)), el("span", {}, clock(n.time))),
          n.title ? el("div", { class: "title", dir: "auto" }, hl(n.title)) : null,
          n.text ? el("div", { class: "text", dir: "auto" }, hl(n.text)) : null,
          tools, box)));
    }
    if (hasMore) list.append(el("button", { class: "btn ghost more", onclick: () => load(false) }, t("loadMore")));
    list.scrollTop = top;
  }

  function renderThreads(list, threads) {
    list.innerHTML = "";
    if (!threads.length) {
      list.append(el("div", { class: "empty" }, search.trim() ? t("noResults") : t("smsEmpty")));
      if (!search.trim()) list.append(el("button", { class: "btn primary more", onclick: syncSms }, t("syncSms")));
      return;
    }
    for (const th of threads) {
      const who = th.name || th.address || "?";
      list.append(el("div", {
        class: "thread",
        onclick: () => go({ type: "thread", deviceId: th.deviceId, thread: th.thread, title: who }),
      },
        el("div", { class: "avatar" }, who.replace(/^[+\d\s]+$/, "#").slice(0, 1)),
        el("div", { class: "body" },
          el("div", { class: "top1" }, el("span", { class: "who", dir: "auto" }, hl(who)), el("span", { class: "when" }, shortDate(th.lastDate))),
          el("div", { class: "last", dir: "auto" }, (th.lastKind === 2 ? t("you") + ": " : ""), hl(th.lastBody)))));
    }
  }

  function renderBubbles(list, msgs) {
    list.innerHTML = "";
    const box = el("div", { class: "bubbles" });
    let lastDay = null;
    for (const m of msgs) {
      const dk = dayKey(m.date);
      if (dk !== lastDay) { box.append(el("div", { class: "day" }, dayLabel(m.date))); lastDay = dk; }
      const code = m.kind !== 2 ? codeIn(m.body) : null;
      box.append(el("div", { class: "bubble" + (m.kind === 2 ? " me" : ""), dir: "auto" },
        m.body,
        code ? el("div", { class: "tools" }, el("button", { class: "btn small primary", onclick: () => copy(code) }, t("copyCode", { code }))) : null,
        el("span", { class: "t" }, clock(m.date))));
    }
    list.append(box);
    const address = (msgs.find((m) => m.address) || {}).address;
    if (address) {
      const input = el("textarea", { class: "compose-input", dir: "auto", rows: "2", placeholder: t("smsPlaceholder") });
      const send = async () => { if (await sendSms(view.deviceId, address, input.value)) input.value = ""; };
      input.addEventListener("keydown", (e) => { if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); send(); } });
      list.append(el("div", { class: "compose" }, input, el("button", { class: "btn primary", onclick: send }, t("send"))));
    }
    list.scrollTop = list.scrollHeight;
  }

  // ---------------------------------------------------------------- files

  const fmtSize = (b) => b >= 1 << 30 ? `${(b / (1 << 30)).toFixed(1)} GB` : b >= 1 << 20 ? `${(b / (1 << 20)).toFixed(1)} MB` : `${Math.max(1, Math.round(b / 1024))} KB`;

  // With more than one phone connected, ask which one gets the files.
  function chooseDevice() {
    const list = ov ? ov.devices.filter((d) => d.connected) : [];
    if (list.length <= 1) return Promise.resolve(list.length ? list[0].id : null);
    return new Promise((resolve) => {
      const box = $("pickPhoneList");
      box.innerHTML = "";
      const done = (id) => { $("pickPhoneModal").hidden = true; resolve(id); };
      for (const d of list) box.append(el("button", { class: "btn", onclick: () => done(d.id) }, "📱 " + d.name));
      $("btnPickPhoneCancel").onclick = () => done(null);
      $("pickPhoneModal").hidden = false;
    });
  }

  async function sendFiles(paths) {
    if (!paths || !paths.length) return;
    const deviceId = await chooseDevice();
    if (!deviceId) { if (!connectedDevice()) toast(t("syncNoPhone")); return; }
    try {
      const n = await invoke("send_files", { deviceId, paths });
      toast(n ? t("filesSending", { n: num(n) }) : t("fileFailed"));
    } catch (e) {
      toast(String(e).includes("no_phone") ? t("syncNoPhone") : t("fileFailed"));
    }
  }

  async function pickFiles() {
    if (!connectedDevice()) { toast(t("syncNoPhone")); return; }
    try {
      const picked = await tauri.dialog.open({ multiple: true, directory: false });
      if (picked) sendFiles(Array.isArray(picked) ? picked : [picked]);
    } catch (e) { console.error(e); }
  }

  function renderTransfers() {
    const box = $("transfers");
    const list = Object.entries(transfers).sort((a, b) => b[1].at - a[1].at).slice(0, 8);
    $("transfersCard").hidden = !list.length;
    box.innerHTML = "";
    for (const [id, x] of list) {
      const pct = x.size ? Math.min(100, Math.round((x.done / x.size) * 100)) : (x.finished ? 100 : 0);
      const state = !x.finished ? `${num(pct)}٪` : x.ok ? "✓" : "✗";
      const actions = x.finished && x.ok && x.incoming && x.path
        ? el("button", { class: "btn small ghost", onclick: () => invoke("show_file", { path: x.path }) }, t("showFile"))
        : null;
      box.append(el("div", { class: "xfer" + (x.finished && !x.ok ? " failed" : "") },
        el("div", { class: "row1" }, el("span", { class: "dir" }, x.incoming ? "⬇" : "⬆"), el("span", { class: "fname", dir: "auto", title: x.name }, x.name), el("span", { class: "st" }, state)),
        el("div", { class: "bar" }, el("div", { style: `width:${pct}%` })),
        el("div", { class: "meta" }, x.size ? fmtSize(x.size) : "", actions)));
    }
  }

  function onFileEvent(ev) {
    const x = transfers[ev.id] || (transfers[ev.id] = { at: Date.now() });
    x.name = ev.name; x.incoming = ev.incoming;
    if (ev.kind === "file_progress") { x.done = ev.done; x.size = ev.size; }
    else {
      x.finished = true; x.ok = ev.ok; x.path = ev.path;
      if (x.ok) x.done = x.size;
      toast(ev.ok ? (ev.incoming ? t("fileReceived", { name: ev.name }) : t("fileSent", { name: ev.name })) : t("fileFailed"));
    }
    renderTransfers();
  }

  // ---------------------------------------------------------------- settings

  function renderSettings() {
    if (!ov) return;
    $("optClipboard").checked = ov.clipboardSync;
    $("optToasts").checked = ov.toasts;
    $("fp").textContent = ov.fingerprint.match(/.{1,2}/g).join(":");
    $("version").textContent = t("version", { v: ov.version });
    renderSettingsButtons();
  }
  function renderSettingsButtons() {
    const old = $("btnClearHistory");
    const btn = confirmBtn("clear-all", t("clearHistory"), t("clearSure"), async () => {
      await invoke("clear_history");
      toast(t("cleared"));
      await loadApps();
      go({ type: "all" });
    });
    btn.id = "btnClearHistory";
    old.replaceWith(btn);
  }

  // ---------------------------------------------------------------- data

  async function loadApps() {
    try { apps = await invoke("apps"); } catch (e) { console.error(e); }
    renderSources();
  }

  async function refresh() {
    try { ov = await invoke("overview"); } catch (e) { console.error(e); }
    renderStatus();
    renderDevices();
    renderSources();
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
    renderStatus(); renderDevices(); renderSources(); renderToolbar(); renderSettings();
    load(true);
  }

  // ---------------------------------------------------------------- pairing

  function renderExpiry() {
    if ($("pairModal").hidden) return;
    const m = Math.floor(pairLeft / 60), s = String(pairLeft % 60).padStart(2, "0");
    $("expires").textContent = t("expires", { t: `${m}:${s}` });
  }
  async function newCode() {
    try {
      const p = await invoke("new_pairing");
      $("qr").innerHTML = p.svg; // generated locally by the Rust QR encoder
      pairLeft = p.expiresInSecs;
      renderExpiry();
    } catch (e) { $("qr").textContent = String(e); }
  }
  function openPair() {
    $("pairModal").hidden = false;
    newCode();
    clearInterval(pairTimer);
    pairTimer = setInterval(() => { pairLeft = Math.max(0, pairLeft - 1); if (pairLeft === 0) newCode(); renderExpiry(); }, 1000);
  }
  function closePair() { $("pairModal").hidden = true; clearInterval(pairTimer); }

  // ---------------------------------------------------------------- live events

  function liveUpdate() {
    clearTimeout(liveTimer);
    liveTimer = setTimeout(async () => {
      await loadApps();
      if ((view.type === "all" || view.type === "app") && $("list").scrollTop < 80) {
        const prevTop = rows[0] && rows[0].id;
        await load(true);
        if (rows[0] && rows[0].id !== prevTop) renderNotes($("list"), rows[0].id);
      }
    }, 350);
  }

  function onBridge(ev) {
    switch (ev.kind) {
      case "device_paired": closePair(); toast(t("pairedOk", { name: ev.device.name })); refresh(); break;
      case "device_connected":
      case "device_disconnected": refresh(); break;
      case "notification": liveUpdate(); break;
      case "clipboard": toast(t("phoneClipboard", { name: deviceName(ev.deviceId) })); break;
      case "battery": batteries[ev.deviceId] = { level: ev.level, charging: ev.charging }; renderDevices(); break;
      case "notification_removed":
        if (replyable.delete(`${ev.deviceId}|${ev.key}`) && (view.type === "all" || view.type === "app")) renderNotes($("list"));
        break;
      case "reply_result": toast(ev.ok ? t("replySent") : t("replyFailed")); break;
      case "sms_sent": toast(ev.ok ? t("smsSent") : t("smsFailed")); break;
      case "media": media[ev.deviceId] = ev.media; renderMedia(); break;
      case "call": onCall(ev); break;
      case "mirror_state": onMirrorState(ev); break;
      case "file_progress":
      case "file_done": onFileEvent(ev); break;
    }
  }

  // ---------------------------------------------------------------- wire up

  $("btnPair").onclick = openPair;
  $("btnSendFile").onclick = pickFiles;
  setupMirrorInput();
  $("btnCallReject").onclick = async () => {
    if (call) await invoke("reject_call", { deviceId: call.deviceId }).catch(() => false);
    $("callModal").hidden = true;
  };
  $("btnCallClose").onclick = () => ($("callModal").hidden = true);
  $("btnFilesFolder").onclick = () => invoke("show_file", { path: null });
  $("btnSmsCancel").onclick = () => ($("smsModal").hidden = true);
  $("btnSmsSend").onclick = async () => {
    const d = connectedDevice();
    if (d && await sendSms(d.id, $("smsTo").value, $("smsText").value)) $("smsModal").hidden = true;
  };
  $("btnPairClose").onclick = closePair;
  $("btnNewCode").onclick = newCode;
  $("btnBack").onclick = () => go({ type: "sms" });
  $("btnSettings").onclick = () => { renderSettings(); $("settingsModal").hidden = false; };
  $("btnSettingsClose").onclick = () => ($("settingsModal").hidden = true);
  $("lang").onchange = (e) => { lang = e.target.value; localStorage.setItem("lang", lang); applyLang(); };
  $("optClipboard").onchange = async (e) => { await invoke("set_clipboard_sync", { enabled: e.target.checked }); refresh(); };
  $("optToasts").onchange = async (e) => { await invoke("set_toasts", { enabled: e.target.checked }); refresh(); };
  let searchTimer = null;
  $("search").addEventListener("input", (e) => {
    search = e.target.value;
    clearTimeout(searchTimer);
    searchTimer = setTimeout(() => load(true), 250);
  });
  for (const m of ["pairModal", "settingsModal", "smsModal"]) {
    $(m).addEventListener("click", (e) => { if (e.target.id === m) (m === "pairModal" ? closePair() : ($(m).hidden = true)); });
  }
  setInterval(refresh, 15000); // picks up network/IP changes

  listen("bridge", (e) => onBridge(e.payload));
  listen("replyable", (e) => {
    const k = `${e.payload.deviceId}|${e.payload.key}`;
    if (!replyable.has(k)) {
      replyable.add(k);
      if (view.type === "all" || view.type === "app") renderNotes($("list"));
    }
  });
  // Drag files from Explorer onto the window to send them to the phone.
  try {
    tauri.webview.getCurrentWebview().onDragDropEvent((e) => {
      const p = e.payload;
      document.body.classList.toggle("dropping", p.type === "enter" || p.type === "over");
      if (p.type === "drop") { document.body.classList.remove("dropping"); sendFiles(p.paths); }
    });
  } catch (e) { console.error(e); }
  listen("clip_sent", () => toast(t("clipSent")));
  listen("sms", async (e) => {
    await refresh();
    if (e.payload.added) toast(t("smsSynced", { n: num(e.payload.added) }));
    if (view.type === "sms" || view.type === "thread") load(true);
  });

  (async () => { await refresh(); await loadApps(); applyLang(); })();
})();
