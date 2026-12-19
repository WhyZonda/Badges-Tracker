function getTauriInvoke() {
  return window.__TAURI__?.core?.invoke || window.__TAURI_INTERNALS__?.invoke || null;
}

async function invoke(cmd, args = {}) {
  const tauriInvoke = getTauriInvoke();
  if (typeof tauriInvoke === "function") {
    return tauriInvoke(cmd, args);
  }
  const res = await fetch(`/api/${cmd}`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(args),
  });
  const json = await res.json();
  if (!json.ok) throw new Error(json.error || `HTTP ${res.status}`);
  return json.data;
}

function listen(ev, cb) {
  if (window.__TAURI__?.event?.listen) {
    return window.__TAURI__.event.listen(ev, cb);
  }
  return Promise.resolve(() => {});
}

const TAB_TITLES = {
  overview: "Главное",
  badges: "Выбор значков",
  drops: "Twitch Drops",
  settings: "Настройки",
};

let currentTab = "overview";
let snapshot = null;
let badgesFeed = [];
let dropsList = [];
let dropFilter = "games";
let selectedGameIdx = 0;
let searchQuery = "";
let authPollTimer = null;
let gatePollTimer = null;
let currentGateCode = "";
let currentGateUrl = "https://www.twitch.tv/activate";

function esc(str) {
  return String(str ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

function safeUrl(raw) {
  const s = String(raw ?? "").trim();
  if (!s) return "";
  if (/^https?:\/\//i.test(s) || /^data:image\/(png|jpe?g|webp|gif);base64,/i.test(s)) {
    return esc(s);
  }
  return "";
}

function fmtDur(sec) {
  const s = Math.max(0, Math.floor(sec));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const r = s % 60;
  if (h > 0) return `${h}ч ${String(m).padStart(2, "0")}м`;
  if (m > 0) return `${m}м ${String(r).padStart(2, "0")}с`;
  return `${r}с`;
}

function fmtEnd(iso) {
  if (!iso) return "—";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString("ru-RU", { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });
}

// ── Twitch Device Code Registration / Login Gate ────────────────────────────
function playAuthIntro() {
  const wrap = document.querySelector(".auth-card-wrap");
  if (!wrap) return;
  wrap.classList.remove("ready");
  // Wait for WebView2 native window to finish painting before running intro
  setTimeout(() => {
    requestAnimationFrame(() => {
      wrap.classList.add("ready");
    });
  }, 180);
}

function showAuthGate() {
  document.getElementById("auth-screen").classList.remove("hidden");
  document.getElementById("app-shell").classList.add("hidden");
  document.getElementById("gate-start-box").classList.remove("hidden");
  document.getElementById("gate-code-box").classList.add("hidden");
  document.getElementById("auth-error").classList.add("hidden");
  playAuthIntro();
}

async function beginGateTwitchAuth() {
  const errEl = document.getElementById("auth-error");
  errEl.classList.add("hidden");
  document.getElementById("gate-start-box").classList.add("hidden");
  document.getElementById("gate-code-box").classList.remove("hidden");
  const codeEl = document.getElementById("gate-code-val");
  const hintEl = document.getElementById("gate-code-hint");
  codeEl.textContent = "••••-••••";
  hintEl.textContent = "Запрашиваю одноразовый код у Twitch...";

  try {
    const dev = await invoke("start_twitch_auth");
    currentGateCode = dev.user_code;
    const baseUrl = (dev.verification_uri || "https://www.twitch.tv/activate").split("?")[0];
    currentGateUrl = `${baseUrl}?device-code=${encodeURIComponent(currentGateCode)}`;
    codeEl.textContent = currentGateCode;
    try {
      await navigator.clipboard.writeText(currentGateCode);
      hintEl.textContent = "Код скопирован — нажми «Открыть Twitch» ниже";
    } catch {
      hintEl.textContent = "Нажми «Открыть Twitch» — код подставится автоматически";
    }

    if (gatePollTimer) clearInterval(gatePollTimer);
    gatePollTimer = setInterval(async () => {
      try {
        const login = await invoke("poll_twitch_auth", { deviceCode: dev.device_code });
        if (login) {
          clearInterval(gatePollTimer);
          gatePollTimer = null;
          hintEl.textContent = `Успешно! Добро пожаловать, @${login}`;
          await bootWorkspace();
        }
      } catch (err) {
        clearInterval(gatePollTimer);
        gatePollTimer = null;
        errEl.textContent = String(err);
        errEl.classList.remove("hidden");
      }
    }, Math.max(3500, (dev.interval || 5) * 1000));
  } catch (err) {
    errEl.textContent = String(err);
    errEl.classList.remove("hidden");
    document.getElementById("gate-start-box").classList.remove("hidden");
    document.getElementById("gate-code-box").classList.add("hidden");
  }
}

document.getElementById("btn-gate-start").addEventListener("click", beginGateTwitchAuth);
document.getElementById("btn-gate-retry").addEventListener("click", beginGateTwitchAuth);
document.getElementById("btn-gate-copy").addEventListener("click", async () => {
  if (!currentGateCode) return;
  try {
    await navigator.clipboard.writeText(currentGateCode);
    document.getElementById("gate-code-hint").textContent = "Код скопирован в буфер обмена!";
  } catch {}
});
document.getElementById("btn-gate-open").addEventListener("click", () => {
  invoke("open_external_url", { url: currentGateUrl });
});

async function bootAuthOrApp() {
  try {
    const snap = await invoke("get_snapshot");
    snapshot = snap;
    if (!snap || !snap.active_account) {
      showAuthGate();
    } else {
      await bootWorkspace();
    }
  } catch (err) {
    showAuthGate();
  }
}

async function bootWorkspace() {
  const authEl = document.getElementById("auth-screen");
  const shellEl = document.getElementById("app-shell");
  if (!authEl.classList.contains("hidden")) {
    authEl.classList.add("leaving");
    setTimeout(() => {
      authEl.classList.remove("leaving");
      authEl.classList.add("hidden");
    }, 260);
  }
  shellEl.classList.add("pre-enter");
  shellEl.classList.remove("hidden");
  await refreshSnapshot();
  setTimeout(() => {
    requestAnimationFrame(() => {
      shellEl.classList.remove("pre-enter");
      shellEl.classList.add("entering");
      moveNavIndicator();
      setTimeout(() => shellEl.classList.remove("entering"), 700);
    });
  }, 160);
  loadBadgesFeed(true);
  loadDropsGrouped();
  setTimeout(() => checkGithubUpdate(false), 2500);
}

// ── Navigation & Top Controls ───────────────────────────────────────────────
document.querySelectorAll(".nav-item").forEach((btn) => {
  btn.addEventListener("click", () => switchTab(btn.dataset.tab));
});

function moveNavIndicator() {
  const ind = document.getElementById("nav-indicator");
  const active = document.querySelector(".nav-item.active");
  if (!ind || !active) return;
  const top = active.offsetTop + Math.round((active.offsetHeight - 20) / 2);
  ind.style.transform = `translateY(${top}px)`;
  ind.style.opacity = "1";
}

function switchTab(tab) {
  currentTab = tab;
  document.querySelectorAll(".nav-item").forEach((b) => b.classList.toggle("active", b.dataset.tab === tab));
  document.querySelectorAll(".tab-view").forEach((v) => v.classList.toggle("active", v.id === `tab-${tab}`));
  document.getElementById("crumb-title").textContent = TAB_TITLES[tab] || tab;
  requestAnimationFrame(moveNavIndicator);
  if (tab === "badges" && badgesFeed.length === 0) loadBadgesFeed();
  if (tab === "drops" && dropsList.length === 0) loadDropsGrouped();
}

document.getElementById("global-search")?.addEventListener("input", (e) => {
  searchQuery = e.target.value.trim().toLowerCase();
  if (currentTab === "badges") renderBadgesGrid();
  if (currentTab === "drops") renderDropsPane();
});

document.getElementById("btn-tray")?.addEventListener("click", () => invoke("hide_to_tray"));

document.getElementById("btn-home-pick")?.addEventListener("click", () => switchTab("badges"));
document.getElementById("btn-home-pick-drops")?.addEventListener("click", () => switchTab("drops"));

let farmWarnTimer = null;

function showHomeFarmWarn(msg) {
  const warnEl = document.getElementById("home-farm-warn");
  const textEl = document.getElementById("home-farm-warn-text");
  if (!warnEl) return;
  if (farmWarnTimer) clearTimeout(farmWarnTimer);
  if (textEl) textEl.textContent = msg;
  else warnEl.textContent = msg;
  warnEl.classList.remove("hidden", "fading-out");
  // Restart entrance animation cleanly
  warnEl.style.animation = "none";
  void warnEl.offsetWidth;
  warnEl.style.animation = "";
  farmWarnTimer = setTimeout(() => {
    warnEl.classList.add("fading-out");
    setTimeout(() => {
      warnEl.classList.add("hidden");
      warnEl.classList.remove("fading-out");
    }, 300);
  }, 2600);
}

async function triggerFarmToggle() {
  if (!snapshot) return;
  if (String(snapshot.runtime?.state_label || "").startsWith("Сессия Twitch истекла")) {
    switchTab("settings");
    startTwitchAuth();
    return;
  }
  if (snapshot.runtime.running) {
    await invoke("stop_miner");
    await refreshSnapshot();
    return;
  }
  try {
    await invoke("start_miner");
    await refreshSnapshot();
  } catch (err) {
    const msg = String(err || "Сначала выберите значок или Twitch Drops").replace(/^Error:\s*/, "");
    showHomeFarmWarn(msg);
    switchTab("overview");
  }
}

document.getElementById("btn-home-farm")?.addEventListener("click", triggerFarmToggle);

document.getElementById("btn-banner-link")?.addEventListener("click", () => {
  switchTab("settings");
  startTwitchAuth();
});

function closeAnimated(el, ms = 180) {
  if (!el || el.classList.contains("hidden") || el.classList.contains("closing")) return;
  el.classList.add("closing");
  setTimeout(() => {
    el.classList.remove("closing");
    el.classList.add("hidden");
  }, ms);
}

function toggleAnimated(el, ms = 160) {
  if (!el) return;
  if (el.classList.contains("hidden") || el.classList.contains("closing")) {
    el.classList.remove("closing", "hidden");
  } else {
    closeAnimated(el, ms);
  }
}

document.getElementById("btn-bell").addEventListener("click", async (e) => {
  e.stopPropagation();
  toggleAnimated(document.getElementById("notif-popover"), 160);
  if (snapshot?.runtime) snapshot.runtime.unread_notifications = 0;
  const badge = document.getElementById("bell-badge");
  if (badge) {
    badge.textContent = "0";
    badge.classList.add("hidden");
  }
  try {
    await invoke("mark_notifications_read");
  } catch {}
});

// Open the channel currently watched by the miner from the overview card.
// Use delegated handling so the dynamically-rendered button works reliably
// in both Tauri WebView2 and the browser preview.
document.addEventListener("click", (e) => {
  const trigger = e.target.closest("[data-open-twitch]");
  if (!trigger) return;
  const login = trigger.getAttribute("data-open-twitch");
  if (login) {
    e.preventDefault();
    invoke("open_external_url", { url: `https://www.twitch.tv/${encodeURIComponent(login)}` });
  }
});

document.addEventListener("click", (e) => {
  const pop = document.getElementById("notif-popover");
  const bell = document.getElementById("btn-bell");
  if (!pop || pop.classList.contains("hidden")) return;
  if (!pop.contains(e.target) && (!bell || !bell.contains(e.target))) {
    closeAnimated(pop, 160);
  }
});

// ── Snapshot & Overview ─────────────────────────────────────────────────────
async function refreshSnapshot() {
  snapshot = await invoke("get_snapshot");
  if (!snapshot.active_account) {
    showAuthGate();
    return;
  }

  const acc = snapshot.active_account;
  const rt = snapshot.runtime;
  const displayName = acc.display_name || acc.login;

  document.getElementById("welcome-title").textContent = `С возвращением, ${displayName}!`;
  document.getElementById("user-plan-pill").textContent = "PRO";
  const avEl = document.getElementById("user-avatar");
  if (avEl) {
    if (acc.profile_image_url) {
      avEl.innerHTML = `<img class="avatar-img" src="${safeUrl(acc.profile_image_url)}" alt="${esc(displayName)}" />`;
    } else {
      avEl.textContent = displayName.slice(0, 1).toUpperCase();
    }
  }
  document.getElementById("sidebar-username").textContent = displayName;
  document.getElementById("sidebar-twitch").textContent = `@${acc.login}`;

  const authExpired = String(snapshot.runtime?.state_label || "").startsWith("Сессия Twitch истекла");
  const homeFarmBtn = document.getElementById("btn-home-farm");
  if (homeFarmBtn) {
    homeFarmBtn.textContent = rt.running ? "Остановить сбор" : "Начать сбор";
    homeFarmBtn.classList.toggle("stop-mode", rt.running);
  }
  const homeStage = document.getElementById("home-stage");
  if (homeStage) homeStage.classList.toggle("farming", rt.running);

  const st = acc?.settings || {};
  const targetBadge = (st.target_badges || [])[0];
  const targetGame = (st.target_game_drops || [])[0];
  const targetPill = document.getElementById("home-target-pill");
  const targetText = document.getElementById("home-target-text");
  const targetIcon = document.getElementById("home-target-icon");
  const wNow = rt.running && (rt.watching || [])[0];
  if (targetPill && targetText) {
    let iconSrc = "";
    if (wNow) {
      if (wNow.role === "pokemon") {
        targetText.textContent = "Активный режим: Эволюция покемона (20 мин/день)";
        const pokeFeed = badgesFeed.find((b) => b.kind === "pokemon");
        iconSrc = pokeFeed?.badge_icons?.[0]?.image_url || pokeFeed?.image_urls?.[0] || "";
      } else if (wNow.role === "game_drop") {
        targetText.textContent = `Выбранная игра: ${wNow.game_name}`;
        const grp = dropsList.find((g) => g.game_name.toLowerCase() === String(wNow.game_name || "").toLowerCase());
        iconSrc = grp?.box_url || grp?.rewards?.[0]?.image_url || "";
      } else {
        targetText.textContent = wNow.reason || `Выбранный значок: ${targetBadge?.title || ""}`;
        const feedItem = badgesFeed.find((b) =>
          (st.target_badges || []).some((tb) => tb.post_id === b.post_id && String(wNow.reason || "").toLowerCase().includes(b.title.toLowerCase()))
        ) || badgesFeed.find((b) => b.post_id === targetBadge?.post_id);
        iconSrc = feedItem?.badge_icons?.[0]?.image_url || feedItem?.image_urls?.[0] || targetBadge?.image_url || "";
      }
      targetPill.classList.add("picked");
    } else if (targetBadge) {
      targetText.textContent = `Выбранный значок: ${targetBadge.title}`;
      targetPill.classList.add("picked");
      const feedItem = badgesFeed.find((b) => b.post_id === targetBadge.post_id);
      iconSrc = feedItem?.badge_icons?.[0]?.image_url || feedItem?.image_urls?.[0] || targetBadge.image_url || "";
    } else if (targetGame) {
      targetText.textContent = `Выбранная игра: ${targetGame}`;
      targetPill.classList.add("picked");
      const grp = dropsList.find((g) => g.game_name.toLowerCase() === targetGame.toLowerCase());
      iconSrc = grp?.box_url || grp?.rewards?.[0]?.image_url || "";
    } else if (st.auto_pokemon_evo) {
      targetText.textContent = "Активный режим: Эволюция покемона (20 мин/день)";
      targetPill.classList.add("picked");
    } else {
      targetText.textContent = "Цель не выбрана";
      targetPill.classList.remove("picked");
    }
    if (targetIcon) {
      if (iconSrc) {
        targetIcon.src = iconSrc;
        targetIcon.classList.remove("hidden");
      } else {
        targetIcon.classList.add("hidden");
      }
    }
  }
  if (targetBadge || targetGame || st.auto_pokemon_evo) {
    document.getElementById("home-farm-warn")?.classList.add("hidden");
  }

  const watchingNames = (rt.watching || []).map((t) => t.channel_display || t.channel_login).filter(Boolean);
  let processTitle = "Система готова к работе";
  if (rt.running) {
    if (!watchingNames.length) {
      processTitle = rt.state_label || "Поиск подходящей трансляции…";
    } else if (rt.last_heartbeat_ok) {
      processTitle = "Активный сбор награды";
    } else {
      processTitle = "Установка соединения с трансляцией…";
    }
  }
  const stEl = document.getElementById("miner-state-text");
  if (stEl) stEl.textContent = processTitle;

  renderWatchingCards(rt.watching, acc);
  renderHomeQueue(st, rt);
  updateBadgesSelectionInPlace();
  updateDropsButtonInPlace();
  renderNotifications(rt.notifications || [], rt.unread_notifications || 0);
  renderSettingsState(snapshot);
  if (snapshot?.ui_theme && typeof window.applySavedTheme === "function") {
    window.applySavedTheme(snapshot.ui_theme);
  }
}

function getActiveQueueItems() {
  const st = snapshot?.active_account?.settings || {};
  const rt = snapshot?.runtime || {};
  const w0 = (rt.watching || [])[0];
  const queue = [];

  (st.target_badges || []).forEach((b) => {
    const feed = badgesFeed.find((x) => x.post_id === b.post_id);
    if (feed?.owned) return;
    const icon = feed?.badge_icons?.[0]?.image_url || feed?.image_urls?.[0] || b.image_url || "";
    const isNow =
      Boolean(rt?.running && w0) &&
      ((b.kind === "pokemon" && w0.role === "pokemon") ||
        (w0.role === "badge" &&
          (String(w0.reason || "").toLowerCase().includes(b.title.toLowerCase()) ||
            (b.keywords || []).some((k) => k.length >= 3 && String(w0.campaign_name || "").toLowerCase().includes(k.toLowerCase())))));
    queue.push({ kind: "badge", id: String(b.post_id), postId: b.post_id, name: b.title, icon, isNow });
  });

  (st.target_game_drops || []).forEach((g) => {
    const grp = dropsList.find((x) => x.game_name.toLowerCase() === g.toLowerCase());
    const icon = grp?.box_url || grp?.rewards?.[0]?.image_url || "";
    const isNow = Boolean(rt?.running && w0 && w0.role === "game_drop" && String(w0.game_name || "").toLowerCase() === g.toLowerCase());
    queue.push({ kind: "game", id: g, name: g, icon, isNow });
  });

  if (st.auto_pokemon_evo && !(st.target_badges || []).some((b) => b.kind === "pokemon")) {
    const pokeFeed = badgesFeed.find((x) => x.kind === "pokemon");
    const isNow = Boolean(rt?.running && w0 && w0.role === "pokemon");
    const pokeIcon = pokeFeed?.badge_icons?.[0]?.image_url || pokeFeed?.image_urls?.[0] || "";
    queue.push({ kind: "pokemon", id: "auto", name: "Эволюция покемона", icon: pokeIcon, isNow });
  }

  return queue;
}

function renderHomeQueue(st, rt) {
  const bar = document.getElementById("home-queue-bar");
  const listEl = document.getElementById("home-queue-list");
  const titleEl = document.getElementById("hq-title");
  if (!bar || !listEl) return;

  const queue = getActiveQueueItems();

  if (!queue.length) {
    bar.classList.add("hidden");
    listEl.innerHTML = "";
    return;
  }

  bar.classList.remove("hidden");
  if (titleEl) titleEl.textContent = `Очередь сбора (${queue.length})`;
  const noStreamSet = new Set(rt?.no_stream_keys || []);
  listEl.innerHTML = queue
    .map((q, i) => {
      const qKey =
        q.kind === "badge"
          ? `badge:${q.postId}`
          : q.kind === "game"
          ? `game:${String(q.id).toLowerCase()}`
          : "pokemon:auto";
      const isNoStream = Boolean(rt?.running) && !q.isNow && noStreamSet.has(qKey);
      const stateText = q.isNow ? "В работе" : isNoStream ? "Не удалось найти" : "В очереди";
      const tipAttr = isNoStream
        ? ` data-tip="На данный момент не удалось найти нужные трансляции" title="На данный момент не удалось найти нужные трансляции"`
        : "";
      return `
      <div class="hq-chip ${q.isNow ? "active" : isNoStream ? "no-stream" : ""}"${tipAttr}>
        <span class="hq-num">${i + 1}</span>
        ${q.icon ? `<img class="hq-icon" src="${safeUrl(q.icon)}" alt="" />` : ""}
        <span class="hq-name" title="${esc(q.name)}">${esc(q.name)}</span>
        <span class="hq-state">${stateText}</span>
        <button type="button" class="hq-del" data-hq-kind="${esc(q.kind)}" data-hq-id="${esc(q.id)}" title="Убрать из очереди">×</button>
      </div>
    `;
    })
    .join("");

  listEl.querySelectorAll(".hq-del").forEach((btn) => {
    btn.addEventListener("click", async () => {
      await invoke("remove_queue_item", { kind: btn.dataset.hqKind, id: btn.dataset.hqId });
      await refreshSnapshot();
    });
  });
}

document.getElementById("btn-hq-clear")?.addEventListener("click", async () => {
  await invoke("remove_queue_item", { kind: "all", id: "" });
  await refreshSnapshot();
});

function updateHomeCatalogStats() {
  const gamesSub = document.getElementById("kpi-games-sub");
  if (gamesSub) gamesSub.textContent = `Игровых дропсов: ${dropsList.length}`;
  const ownedCnt = badgesFeed.filter((b) => b.owned).length;
  const ownedEl = document.getElementById("kpi-badges-owned");
  if (ownedEl) ownedEl.textContent = String(ownedCnt || snapshot?.active_account?.owned_badges_count || 0);
  const badgesSub = document.getElementById("kpi-badges-sub");
  if (badgesSub) badgesSub.textContent = `Доступно сейчас: ${badgesFeed.length}`;
}

function renderHomeTargets(st) {
  const box = document.getElementById("home-targets-list");
  if (!box) return;
  const chips = [];
  const badgeTargets = st.target_badges || [];
  const active = (snapshot?.runtime?.watching || []).find((t) => t.role === "badge");
  const activeText = active ? `${active.reason || ""} ${active.campaign_name || ""}`.toLowerCase() : "";
  let activeId = null;
  if (active) {
    const found = badgeTargets.find((b) => [b.title, ...(b.keywords || [])]
      .map((x) => String(x || "").trim().toLowerCase())
      .filter((x) => x.length >= 3)
      .some((x) => activeText.includes(x)));
    activeId = found?.post_id ?? (badgeTargets.length === 1 ? badgeTargets[0].post_id : null);
  }
  badgeTargets.forEach((b, idx) => {
    const isActive = activeId === b.post_id;
    chips.push(`<span class="home-target-chip ${isActive ? "active" : ""}"><span class="queue-index">${idx + 1}</span><span class="chip-kind">${isActive ? "Сейчас" : b.kind === "pokemon" ? "Покемон" : "Значок"}</span>${esc(b.title)}</span>`);
  });
  (st.target_game_drops || []).forEach((g, idx) => {
    chips.push(`<span class="home-target-chip game"><span class="queue-index">${badgeTargets.length + idx + 1}</span><span class="chip-kind">Дропс</span>${esc(g)}</span>`);
  });
  if (chips.length) {
    const activeLabel = activeId ? " · сейчас фармится" : "";
    box.dataset.queueState = activeLabel;
  }
  box.innerHTML = chips.length
    ? chips.join("")
    : `<div class="home-empty-inline">Цели не выбраны — выбери значок или игру во вкладках слева.</div>`;
}

document.getElementById("btn-home-inv-refresh")?.addEventListener("click", loadHomeUnfinishedDrops);

async function loadHomeUnfinishedDrops() {
  const box = document.getElementById("home-unfinished-list");
  const sub = document.getElementById("home-unfinished-sub");
  if (!box) return;
  if (!snapshot?.active_account) {
    box.innerHTML = `<div class="home-empty-inline">Подключи аккаунт Twitch, чтобы видеть незавершённые дропсы.</div>`;
    return;
  }
  try {
    const inv = await invoke("get_inventory");
    const camps = (inv.dropCampaignsInProgress || []).filter((c) => {
      const drops = c.timeBasedDrops || [];
      return drops.some((d) => !d.self?.isClaimed && d.requiredMinutesWatched > 0);
    });
    if (sub) {
      sub.textContent = camps.length
        ? `В процессе: ${camps.length}`
        : "Нет начатых незавершённых дропсов";
    }
    if (!camps.length) {
      box.innerHTML = `<div class="home-empty-inline">Сейчас нет начатых незавершённых дропсов на аккаунте.</div>`;
      return;
    }
    box.innerHTML = camps
      .slice(0, 6)
      .map((c) => {
        const drops = (c.timeBasedDrops || []).filter((d) => d.requiredMinutesWatched > 0 && !d.self?.isClaimed);
        const firstBen = drops[0]?.benefitEdges?.[0]?.benefit;
        const isBadge = firstBen?.distributionType === "BADGE" || (c.name || "").toLowerCase().includes("badge");
        const iconUrl = isBadge
          ? (firstBen?.imageAssetURL || c.imageURL || c.game?.boxArtURL || "")
          : (c.game?.boxArtURL || firstBen?.imageAssetURL || c.imageURL || "");
        const tagLabel = isBadge ? "Значок Twitch" : (c.game?.name || "Игровой дропс");

        // Show up to 2 most progressed / next unfinished drops cleanly
        const sortedDrops = [...drops].sort((a, b) => (a.requiredMinutesWatched || 0) - (b.requiredMinutesWatched || 0));
        const showDrops = sortedDrops.slice(0, 2);
        const extraCnt = Math.max(0, sortedDrops.length - showDrops.length);
        const barsHtml = showDrops
          .map((d) => {
            const cur = d.self?.currentMinutesWatched || 0;
            const req = d.requiredMinutesWatched || 0;
            const pct = req > 0 ? Math.min(100, (cur / req) * 100) : 0;
            const dName = d.benefitEdges?.[0]?.benefit?.name || d.name || "Награда";
            return `
              <div class="unf-drop-row">
                <div class="unf-drop-top">
                  <span>${esc(dName)}</span>
                  <span>${cur}/${req} мин</span>
                </div>
                <div class="progress-track"><div class="progress-fill" style="width:${pct}%"></div></div>
              </div>
            `;
          })
          .join("");

        return `
          <div class="unf-card">
            <div class="unf-head">
              ${iconUrl ? `<img class="unf-icon ${isBadge ? "badge" : ""}" src="${safeUrl(iconUrl)}" loading="lazy" alt="" />` : `<div class="unf-icon"></div>`}
              <div class="unf-meta">
                <div class="unf-title">${esc(c.name)}</div>
                <div class="unf-kind-row">
                  <span class="unf-kind-pill ${isBadge ? "badge" : ""}">${esc(tagLabel)}</span>
                  ${extraCnt > 0 ? `<span style="font-size:11px;color:var(--muted);">+ ещё ${extraCnt}</span>` : ""}
                </div>
              </div>
            </div>
            ${barsHtml}
          </div>
        `;
      })
      .join("");
  } catch (err) {
    box.innerHTML = `<div class="home-empty-inline">Ошибка загрузки: ${esc(err)}</div>`;
  }
}

document.querySelectorAll("[data-jump]").forEach((btn) => {
  btn.addEventListener("click", () => switchTab(btn.dataset.jump));
});

const ROLE_LABELS = {
  badge: "Значок",
  game_drop: "Twitch Drops",
  pokemon: "Покемон",
};

function renderWatchingCards(watching, acc) {
  const box = document.getElementById("watching-list");
  const progWrap = document.getElementById("home-progress-wrap");
  const progFill = document.getElementById("home-progress-fill");
  const progLbl = document.getElementById("home-progress-label");
  if (!box) return;
  if (!watching || watching.length === 0) {
    box.innerHTML = "";
    progWrap?.classList.add("is-empty");
    return;
  }
  let pct = null;
  let pctText = "";
  box.innerHTML = watching
    .map((t) => {
      const roleTxt = ROLE_LABELS[t.role] || "Стрим";
      const startedAt = Number(t.started_at || 0);
      let prog = "";
      const fmtRem = (m) => (m >= 60 ? `${Math.floor(m / 60)} ч ${m % 60} мин` : `${m} мин`);
      if (t.drop_progress && t.drop_progress.required > 0) {
        const cur = Number(t.drop_progress.current || 0);
        const req = Number(t.drop_progress.required || 0);
        const rem = Math.max(0, req - cur);
        pct = Math.min(100, Math.round((cur / req) * 100));
        pctText = rem > 0 ? `Осталось ${fmtRem(rem)} · ${pct}%` : `Готово к получению · 100%`;
      } else if (t.role === "pokemon") {
        const pm = Number(acc?.settings?.pokemon_today_minutes || 0);
        const rem = Math.max(0, 20 - pm);
        pct = Math.min(100, Math.round((pm / 20) * 100));
        pctText = rem > 0 ? `Осталось ${fmtRem(rem)} · ${pct}%` : `Готово · 100%`;
      }
      const metaHtml = startedAt > 0
        ? ""
        : `<span class="watch-inline-meta">Синхронизация потока…</span>`;
      const liveDot = startedAt > 0 ? `<span class="live-dot" title="В эфире"></span>` : "";
      return `
        <span class="watch-inline-item">
          <span class="watch-role-pill">${roleTxt}</span>
          ${liveDot}
          <button class="watch-inline-link" data-open-twitch="${esc(t.channel_login)}" title="Открыть канал на Twitch">${esc(t.channel_display)} (${esc(t.game_name)}) ↗</button>
          ${metaHtml}
        </span>
      `;
    })
    .join("");

  if (progWrap && progFill && progLbl) {
    if (pct !== null) {
      progWrap.classList.remove("is-empty");
      progFill.style.width = `${pct}%`;
      progLbl.textContent = pctText;
    } else {
      progWrap.classList.add("is-empty");
    }
  }
}

window.openTwitch = (login) => invoke("open_external_url", { url: `https://www.twitch.tv/${encodeURIComponent(String(login || "").replace(/^@/, ""))}` });

function renderTelemetryChart(hist) {
  const svg = document.getElementById("telemetry-svg");
  const pts = hist.length >= 2 ? hist : [0, 0, 0, 0, 0, 0];
  const maxVal = Math.max(5, ...pts);
  const w = 400;
  const h = 130;
  const stepX = w / (pts.length - 1);
  const coords = pts.map((v, i) => [i * stepX, h - 14 - (v / maxVal) * (h - 28)]);
  const lineD = coords.map((p, i) => `${i === 0 ? "M" : "L"}${p[0].toFixed(1)},${p[1].toFixed(1)}`).join(" ");
  const areaD = `${lineD} L${w},${h} L0,${h} Z`;
  svg.innerHTML = `
    <defs>
      <linearGradient id="areaGrad" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="#a78bfa" stop-opacity="0.32"/>
        <stop offset="100%" stop-color="#a78bfa" stop-opacity="0.0"/>
      </linearGradient>
    </defs>
    <path d="${areaD}" fill="url(#areaGrad)"/>
    <path d="${lineD}" fill="none" stroke="#a78bfa" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
  `;
}

function renderLogs(logs) {
  const box = document.getElementById("logs-box");
  if (!box) return;
  if (!logs.length) {
    box.innerHTML = `<div>Журнал пока пуст.</div>`;
    return;
  }
  box.innerHTML = logs.map((l) => `<div>${esc(l)}</div>`).join("");
}

function renderClaimToasts(toasts) {
  const stack = document.getElementById("claim-toast-stack");
  if (!stack) return;
  const current = Array.from(stack.querySelectorAll(".claim-toast")).map((el) => el.dataset.toastText);
  if (current.length === toasts.length && current.every((t, i) => t === toasts[i])) {
    return;
  }
  stack.innerHTML = toasts
    .map(
      (txt) => `
      <div class="claim-toast" data-toast-text="${esc(txt)}">
        <div class="claim-toast-body">
          <span class="claim-toast-dot"></span>
          <div>
            <div class="claim-toast-title">Награда получена</div>
            <div class="claim-toast-text">${esc(txt)}</div>
          </div>
        </div>
        <button class="claim-toast-close" type="button">Закрыть</button>
      </div>
    `
    )
    .join("");
  stack.querySelectorAll(".claim-toast-close").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const card = btn.closest(".claim-toast");
      const txt = card?.dataset.toastText || "";
      card?.remove();
      try {
        await invoke("dismiss_claim_toast", { text: txt });
      } catch {}
    });
  });
}

// 3D Tilt on badge & reward cards
document.addEventListener("mousemove", (e) => {
  const card = e.target.closest(".badge-card, .reward-card");
  if (!card) return;
  const r = card.getBoundingClientRect();
  const x = ((e.clientX - r.left) / r.width) * 100;
  const y = ((e.clientY - r.top) / r.height) * 100;
  const rx = ((y - 50) / 50) * -4.5;
  const ry = ((x - 50) / 50) * 4.5;
  card.style.transform = `perspective(700px) rotateX(${rx.toFixed(2)}deg) rotateY(${ry.toFixed(2)}deg) translateY(-2px)`;
});

document.addEventListener("mouseout", (e) => {
  const card = e.target.closest(".badge-card, .reward-card");
  if (!card) return;
  if (!card.contains(e.relatedTarget)) {
    card.style.transform = "";
  }
});

function renderNotifications(items, unreadCount = 0) {
  const badge = document.getElementById("bell-badge");
  if (badge) {
    const cnt = Number(unreadCount || 0);
    if (cnt > 0) {
      badge.textContent = cnt > 9 ? "9+" : String(cnt);
      badge.classList.remove("hidden");
    } else {
      badge.textContent = "0";
      badge.classList.add("hidden");
    }
  }
  const list = document.getElementById("notif-list");
  if (!items.length) {
    list.innerHTML = `<div style="color:var(--muted);font-size:12px;">Новых уведомлений пока нет.</div>`;
    return;
  }
  list.innerHTML = items.map((n) => `<div class="notif-item">${esc(n)}</div>`).join("");
}

// ── Badges Selector (Auto-loaded Images) ────────────────────────────────────
async function loadBadgesFeed(force = false) {
  try {
    badgesFeed = await invoke("get_badges_feed", { force: Boolean(force) });
    document.getElementById("nav-badges-cnt").textContent = String(badgesFeed.length);
    updateHomeCatalogStats();
    renderBadgesGrid();
  } catch (err) {
    document.getElementById("badges-summary").textContent = `Ошибка загрузки значков: ${err}`;
  }
}

function renderBadgesGrid() {
  const grid = document.getElementById("badges-grid");
  const targets = snapshot?.active_account?.settings?.target_badges || [];
  const targetIds = new Set(targets.map((t) => t.post_id));
  const activeTarget = (snapshot?.runtime?.watching || []).find((t) => t.role === "badge");
  const activeText = activeTarget
    ? `${activeTarget.reason || ""} ${activeTarget.campaign_name || ""}`.toLowerCase()
    : "";
  let activeBadgeId = null;
  if (activeTarget) {
    const match = targets.find((t) => {
      const words = [t.title, ...(t.keywords || [])]
        .map((x) => String(x || "").trim().toLowerCase())
        .filter((x) => x.length >= 3);
      return words.some((word) => activeText.includes(word));
    });
    activeBadgeId = match?.post_id ?? (targets.length === 1 ? targets[0].post_id : null);
  }
  const queue = getActiveQueueItems();
  const hasQueue = Boolean(snapshot?.runtime?.running || queue.length > 0);
  const ownedCnt = badgesFeed.filter((b) => b.owned).length;
  const nowItem = queue.find((q) => q.isNow);
  document.getElementById("badges-summary").innerHTML =
    `Всего: <strong>${badgesFeed.length}</strong> · Получено: <strong>${ownedCnt}</strong> · В очереди: <strong>${queue.length}</strong>` +
    (nowItem ? ` · Сейчас: <strong>${esc(nowItem.name)}</strong>` : "");

  const filtered = badgesFeed.filter(
    (p) => !searchQuery || p.title.toLowerCase().includes(searchQuery) || p.how_to.toLowerCase().includes(searchQuery)
  );
  if (!filtered.length) {
    grid.innerHTML = `<div class="empty-state">Подходящих бесплатных значков не найдено.</div>`;
    return;
  }
  grid.innerHTML = filtered
    .map((p) => {
      const qIdx = !p.owned ? queue.findIndex((q) => q.kind === "badge" && q.postId === p.post_id) : -1;
      const isSel = qIdx !== -1;
      const isActive = isSel && queue[qIdx].isNow;
      const cls = p.owned ? "badge-card owned" : isActive ? "badge-card selected active-farm" : isSel ? "badge-card selected" : "badge-card";
      const icons = p.badge_icons || [];
      let showcaseHtml = "";
      if (icons.length > 0) {
        const previewIcons = icons.length > 4 ? icons.slice(0, 4) : icons;
        showcaseHtml =
          previewIcons
            .map(
              (ic) => `
            <div class="badge-icon-item">
              <img class="badge-icon-png" src="${safeUrl(ic.image_url)}" loading="lazy" alt="${esc(ic.name)}" />
              <span class="badge-icon-label" title="${esc(ic.name)}">${esc(ic.name)}</span>
            </div>`
            )
            .join("") +
          (icons.length > 4 ? `<span class="tag-picked" style="align-self:center;">+${icons.length - 4}</span>` : "");
      } else if (p.image_urls?.length) {
        showcaseHtml = `<img class="badge-promo-fallback" src="${safeUrl(p.image_urls[0])}" loading="lazy" alt="" />`;
      } else {
        showcaseHtml = `<span style="color:var(--muted);font-size:12px;">Нет превью</span>`;
      }

      const tagHtml = p.owned
        ? `<span class="tag-owned">Уже есть</span>`
        : isActive
        ? `<span class="tag-picked active">Собирается</span>`
        : isSel
        ? `<span class="tag-picked">Очередь #${qIdx + 1}</span>`
        : "";
      const idleLabel = hasQueue ? "Добавить в очередь" : "Начать сбор";
      const btnHtml = p.owned
        ? `<button class="btn-secondary" disabled style="opacity:.45;cursor:default;">Получен</button>`
        : `<button class="${isSel ? "btn-secondary" : "btn-primary"}" data-pick-id="${p.post_id}">${
            isActive ? "Собирается" : isSel ? `В очереди · #${qIdx + 1}` : idleLabel
          }</button>`;

      return `
        <div class="${cls}" data-badge-card="${p.post_id}">
          <div class="badge-showcase" data-zoom-id="${p.post_id}" title="Нажми, чтобы увеличить">${showcaseHtml}</div>
          <div class="badge-body">
            <div class="badge-title-row">
              <div class="badge-name">${esc(p.title)}</div>
              ${tagHtml}
            </div>
            <div class="badge-desc">${esc(p.how_to || "Бесплатный значок Twitch")}</div>
            <div class="badge-until">${esc(p.until || "Активно сейчас")}</div>
            <div class="badge-actions-row">
              ${btnHtml}
              <button class="btn-ghost-xs" data-zoom-id="${p.post_id}">Подробнее</button>
            </div>
          </div>
        </div>
      `;
    })
    .join("");

  grid.querySelectorAll("[data-zoom-id]").forEach((el) => {
    el.addEventListener("click", () => {
      const pid = Number(el.dataset.zoomId);
      const post = badgesFeed.find((x) => x.post_id === pid);
      if (post) openBadgePreviewModal(post);
    });
  });

  grid.querySelectorAll("[data-pick-id]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const pid = Number(btn.dataset.pickId);
      const post = badgesFeed.find((x) => x.post_id === pid);
      if (!post) return;
      const card = btn.closest("[data-badge-card]");
      const wasSelected = btn.classList.contains("btn-secondary");
      // Optimistic instant UI update (no delay)
      btn.className = wasSelected ? "btn-primary" : "btn-secondary";
      btn.textContent = wasSelected ? "Начать сбор" : "В очереди";
      card?.classList.toggle("targeted", !wasSelected);
      try {
        await invoke("toggle_target_badge", {
          badge: {
            post_id: post.post_id,
            title: post.title,
            kind: post.kind,
            keywords: post.keywords,
            required_minutes: post.required_minutes || 0,
          },
        });
        await refreshSnapshot();
        updateBadgesSelectionInPlace();
      } catch (err) {
        btn.className = wasSelected ? "btn-secondary" : "btn-primary";
        btn.textContent = wasSelected ? "В очереди" : "Начать сбор";
        card?.classList.toggle("targeted", wasSelected);
        alert(String(err));
      }
    });
  });
}

function updateBadgesSelectionInPlace() {
  const queue = getActiveQueueItems();
  const hasQueue = Boolean(snapshot?.runtime?.running || queue.length > 0);
  const idleLabel = hasQueue ? "Добавить в очередь" : "Начать сбор";
  const ownedCnt = badgesFeed.filter((b) => b.owned).length;
  const nowItem = queue.find((q) => q.isNow);
  const sumEl = document.getElementById("badges-summary");
  if (sumEl && badgesFeed.length) {
    sumEl.innerHTML =
      `Всего: <strong>${badgesFeed.length}</strong> · Получено: <strong>${ownedCnt}</strong> · В очереди: <strong>${queue.length}</strong>` +
      (nowItem ? ` · Сейчас: <strong>${esc(nowItem.name)}</strong>` : "");
  }
  document.querySelectorAll("[data-badge-card]").forEach((card) => {
    const pid = Number(card.dataset.badgeCard);
    const btn = card.querySelector("[data-pick-id]");
    const qIdx = queue.findIndex((q) => q.kind === "badge" && q.postId === pid);
    const isSel = qIdx !== -1;
    const isActive = isSel && queue[qIdx].isNow;
    card.classList.toggle("selected", isSel);
    card.classList.toggle("active-farm", isActive);
    const titleRow = card.querySelector(".badge-title-row");
    if (titleRow && !card.classList.contains("owned")) {
      const oldTag = titleRow.querySelector(".tag-picked");
      if (oldTag) oldTag.remove();
      if (isSel) {
        titleRow.insertAdjacentHTML(
          "beforeend",
          isActive ? `<span class="tag-picked active">Собирается</span>` : `<span class="tag-picked">Очередь #${qIdx + 1}</span>`
        );
      }
    }
    if (btn && !btn.disabled) {
      btn.className = isSel ? "btn-secondary" : "btn-primary";
      btn.textContent = isActive ? "Собирается" : isSel ? `В очереди · #${qIdx + 1}` : idleLabel;
    }
  });
}

let modalCycleTimer = null;

function stopModalCycle() {
  if (modalCycleTimer) {
    clearInterval(modalCycleTimer);
    modalCycleTimer = null;
  }
}

function openBadgePreviewModal(post) {
  stopModalCycle();
  const modal = document.getElementById("preview-modal");
  document.getElementById("preview-modal-title").textContent = post.title;
  const body = document.getElementById("preview-modal-body");

  const icons = post.badge_icons?.length
    ? post.badge_icons
    : (post.image_urls || []).slice(0, 1).map((u) => ({ name: post.title, image_url: u }));
  const accent = post.accent_color || "#6366f1";
  const kindLabel = post.kind === "pokemon" ? "ЭВОЛЮЦИЯ ПОКЕМОНА" : "БЕСПЛАТНЫЙ ЗНАЧОК";
  const chatUser = snapshot?.active_account?.login || "viewer";
  const nowStr = new Date().toLocaleTimeString("ru-RU", { hour: "2-digit", minute: "2-digit" });
  const ownedCount = icons.filter((ic) => ic.owned).length;
  const firstUnownedIdx = icons.findIndex((ic) => !ic.owned);
  let curIdx = firstUnownedIdx !== -1 ? firstUnownedIdx : Math.max(0, icons.length - 1);

  const renderIconBox = (ic, idx) => `
      <div class="native-icon-box ${idx === curIdx ? "active" : ""} ${ic.owned ? "is-owned" : ""}" data-chat-idx="${idx}" title="${esc(ic.name)}${ic.owned ? " (получен)" : ""}">
        <img src="${safeUrl(ic.image_url)}" alt="${esc(ic.name)}" />
        ${ic.owned ? `<span class="native-owned-check" aria-hidden="true">✓</span>` : ""}
      </div>`;

  let trayHtml = "";
  if (post.kind === "pokemon") {
    const chains = [
      ["piplup", "prinplup", "empoleon"],
      ["bulbasaur", "ivysaur", "venusaur"],
      ["charmander", "charmeleon", "charizard"],
      ["squirtle", "wartortle", "blastoise"],
      ["gastly", "haunter", "gengar"],
      ["pikachu"],
      ["munchlax", "snorlax"],
      ["psyduck", "golduck"],
      ["slowpoke", "slowbro"],
    ];
    const used = new Set();
    const rows = [];
    chains.forEach((chain) => {
      const members = chain
        .map((name) => {
          const idx = icons.findIndex((ic, i) => !used.has(i) && ic.name.toLowerCase().includes(name));
          if (idx === -1) return null;
          used.add(idx);
          return { ic: icons[idx], idx };
        })
        .filter(Boolean);
      if (members.length) {
        rows.push(
          `<div class="poke-evo-row">${members
            .map((m) => renderIconBox(m.ic, m.idx))
            .join(`<span class="poke-evo-arrow">→</span>`)}</div>`
        );
      }
    });
    const rest = icons
      .map((ic, idx) => (used.has(idx) ? null : { ic, idx }))
      .filter(Boolean);
    if (rest.length) {
      rows.push(`<div class="poke-evo-row">${rest.map((m) => renderIconBox(m.ic, m.idx)).join("")}</div>`);
    }
    trayHtml = `<div class="native-icon-tray compact poke-evo-chains">${rows.join("")}</div>`;
  } else {
    trayHtml = `<div class="native-icon-tray ${icons.length > 6 ? "compact" : ""}">${icons
      .map((ic, idx) => renderIconBox(ic, idx))
      .join("")}</div>`;
  }

  const stageSummary =
    post.kind === "pokemon" && icons.length > 1
      ? `<div class="native-owned-summary">Получено: <strong>${ownedCount}/${icons.length}</strong>${
          firstUnownedIdx !== -1 ? ` · Следующий: <strong>${esc(icons[firstUnownedIdx].name)}</strong>` : " · Все получены"
        }</div>`
      : "";
  const subNames =
    icons.length > 1
      ? `<div id="modal-stage-name" class="native-stage-name">${esc(icons[curIdx].name)}${icons[curIdx].owned ? " · получен" : ""} (${curIdx + 1}/${icons.length})</div>`
      : "";

  body.innerHTML = `
    <div class="native-badge-stage" style="background: radial-gradient(circle at 20% 15%, ${esc(accent)}, #111318 85%), linear-gradient(135deg, ${esc(accent)}, #18181b);">
      <div class="native-badge-glass">
        ${trayHtml}
        <span class="native-kind-pill">${kindLabel}</span>
        <div class="native-title">${esc(post.title)}</div>
        ${stageSummary}
        ${subNames}
        <div class="native-howto">${esc(post.how_to || "Бесплатный значок Twitch")}</div>
        <div class="native-until-pill">
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="10"/><polyline points="12 6 12 12 16 14"/></svg>
          <span>${esc(post.until || "Активно сейчас")}</span>
        </div>
        <div class="native-chat-label">${icons.length > 1 ? "Предпросмотр улучшений в чате Twitch (нажми на иконку)" : "Предпросмотр в чате Twitch"}</div>
        <div class="native-chat-preview">
          <span class="native-chat-time">${nowStr}</span>
          ${icons[curIdx]?.image_url ? `<img id="modal-chat-badge-img" src="${safeUrl(icons[curIdx].image_url)}" alt="" />` : ""}
          <span class="native-chat-user" style="color:${esc(accent)}">${esc(chatUser)}:</span>
          <span>Какой красивый значок</span>
        </div>
      </div>
    </div>
  `;

  function setStage(idx) {
    const ic = icons[idx];
    if (!ic) return;
    curIdx = idx;
    body.querySelectorAll(".native-icon-box").forEach((b) => {
      b.classList.toggle("active", Number(b.dataset.chatIdx) === idx);
    });
    const chatImg = document.getElementById("modal-chat-badge-img");
    if (chatImg && ic.image_url) {
      chatImg.src = ic.image_url;
    }
    const stageLbl = document.getElementById("modal-stage-name");
    if (stageLbl) {
      stageLbl.textContent = `${ic.name}${ic.owned ? " · получен" : ""} (${idx + 1}/${icons.length})`;
    }
  }

  body.querySelectorAll("[data-chat-idx]").forEach((box) => {
    box.addEventListener("click", () => {
      setStage(Number(box.dataset.chatIdx));
    });
  });

  // Manual click only — no auto-cycling of upgradeable badge stages
  modal.classList.remove("hidden");
}

document.getElementById("btn-close-modal").addEventListener("click", () => {
  stopModalCycle();
  closeAnimated(document.getElementById("preview-modal"), 200);
});
document.getElementById("preview-modal").addEventListener("click", (e) => {
  if (e.target.id === "preview-modal") {
    stopModalCycle();
    closeAnimated(document.getElementById("preview-modal"), 200);
  }
});

document.getElementById("btn-badges-refresh").addEventListener("click", () => loadBadgesFeed(true));
document.getElementById("btn-badges-clear").addEventListener("click", async () => {
  await invoke("clear_target_badges");
  await refreshSnapshot();
  updateBadgesSelectionInPlace();
});

// ── Drops (Per-Game Pages with Auto-Loaded Reward Images) ───────────────────
async function loadDropsGrouped(force = false) {
  const listEl = document.getElementById("drops-game-list");
  const sumEl = document.getElementById("drops-summary");
  if (!snapshot?.active_account) {
    listEl.innerHTML = `<div class="empty-state">Подключи Twitch-аккаунт в Настройках.</div>`;
    return;
  }
  if (sumEl && (force || !dropsList.length)) sumEl.textContent = "Загрузка всех игровых Twitch Drops...";
  try {
    dropsList = await invoke("get_drops_grouped", { filter: "games", force: Boolean(force) });
    document.getElementById("nav-drops-cnt").textContent = String(dropsList.length);
    updateHomeCatalogStats();
    if (sumEl) sumEl.textContent = `Игровые Twitch Drops · ${dropsList.length} игр`;
    if (selectedGameIdx >= dropsList.length) selectedGameIdx = 0;
    renderDropsPane();
  } catch (err) {
    listEl.innerHTML = `<div class="empty-state">${esc(err)}</div>`;
    if (sumEl) sumEl.textContent = "Ошибка загрузки дропсов";
  }
}

let dropsSearchQuery = "";
document.getElementById("drops-search-input")?.addEventListener("input", (e) => {
  dropsSearchQuery = e.target.value.trim().toLowerCase();
  selectedGameIdx = 0;
  renderDropsPane();
});

document.getElementById("btn-drops-refresh").addEventListener("click", () => loadDropsGrouped(true));

function renderDropsPane() {
  const listEl = document.getElementById("drops-game-list");
  const detailEl = document.getElementById("drops-game-detail");
  const q = dropsSearchQuery || searchQuery;
  const filtered = dropsList
    .filter((g) => !q || g.game_name.toLowerCase().includes(q))
    .sort((a, b) => {
      if (!q) return 0;
      const aStarts = a.game_name.toLowerCase().startsWith(q) ? 0 : 1;
      const bStarts = b.game_name.toLowerCase().startsWith(q) ? 0 : 1;
      return aStarts - bStarts;
    });
  if (!filtered.length) {
    listEl.innerHTML = `<div class="empty-state">Ничего не найдено по запросу.</div>`;
    detailEl.innerHTML = `<div class="empty-state">Попробуй другое название игры или обнови список дропсов.</div>`;
    return;
  }
  if (selectedGameIdx >= filtered.length) selectedGameIdx = 0;

  const queue = getActiveQueueItems();
  const dropsSum = document.getElementById("drops-summary");
  if (dropsSum) {
    const nowItem = queue.find((q) => q.isNow);
    dropsSum.innerHTML =
      `Игровых Twitch Drops: <strong>${dropsList.length}</strong> · В очереди: <strong>${queue.length}</strong>` +
      (nowItem ? ` · Сейчас: <strong>${esc(nowItem.name)}</strong>` : "");
  }

  listEl.innerHTML = filtered
    .map((g, idx) => {
      const st = !g.is_free ? "Сабка" : g.all_claimed ? "Забрано" : g.in_progress ? "В процессе" : "Бесплатно";
      const thumb = g.box_url || g.rewards?.[0]?.image_url || "";
      const qIdx = queue.findIndex((q) => q.kind === "game" && q.id.toLowerCase() === g.game_name.toLowerCase());
      const qBadge =
        qIdx !== -1
          ? queue[qIdx].isNow
            ? `<span class="game-q-pill active">В работе</span>`
            : `<span class="game-q-pill">#${qIdx + 1}</span>`
          : "";
      return `
        <button class="game-row-btn ${idx === selectedGameIdx ? "active" : ""}" data-gidx="${idx}" data-game-row="${esc(g.game_name.toLowerCase())}">
          ${thumb ? `<img class="game-mini-img" src="${safeUrl(thumb)}" loading="lazy" alt="" />` : `<div class="game-mini-img"></div>`}
          <div class="game-row-meta">
            <div class="game-row-title">${esc(g.game_name)}</div>
            <div class="game-row-sub">${st} · ${g.rewards.length} нагр.</div>
          </div>
          ${qBadge}
        </button>
      `;
    })
    .join("");

  listEl.querySelectorAll("[data-gidx]").forEach((b) => {
    b.addEventListener("click", () => {
      selectedGameIdx = Number(b.dataset.gidx);
      listEl.querySelectorAll(".game-row-btn").forEach((row) => {
        row.classList.toggle("active", Number(row.dataset.gidx) === selectedGameIdx);
      });
      renderDropsDetail(filtered[selectedGameIdx]);
    });
  });

  renderDropsDetail(filtered[selectedGameIdx]);
}

function updateDropsButtonInPlace() {
  const queue = getActiveQueueItems();
  const hasQueue = Boolean(snapshot?.runtime?.running || queue.length > 0);
  const idleLabel = hasQueue ? "Добавить в очередь" : "Начать сбор";

  const dropsSum = document.getElementById("drops-summary");
  if (dropsSum && dropsList.length) {
    const nowItem = queue.find((q) => q.isNow);
    dropsSum.innerHTML =
      `Игровых Twitch Drops: <strong>${dropsList.length}</strong> · В очереди: <strong>${queue.length}</strong>` +
      (nowItem ? ` · Сейчас: <strong>${esc(nowItem.name)}</strong>` : "");
  }

  document.querySelectorAll("[data-game-row]").forEach((row) => {
    const gn = row.dataset.gameRow || "";
    const qIdx = queue.findIndex((q) => q.kind === "game" && q.id.toLowerCase() === gn);
    const oldPill = row.querySelector(".game-q-pill");
    if (oldPill) oldPill.remove();
    if (qIdx !== -1) {
      row.insertAdjacentHTML(
        "beforeend",
        queue[qIdx].isNow
          ? `<span class="game-q-pill active">В работе</span>`
          : `<span class="game-q-pill">#${qIdx + 1}</span>`
      );
    }
  });

  const btn = document.getElementById("btn-start-game-drop");
  if (!btn) return;
  const gname = (btn.dataset.gameName || "").toLowerCase();
  if (!gname) return;
  const qIdx = queue.findIndex((q) => q.kind === "game" && q.id.toLowerCase() === gname);
  const isTarget = qIdx !== -1;
  const watchingThis = isTarget && queue[qIdx].isNow;
  btn.className = isTarget ? "btn-secondary" : "btn-primary";
  btn.textContent = watchingThis ? "Собирается" : isTarget ? `В очереди · #${qIdx + 1}` : idleLabel;
}

function renderDropsDetail(grp) {
  const detailEl = document.getElementById("drops-game-detail");
  if (!detailEl || !grp) return;
  const heroImg = grp.box_url || grp.rewards?.[0]?.image_url || "";
  const queue = getActiveQueueItems();
  const hasQueue = Boolean(snapshot?.runtime?.running || queue.length > 0);
  const qIdx = queue.findIndex((q) => q.kind === "game" && q.id.toLowerCase() === grp.game_name.toLowerCase());
  const isTarget = qIdx !== -1;
  const watchingThis = isTarget && queue[qIdx].isNow;
  const idleLabel = hasQueue ? "Добавить в очередь" : "Начать сбор";
  const btnLabel = watchingThis ? "Собирается" : isTarget ? `В очереди · #${qIdx + 1}` : idleLabel;
  detailEl.innerHTML = `
    ${heroImg ? `<div class="game-hero-glow" style="background-image:url('${safeUrl(heroImg)}')"></div>` : ""}
    <div class="game-hero">
      <div class="game-hero-left">
        ${heroImg ? `<img class="game-hero-art" src="${safeUrl(heroImg)}" alt="" />` : ""}
        <div>
          <div class="panel-title" style="font-size:17px;">${esc(grp.game_name)}</div>
          <div class="panel-sub">${esc(grp.camp_names.slice(0, 2).join(", "))} · до ${fmtEnd(grp.end_raw)}</div>
        </div>
      </div>
      <div class="section-actions">
        <button class="${isTarget ? "btn-secondary" : "btn-primary"}" id="btn-start-game-drop" data-game-name="${esc(grp.game_name)}" style="min-width:164px;">${btnLabel}</button>
      </div>
    </div>
    <div class="rewards-grid">
      ${grp.rewards
        .map(
          (r) => `
        <div class="reward-card ${r.claimed ? "claimed" : ""}">
          ${r.image_url ? `<img class="reward-img" src="${safeUrl(r.image_url)}" loading="lazy" alt="" />` : `<div class="reward-img"></div>`}
          <div class="reward-name">${esc(r.name)}</div>
          <span class="reward-pill">${esc(r.badge_text)}</span>
        </div>
      `
        )
        .join("")}
    </div>
  `;

  document.getElementById("btn-start-game-drop")?.addEventListener("click", async () => {
    const btn = document.getElementById("btn-start-game-drop");
    if (!btn) return;
    const wasInQueue = btn.classList.contains("btn-secondary");
    const qBefore = getActiveQueueItems();
    const hadOther = Boolean(snapshot?.runtime?.running || qBefore.length > 0);
    btn.className = wasInQueue ? "btn-primary" : "btn-secondary";
    btn.textContent = wasInQueue ? (hadOther ? "Добавить в очередь" : "Начать сбор") : "В очереди";
    try {
      await invoke("start_game_drop", { game_name: grp.game_name });
      await refreshSnapshot();
      updateDropsButtonInPlace();
    } catch (err) {
      updateDropsButtonInPlace();
      alert(String(err));
    }
  });
}

// ── Chat Badges ─────────────────────────────────────────────────────────────
document.getElementById("btn-chat-refresh")?.addEventListener("click", loadChatBadges);

async function loadChatBadges() {
  const grid = document.getElementById("chat-badges-grid");
  if (!snapshot?.active_account) {
    grid.innerHTML = `<div class="empty-state">Подключи Twitch-аккаунт.</div>`;
    return;
  }
  try {
    const res = await invoke("get_chat_badges");
    const curSid = res.selected?.set_id;
    const subEl = document.getElementById("chat-badges-sub");
    if (subEl) {
      subEl.textContent = `Доступно значков: ${res.available.length} · Надет: ${res.selected?.title || "не выбран"}`;
    }
    grid.innerHTML = res.available
      .map((b) => {
        const eq = b.set_id === curSid;
        return `
          <div class="chat-badge-card ${eq ? "equipped" : ""}">
            <div class="chat-badge-left">
              ${b.image_url ? `<img class="chat-badge-img" src="${safeUrl(b.image_url)}" loading="lazy" alt="" />` : ""}
              <div class="chat-badge-title">${esc(b.title)}</div>
            </div>
            <button class="${eq ? "btn-secondary" : "btn-primary"}" ${eq ? "disabled" : ""} data-equip='${esc(JSON.stringify(b))}'>
              ${eq ? "Надет" : "Надеть"}
            </button>
          </div>
        `;
      })
      .join("");
    grid.querySelectorAll("[data-equip]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        const b = JSON.parse(btn.dataset.equip);
        await invoke("equip_chat_badge", { setId: b.set_id, version: b.version, title: b.title });
        await loadChatBadges();
        await refreshSnapshot();
      });
    });
  } catch (err) {
    grid.innerHTML = `<div class="empty-state">${esc(err)}</div>`;
  }
}

// ── Settings & Twitch Device Auth ───────────────────────────────────────────
function renderSettingsState(snap) {
  const list = document.getElementById("accounts-list");
  const btnConn = document.getElementById("btn-connect-twitch");
  const authBox = document.getElementById("twitch-auth-box");
  if (snap.accounts.length >= 1) {
    btnConn?.classList.add("hidden");
    authBox?.classList.add("hidden");
  } else {
    btnConn?.classList.remove("hidden");
  }

  if (!snap.accounts.length) {
    list.innerHTML = `<div style="color:var(--muted);font-size:12px;">Аккаунты Twitch не подключены.</div>`;
  } else {
    list.innerHTML = snap.accounts
      .map(
        (a) => `
      <div class="acc-row">
        <div>
          <div style="font-weight:600;">@${esc(a.login)}</div>
          <div style="font-size:11px;color:var(--muted);">ID: ${esc(a.user_id)}</div>
        </div>
        ${
          a.active
            ? `<span class="tag-owned">Активный</span>`
            : `<button class="btn-secondary" data-sw-acc="${esc(a.user_id)}">Выбрать</button>`
        }
      </div>
    `
      )
      .join("");
    list.querySelectorAll("[data-sw-acc]").forEach((b) => {
      b.addEventListener("click", async () => {
        await invoke("switch_twitch_account", { userId: b.dataset.swAcc });
        await refreshSnapshot();
      });
    });
  }

  const st = snap.active_account?.settings || {};
  document.querySelectorAll("[data-set-key]").forEach((cb) => {
    const k = cb.dataset.setKey;
    cb.checked =
      k === "pc_auto_start"
        ? snap.pc_auto_start
        : k === "close_to_tray"
        ? snap.close_to_tray
        : k === "launch_with_windows"
        ? Boolean(snap.launch_with_windows)
        : Boolean(st[k]);
  });
}

document.querySelectorAll("[data-set-key]").forEach((cb) => {
  cb.addEventListener("change", async () => {
    await invoke("update_settings", { patch: { [cb.dataset.setKey]: cb.checked } });
  });
});

document.getElementById("btn-connect-twitch").addEventListener("click", startTwitchAuth);

async function startTwitchAuth() {
  const box = document.getElementById("twitch-auth-box");
  const codeEl = document.getElementById("device-code-text");
  const hintEl = document.getElementById("device-code-hint");
  box.classList.remove("hidden");
  codeEl.textContent = "••••";
  hintEl.textContent = "Запрашиваю код у Twitch...";

  try {
    const dev = await invoke("start_twitch_auth");
    codeEl.textContent = dev.user_code;
    try {
      await navigator.clipboard.writeText(dev.user_code);
      hintEl.textContent = "Код скопирован! Вставь на twitch.tv/activate";
    } catch {
      hintEl.textContent = `Введи код ${dev.user_code} на twitch.tv/activate`;
    }
    await invoke("open_external_url", { url: dev.verification_uri || "https://www.twitch.tv/activate" });

    if (authPollTimer) clearInterval(authPollTimer);
    authPollTimer = setInterval(async () => {
      try {
        const login = await invoke("poll_twitch_auth", { deviceCode: dev.device_code });
        if (login) {
          clearInterval(authPollTimer);
          authPollTimer = null;
          hintEl.textContent = `Подключён @${login}!`;
          await refreshSnapshot();
          loadDropsGrouped();
          loadBadgesFeed();
        }
      } catch (err) {
        clearInterval(authPollTimer);
        authPollTimer = null;
        hintEl.textContent = String(err);
      }
    }, Math.max(3500, (dev.interval || 5) * 1000));
  } catch (err) {
    hintEl.textContent = String(err);
  }
}

document.getElementById("btn-logout").addEventListener("click", async () => {
  await invoke("logout_twitch");
  await bootAuthOrApp();
});

// ── Live Event Listeners & Boot ─────────────────────────────────────────────
listen("miner:update", () => refreshSnapshot());
listen("releases:new", () => {
  refreshSnapshot();
  loadBadgesFeed();
});

setInterval(() => {
  if (!document.hidden && snapshot?.active_account && currentTab === "overview") {
    refreshSnapshot();
  }
}, 2500);

let updatePromptShown = false;
let latestUpdateInfo = null;
let updateDownloading = false;

async function triggerAppUpdate(res) {
  if (!res || updateDownloading) return;
  updateDownloading = true;
  const svBtn = document.getElementById("btn-sidebar-version");
  const svTxt = document.getElementById("sidebar-version-text");
  if (svTxt) svTxt.textContent = "Скачивание…";
  if (svBtn) svBtn.disabled = true;

  try {
    await invoke("download_and_apply_update", { version: res.latest_version });
    if (svTxt) svTxt.textContent = "Перезапуск…";
  } catch (err) {
    // Fallback to opening GitHub release page if self-update cannot run
    if (svTxt) svTxt.textContent = "Открываю GitHub…";
    invoke("open_external_url", { url: res.release_url });
    setTimeout(() => {
      if (svTxt) svTxt.textContent = `Обновить до v${res.latest_version}`;
      if (svBtn) svBtn.disabled = false;
      updateDownloading = false;
    }, 1800);
  }
}

function setSidebarUpdateState(res) {
  const svBtn = document.getElementById("btn-sidebar-version");
  const svTxt = document.getElementById("sidebar-version-text");
  if (!svBtn || !svTxt) return;
  if (res?.has_update) {
    latestUpdateInfo = res;
    svBtn.classList.add("has-update");
    svBtn.title = `Нажмите, чтобы автоматически обновиться до v${res.latest_version}`;
    svTxt.textContent = `Обновить до v${res.latest_version}`;
  } else {
    latestUpdateInfo = null;
    svBtn.classList.remove("has-update");
    svBtn.title = "Проверить обновления на GitHub";
    svTxt.textContent = `v${res?.current_version || "2.0.1"}`;
  }
}

async function checkGithubUpdate(manual = false) {
  const msgEl = document.getElementById("update-status-msg");
  const btnEl = document.getElementById("btn-check-update");
  if (manual && btnEl) {
    btnEl.disabled = true;
    btnEl.textContent = "Проверка...";
  }
  try {
    const res = await invoke("check_github_update");
    if (manual || !latestUpdateInfo?.has_update || res?.has_update) {
      setSidebarUpdateState(res);
    }
    if (res?.has_update) {
      if (msgEl) msgEl.textContent = `Доступна v${res.latest_version} (текущая v${res.current_version})`;
      updatePromptShown = true;
    } else if (manual && msgEl) {
      msgEl.textContent = `Актуальная версия v${res?.current_version || "2.0.1"}`;
    }
  } catch {
    if (manual && msgEl) msgEl.textContent = "Не удалось проверить обновления";
  } finally {
    if (manual && btnEl) {
      btnEl.disabled = false;
      btnEl.textContent = "Проверить обновления";
    }
  }
}

document.getElementById("btn-check-update")?.addEventListener("click", () => checkGithubUpdate(true));
document.getElementById("btn-sidebar-version")?.addEventListener("click", () => {
  if (latestUpdateInfo?.has_update) {
    triggerAppUpdate(latestUpdateInfo);
  } else {
    checkGithubUpdate(true);
  }
});
document.getElementById("btn-open-github")?.addEventListener("click", () => {
  invoke("open_external_url", { url: "https://github.com/WhyZonda/Badges-Tracker" });
});

bootAuthOrApp();
