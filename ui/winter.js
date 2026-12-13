// Winter / New Year decorative theme module (loaded independently from app.js)
(() => {
  function makeSpans(count) {
    return Array.from({ length: count }, () => "<span></span>").join("");
  }

  function createGarland(extraClass, bulbCount, topOffset) {
    const wrap = document.createElement("div");
    wrap.className = `winter-garland ${extraClass}`.trim();
    wrap.setAttribute("aria-hidden", "true");
    const colors = ["gb-ice", "gb-gold", "gb-mint", "gb-rose"];
    const bulbs = Array.from({ length: bulbCount }, (_, i) => {
      const left = Math.round(((i + 0.5) / bulbCount) * 1000) / 10;
      const top = (i % 2 === 0 ? 12 : 16) + topOffset;
      return `<span class="${colors[i % colors.length]}" style="left:${left}%;top:${top}px"></span>`;
    }).join("");
    wrap.innerHTML = `
      <svg class="garland-wire" viewBox="0 0 1200 34" preserveAspectRatio="none">
        <path d="M0,4 Q75,28 150,6 T300,6 T450,6 T600,6 T750,6 T900,6 T1050,6 T1200,4" fill="none" stroke="rgba(186,230,253,0.22)" stroke-width="1.3"/>
      </svg>
      <div class="garland-bulbs">${bulbs}</div>
    `;
    return wrap;
  }

  function createOverlay(cls, spanCount = 0) {
    const el = document.createElement("div");
    el.className = cls;
    el.setAttribute("aria-hidden", "true");
    if (spanCount > 0) el.innerHTML = makeSpans(spanCount);
    return el;
  }

  function mountWinterDecorations() {
    const auth = document.getElementById("auth-screen");
    if (auth && !auth.querySelector(".winter-snow")) {
      auth.prepend(
        createOverlay("winter-stars", 12),
        createOverlay("winter-snow", 18)
      );
    }

    const ws = document.querySelector(".workspace");
    if (ws && !ws.querySelector(".winter-snow-global")) {
      ws.prepend(
        createOverlay("winter-stars winter-stars-global", 16),
        createOverlay("winter-snow winter-snow-global", 18)
      );
    }

    const stage = document.getElementById("home-stage");
    if (stage && !stage.querySelector(".winter-frost-edge")) {
      stage.prepend(
        createOverlay("winter-frost-edge"),
        createOverlay("winter-frost-corners"),
        createGarland("", 13, 0),
        createOverlay("winter-snow", 28)
      );
    }
  }

  function initWinterTheme() {
    mountWinterDecorations();
    const saved = localStorage.getItem("bt_winter_theme");
    const isWinter = saved !== "0";
    document.body.classList.toggle("theme-winter", isWinter);
    const toggle = document.getElementById("toggle-winter-theme");
    if (toggle) {
      toggle.checked = isWinter;
      toggle.addEventListener("change", () => {
        const on = Boolean(toggle.checked);
        document.body.classList.toggle("theme-winter", on);
        localStorage.setItem("bt_winter_theme", on ? "1" : "0");
      });
    }
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", initWinterTheme);
  } else {
    initWinterTheme();
  }
})();
