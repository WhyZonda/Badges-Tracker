// Theme switcher module — keeps index.html and app.js clean
(() => {
  const THEMES = ["obsidian", "midnight", "oled"];
  const DEFAULT_THEME = "obsidian";

  function mountAmbientLayers() {
    const stage = document.getElementById("home-stage");
    if (stage && !stage.querySelector(".theme-snow")) {
      const snow = document.createElement("div");
      snow.className = "theme-snow";
      snow.setAttribute("aria-hidden", "true");
      snow.innerHTML = Array.from({ length: 10 }, () => "<span></span>").join("");
      stage.prepend(snow);
    }
    if (stage && !stage.querySelector(".theme-stars")) {
      const stars = document.createElement("div");
      stars.className = "theme-stars";
      stars.setAttribute("aria-hidden", "true");
      stars.innerHTML = Array.from({ length: 10 }, () => "<span></span>").join("");
      stage.prepend(stars);
    }
  }

  let pillEl = null;
  let pillTimer = null;

  function ensureGlassPill() {
    const grid = document.querySelector(".theme-picker-grid");
    if (!grid) return null;
    if (!pillEl || !grid.contains(pillEl)) {
      pillEl = document.createElement("div");
      pillEl.className = "theme-glass-pill";
      pillEl.style.opacity = "0";
      grid.prepend(pillEl);
    }
    return pillEl;
  }

  function moveGlassPill(instant = false) {
    const grid = document.querySelector(".theme-picker-grid");
    const active = grid?.querySelector(".theme-option.active");
    const pill = ensureGlassPill();
    if (!grid || !active || !pill) return;
    if (active.offsetWidth === 0 || active.offsetHeight === 0) return;

    if (instant) {
      const prev = pill.style.transition;
      pill.style.transition = "none";
      pill.style.transform = `translate3d(${active.offsetLeft}px, ${active.offsetTop}px, 0)`;
      pill.style.width = `${active.offsetWidth}px`;
      pill.style.height = `${active.offsetHeight}px`;
      pill.style.opacity = "1";
      void pill.offsetWidth;
      pill.style.transition = prev;
      return;
    }

    pill.style.transform = `translate3d(${active.offsetLeft}px, ${active.offsetTop}px, 0)`;
    pill.style.width = `${active.offsetWidth}px`;
    pill.style.height = `${active.offsetHeight}px`;
    pill.style.opacity = "1";
  }

  function applyTheme(name, instant = false, persist = false) {
    const valid = THEMES.includes(name) ? name : DEFAULT_THEME;
    THEMES.forEach((t) => document.body.classList.remove(`theme-${t}`));
    document.body.classList.remove("theme-winter");
    document.body.classList.add(`theme-${valid}`);
    localStorage.setItem("bt_theme", valid);
    document.querySelectorAll("[data-theme-pick]").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.themePick === valid);
    });
    requestAnimationFrame(() => moveGlassPill(instant));
    if (persist && typeof invoke === "function") {
      invoke("update_settings", { patch: { ui_theme: valid } }).catch(() => {});
    }
  }

  window.applySavedTheme = (name) => {
    if (!name || !THEMES.includes(name)) return;
    if (!document.body.classList.contains(`theme-${name}`)) {
      applyTheme(name, true, false);
    }
  };

  function initThemes() {
    mountAmbientLayers();
    ensureGlassPill();
    const saved = localStorage.getItem("bt_theme") || DEFAULT_THEME;
    applyTheme(saved, true, false);
    document.querySelectorAll("[data-theme-pick]").forEach((btn) => {
      btn.addEventListener("click", () => applyTheme(btn.dataset.themePick, false, true));
    });
    // Recalculate pill position when switching into Settings tab or resizing
    document.querySelectorAll('.nav-item[data-tab="settings"]').forEach((nav) => {
      nav.addEventListener("click", () => requestAnimationFrame(() => moveGlassPill(true)));
    });
    window.addEventListener("resize", () => moveGlassPill(true));
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", initThemes);
  } else {
    initThemes();
  }
})();
