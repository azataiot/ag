(function () {
  "use strict";
  const start = document.getElementById("a3t_ui-pick");
  const dialog = document.getElementById("a3t_ui-note");
  const message = document.getElementById("a3t_ui-message");
  const controls = "[data-ui-key],a,button,input,textarea,select,[role=button]";
  const toggle = document.getElementById("a3t_ui-review-mode");
  const tools = document.getElementById("a3t_ui-review-tools");
  const options = document.getElementById("a3t_viewer-options");
  const optionsButton = document.getElementById("a3t_viewer-options-button");
  const storageKey = "a3t.ui-review-mode";
  let activation = 0;
  let picking = false;
  let picker;
  let highlighted;
  let timer;

  function notice(text, href) {
    clearTimeout(timer);
    message.textContent = text;
    message.hidden = !text;
    if (href) {
      const link = document.createElement("a");
      link.href = href;
      link.textContent = "View note";
      message.append(link);
    }
  }

  function highlight(element) {
    if (highlighted) highlighted.removeAttribute("data-ui-highlight");
    highlighted = element;
    if (element) element.setAttribute("data-ui-highlight", "");
  }

  function describe(element) {
    const parts = [];
    for (let node = element; node && node !== document.body && parts.length < 4; node = node.parentElement) {
      const name = node.localName + (node.classList.length ? "." + node.classList[0] : "");
      parts.unshift(name);
      if (node.id) break;
    }
    return parts.join(" > ");
  }

  function targetFor(element) {
    // Saved targets name a control by its id without the a3t_ namespace.
    const key = element.dataset.uiKey || (element.id ? "id:" + element.id.replace(/^a3t_/, "") : "");
    const item = element.dataset.uiItem || "";
    const controlText = element.matches("button,a,summary") ? element.textContent.trim() : "";
    const label = (element.getAttribute("aria-label") || element.dataset.uiLabel || controlText || describe(element))
      .replace(/\s+/g, " ").slice(0, 160);
    const tab = document.querySelector("[data-ui-sheet-tab]")?.dataset.uiSheetTab || "";
    return { route: location.pathname, tab, key, item, label };
  }

  function stop() {
    picking = false;
    start.setAttribute("aria-pressed", "false");
    highlight(null);
    notice("");
  }

  function compose(element) {
    const target = targetFor(element);
    stop();
    highlight(element);
    const form = document.getElementById("a3t_comment-card").content.firstElementChild.cloneNode(true);
    const body = form.elements.body;
    body.id = "a3t_ui-note-body";
    const label = form.querySelector("label");
    label.htmlFor = body.id;
    label.textContent = "Comment on UI";
    form.querySelector(".quote").textContent = (target.route === "/" ? "Home" : target.route) + " / " + target.label;
    const save = form.querySelector("button[type=submit]");
    save.textContent = "Save";
    form.querySelector(".hint").textContent = /Mac/.test(navigator.platform) ? "⌘ Enter saves" : "Ctrl Enter saves";
    const error = form.querySelector(".card-error");
    const id = "c-" + Array.from(crypto.getRandomValues(new Uint8Array(16)), b => b.toString(16).padStart(2, "0")).join("");
    dialog.replaceChildren(form);
    dialog.showModal();
    const rect = element.getBoundingClientRect();
    const size = dialog.getBoundingClientRect();
    const top = rect.bottom + 8 + size.height <= innerHeight ? rect.bottom + 8 : rect.top - size.height - 8;
    dialog.style.top = Math.max(8, Math.min(top, innerHeight - size.height - 8)) + "px";
    dialog.style.left = Math.max(8, Math.min(rect.left, document.documentElement.clientWidth - size.width - 8)) + "px";
    body.focus();
    form.querySelector("[data-card=cancel]").onclick = () => dialog.close();
    form.onkeydown = event => {
      if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
        event.preventDefault();
        if (!save.disabled) form.requestSubmit();
      }
    };
    form.onsubmit = async event => {
      event.preventDefault();
      if (save.disabled) return;
      save.disabled = true;
      error.hidden = true;
      try {
        const res = await fetch("/ui-feedback", {
          method: "POST",
          body: new URLSearchParams({ ...target, id, body: body.value })
        });
        if (!res.ok) throw Error((await res.text()) || "Save failed. Try again.");
        const result = await res.json();
        if (result.id !== id) throw Error("Could not confirm the save. Try again.");
        if (form.isConnected) {
          dialog.close();
          notice("UI comment saved.", "/u/docs/ui-feedback#" + id);
          if (location.pathname === "/u/docs/ui-feedback") location.reload();
        }
      } catch (err) {
        error.textContent = err.message;
        error.hidden = false;
        save.disabled = false;
      }
    };
  }

  dialog.addEventListener("close", () => {
    highlight(null);
    dialog.replaceChildren();
    start.focus({ preventScroll: true });
  });

  start.addEventListener("click", async () => {
    if (tools.hidden) return;
    if (picking) { stop(); return; }
    const request = ++activation;
    start.disabled = true;
    try {
      picker = await import("/assets/react-grab-0.2.0.mjs");
      if (request !== activation) return;
      picking = true;
      start.setAttribute("aria-pressed", "true");
      notice("Choose an element. Use Tab and Enter with a keyboard. Escape cancels.");
    } catch (_) {
      if (request === activation) notice("The picker could not load. Try again.");
    } finally {
      start.disabled = false;
      if (request === activation) start.focus({ preventScroll: true });
    }
  });

  function point(event) {
    const raw = picker.getElementAtPoint(event.clientX, event.clientY, {
      filter: el => el.ownerDocument === document && !el.closest("#a3t_ui-message") && picker.isElementGrabbable(el)
    });
    return raw && (raw.closest(controls) || raw);
  }

  document.addEventListener("pointermove", event => {
    if (picking) highlight(point(event));
  }, true);
  document.addEventListener("focusin", event => {
    if (picking && event.target !== start) highlight(event.target);
  });
  document.addEventListener("click", event => {
    if (!picking || start.contains(event.target) || optionsButton.contains(event.target) || options.contains(event.target)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    const element = event.detail === 0 ? event.target : point(event);
    if (element && element !== start) compose(element);
  }, true);
  document.addEventListener("keydown", event => {
    if (!picking || optionsButton.contains(event.target) || options.contains(event.target)) return;
    if (event.key === "Escape") {
      stop();
      start.focus();
    } else if (event.key === "Enter" && document.activeElement !== start && document.activeElement !== document.body) {
      compose(document.activeElement);
    } else {
      return;
    }
    event.preventDefault();
    event.stopImmediatePropagation();
  }, true);

  async function locate() {
    if (tools.hidden) return;
    if (!picking && !dialog.open) highlight(null);
    const hash = location.hash;
    const id = hash.slice("#ui-comment=".length);
    if (!hash.startsWith("#ui-comment=") || !/^c-[a-zA-Z0-9-]{8,78}$/.test(id)) return;
    try {
      const res = await fetch("/ui-feedback/target/" + id);
      if (!res.ok) throw Error();
      const target = await res.json();
      if (tools.hidden || location.hash !== hash) return;
      const matches = [...document.querySelectorAll("[data-ui-key],[id]")].filter(el => {
        const current = targetFor(el);
        return target.key && ["route", "tab", "key", "item", "label"].every(k => current[k] === target[k]);
      });
      if (matches.length !== 1 || !matches[0].checkVisibility({ visibilityProperty: true, opacityProperty: true })) {
        notice("Target unavailable: " + target.label);
        return;
      }
      matches[0].scrollIntoView({ block: "center" });
      highlight(matches[0]);
      timer = setTimeout(() => { if (!picking) highlight(null); }, 5000);
    } catch (_) {
      if (!tools.hidden && location.hash === hash) notice("Could not load the saved target.");
    }
  }
  window.addEventListener("hashchange", locate);
  function setReviewMode(enabled) {
    toggle.checked = enabled;
    tools.hidden = !enabled;
    if (enabled) {
      locate();
    } else {
      ++activation;
      stop();
    }
  }

  toggle.closest("label").hidden = false;
  function restoreMode() {
    try { setReviewMode(sessionStorage.getItem(storageKey) === "on"); }
    catch (_) { setReviewMode(false); }
  }

  toggle.addEventListener("change", () => {
    setReviewMode(toggle.checked);
    try {
      if (toggle.checked) sessionStorage.setItem(storageKey, "on");
      else sessionStorage.removeItem(storageKey);
    } catch (_) { notice("Browser storage is unavailable. This choice applies to this page."); }
    options.hidePopover();
    optionsButton.focus();
  });
  window.addEventListener("pageshow", event => { if (event.persisted) restoreMode(); });
  restoreMode();
})();
