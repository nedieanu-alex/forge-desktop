(() => {
  "use strict";
  if (globalThis.forgePage) {
    return;
  }

  const MAX_ELEMENTS = 20000;
  const MAX_CHARS = 40000;
  const MAX_NAME = 300;
  const MAX_OPTIONS = 50;

  const ROLE_BY_INPUT = {
    button: "button",
    submit: "button",
    reset: "button",
    image: "button",
    file: "button",
    checkbox: "checkbox",
    radio: "radio",
    range: "slider",
    search: "searchbox",
  };
  const INTERACTIVE = new Set([
    "button",
    "link",
    "textbox",
    "searchbox",
    "checkbox",
    "radio",
    "combobox",
    "menuitem",
    "tab",
    "switch",
    "slider",
  ]);
  const ROLE_ALIAS = {
    menuitemcheckbox: "menuitem",
    menuitemradio: "menuitem",
    spinbutton: "textbox",
    listbox: "combobox",
  };
  const SKIPPED = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "HEAD", "META", "LINK", "TITLE"]);
  const PICKED_TYPES = new Set(["date", "time", "month", "week", "datetime-local", "color", "range"]);
  const TEXT_TYPES = new Set(["", "text", "search", "email", "url", "tel", "password", "number"]);

  let nextId = (Math.floor(performance.timeOrigin) % 100000000) * 10000 + 1;
  let nodes = new Map();
  let hovered = null;
  let pressed = null;
  const edited = new WeakSet();

  const squeeze = (text) => String(text).replace(/\s+/g, " ").trim();
  const cut = (text, max) => (text.length > max ? text.slice(0, max) : text);

  function hiddenTree(element, style) {
    return (
      style.display === "none" ||
      element.getAttribute("aria-hidden") === "true" ||
      element.hasAttribute("inert")
    );
  }

  function roleOf(element) {
    const explicit = (element.getAttribute("role") || "").trim().split(/\s+/)[0].toLowerCase();
    if (explicit && explicit !== "presentation" && explicit !== "none") {
      return ROLE_ALIAS[explicit] || explicit;
    }
    switch (element.tagName.toUpperCase()) {
      case "A":
      case "AREA":
        return element.hasAttribute("href") || element.getAttributeNS("http://www.w3.org/1999/xlink", "href")
          ? "link"
          : "";
      case "BUTTON":
      case "SUMMARY":
        return "button";
      case "SELECT":
        return "combobox";
      case "TEXTAREA":
        return "textbox";
      case "INPUT": {
        const type = element.type;
        if (type === "hidden") {
          return "";
        }
        if (element.list && TEXT_TYPES.has(type)) {
          return "combobox";
        }
        return ROLE_BY_INPUT[type] || "textbox";
      }
      default:
        return element.isContentEditable && !(element.parentElement && element.parentElement.isContentEditable)
          ? "textbox"
          : "";
    }
  }

  function childrenOf(element) {
    if (element.shadowRoot) {
      return element.shadowRoot.childNodes;
    }
    if (element.tagName === "SLOT") {
      const assigned = element.assignedNodes({ flatten: true });
      return assigned.length ? assigned : element.childNodes;
    }
    return element.childNodes;
  }

  function textOf(root) {
    const parts = [];
    let size = 0;
    const walk = (node) => {
      if (size > MAX_NAME) {
        return;
      }
      if (node.nodeType === Node.TEXT_NODE) {
        parts.push(node.data);
        size += node.data.length;
        return;
      }
      if (node.nodeType !== Node.ELEMENT_NODE || SKIPPED.has(node.tagName)) {
        return;
      }
      const style = getComputedStyle(node);
      if (hiddenTree(node, style)) {
        return;
      }
      if (node.tagName === "SELECT" || node.tagName === "TEXTAREA") {
        return;
      }
      const label = node.getAttribute("aria-label") || node.getAttribute("alt");
      if (label) {
        parts.push(" ", label, " ");
        size += label.length;
        return;
      }
      const block = style.display !== "inline";
      if (block) {
        parts.push(" ");
      }
      for (const child of childrenOf(node)) {
        walk(child);
      }
      if (block) {
        parts.push(" ");
      }
    };
    for (const child of childrenOf(root)) {
      walk(child);
    }
    return squeeze(parts.join(""));
  }

  function nameOf(element, role) {
    const by = element.getAttribute("aria-labelledby");
    if (by) {
      const scope = element.getRootNode();
      const text = by
        .split(/\s+/)
        .map((id) => scope.getElementById && scope.getElementById(id))
        .filter(Boolean)
        .map((label) => label.getAttribute("aria-label") || textOf(label))
        .join(" ");
      if (squeeze(text)) {
        return squeeze(text);
      }
    }
    const aria = squeeze(element.getAttribute("aria-label") || "");
    if (aria) {
      return aria;
    }
    const tag = element.tagName.toUpperCase();
    const field = tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA";
    if (field && element.labels && element.labels.length) {
      const text = squeeze(Array.from(element.labels, textOf).join(" "));
      if (text) {
        return text;
      }
    }
    if (tag === "INPUT") {
      if (element.type === "submit" || element.type === "reset" || element.type === "button") {
        const fallback = element.type === "submit" ? "Submit" : element.type === "reset" ? "Reset" : "";
        return squeeze(element.value) || squeeze(element.title) || fallback;
      }
      if (element.type === "image") {
        return squeeze(element.alt) || squeeze(element.title) || "Submit";
      }
    }
    if (!field && role !== "textbox") {
      const text = textOf(element);
      if (text) {
        return text;
      }
    }
    return squeeze(
      element.getAttribute("title") ||
        element.getAttribute("placeholder") ||
        element.getAttribute("aria-placeholder") ||
        (tag === "INPUT" && element.type === "file" ? "Choose file" : ""),
    );
  }

  function isDisabled(element) {
    return element.matches(":disabled") || element.closest('[aria-disabled="true"]') !== null;
  }

  function ax() {
    nodes = new Map();
    const out = [];
    let chars = 0;
    let seen = 0;
    let text = "";
    const add = (role, name, element) => {
      const row = { nodeId: String(out.length + 1), role: { value: role }, name: { value: cut(name, MAX_NAME) } };
      if (element) {
        const id = nextId;
        nextId += 1;
        nodes.set(id, element);
        row.backendDOMNodeId = id;
        if (isDisabled(element)) {
          row.properties = [{ name: "disabled", value: { value: true } }];
        }
      }
      out.push(row);
      chars += row.name.value.length + role.length + 12;
    };
    const flush = () => {
      const line = squeeze(text);
      text = "";
      for (let at = 0; at < line.length; at += MAX_NAME) {
        add("StaticText", line.slice(at, at + MAX_NAME));
      }
    };
    const walk = (node, visible) => {
      if (chars > MAX_CHARS || seen > MAX_ELEMENTS) {
        return;
      }
      if (node.nodeType === Node.TEXT_NODE) {
        if (visible) {
          text += node.data;
        }
        return;
      }
      if (node.nodeType !== Node.ELEMENT_NODE || SKIPPED.has(node.tagName)) {
        return;
      }
      seen += 1;
      const style = getComputedStyle(node);
      if (hiddenTree(node, style)) {
        return;
      }
      const shown = style.visibility === "visible";
      const role = roleOf(node);
      if (INTERACTIVE.has(role)) {
        flush();
        if (shown) {
          add(role, nameOf(node, role), node);
        }
        if (node.tagName === "SELECT") {
          Array.from(node.options)
            .slice(0, MAX_OPTIONS)
            .forEach((option) => add("option", squeeze(option.label)));
        } else if (role === "textbox" && node.isContentEditable) {
          for (const child of childrenOf(node)) {
            walk(child, shown);
          }
          flush();
        }
        return;
      }
      if (node.tagName === "IMG" || role === "img") {
        const name = shown ? nameOf(node, "img") || squeeze(node.getAttribute("alt") || "") : "";
        if (name) {
          flush();
          add("image", name);
        }
        return;
      }
      if (node.tagName === "BR") {
        flush();
        return;
      }
      const inline = style.display === "inline" || style.display === "contents";
      if (!inline) {
        flush();
      }
      for (const child of childrenOf(node)) {
        walk(child, shown);
      }
      if (!inline) {
        flush();
      }
    };
    add("RootWebArea", squeeze(document.title));
    if (document.body) {
      walk(document.body, true);
      flush();
    }
    return JSON.stringify({ nodes: out });
  }

  function known(id) {
    const element = nodes.get(id);
    if (!element || !element.isConnected) {
      throw new Error("the element is no longer on the page; take a new snapshot");
    }
    return element;
  }

  function visibleBox(element) {
    const width = document.documentElement.clientWidth || innerWidth;
    const height = innerHeight;
    for (const rect of element.getClientRects()) {
      const left = Math.max(rect.left, 0);
      const top = Math.max(rect.top, 0);
      const right = Math.min(rect.right, width);
      const bottom = Math.min(rect.bottom, height);
      if (right - left >= 1 && bottom - top >= 1) {
        return { left, top, right, bottom };
      }
    }
    return null;
  }

  function scroll(id) {
    const element = known(id);
    const box = visibleBox(element);
    const rect = element.getBoundingClientRect();
    if (box && box.bottom - box.top >= Math.min(rect.height, innerHeight) - 1) {
      return "";
    }
    const root = document.documentElement;
    const before = root.style.getPropertyValue("scroll-behavior");
    const priority = root.style.getPropertyPriority("scroll-behavior");
    root.style.setProperty("scroll-behavior", "auto", "important");
    element.scrollIntoView({ block: "center", inline: "center" });
    if (before) {
      root.style.setProperty("scroll-behavior", before, priority);
    } else {
      root.style.removeProperty("scroll-behavior");
    }
    return "";
  }

  function quads(id) {
    const box = visibleBox(known(id));
    if (!box) {
      throw new Error("the element has no visible box on the page");
    }
    const { left, top, right, bottom } = box;
    return JSON.stringify({ quads: [[left, top, right, top, right, bottom, left, bottom]] });
  }

  function hit(x, y) {
    let scope = document;
    let dx = 0;
    let dy = 0;
    let found = null;
    for (;;) {
      const element = scope.elementFromPoint(x - dx, y - dy);
      if (!element || element === found) {
        break;
      }
      found = element;
      if (element.shadowRoot) {
        scope = element.shadowRoot;
        continue;
      }
      if (element.tagName === "IFRAME" || element.tagName === "FRAME") {
        let inner = null;
        try {
          inner = element.contentDocument;
        } catch (_) {
          inner = null;
        }
        if (!inner) {
          return { element, x: x - dx, y: y - dy, foreign: true };
        }
        const rect = element.getBoundingClientRect();
        dx += rect.left + element.clientLeft;
        dy += rect.top + element.clientTop;
        scope = inner;
        continue;
      }
      break;
    }
    return found && { element: found, x: x - dx, y: y - dy, foreign: false };
  }

  const viewOf = (element) => element.ownerDocument.defaultView || window;

  function init(spot, event, extra) {
    const mods = event.modifiers || 0;
    return Object.assign(
      {
        bubbles: true,
        cancelable: true,
        composed: true,
        view: viewOf(spot.element),
        clientX: spot.x,
        clientY: spot.y,
        screenX: spot.x + (window.screenX || 0),
        screenY: spot.y + (window.screenY || 0),
        altKey: (mods & 1) !== 0,
        ctrlKey: (mods & 2) !== 0,
        metaKey: (mods & 4) !== 0,
        shiftKey: (mods & 8) !== 0,
      },
      extra,
    );
  }

  function fire(spot, event, kind, extra) {
    const pointer = kind.startsWith("pointer");
    const base = init(spot, event, extra);
    const made = pointer
      ? new PointerEvent(
          kind,
          Object.assign(base, {
            pointerId: 1,
            isPrimary: true,
            pointerType: event.touch ? "touch" : "mouse",
          }),
        )
      : new MouseEvent(kind, base);
    return spot.element.dispatchEvent(made);
  }

  function chain(element) {
    const out = [];
    for (let at = element; at; at = at.parentElement || (at.getRootNode && at.getRootNode().host) || null) {
      out.push(at);
    }
    return out;
  }

  function hover(spot, event) {
    if (hovered === spot.element) {
      return;
    }
    const before = hovered && hovered.isConnected ? chain(hovered) : [];
    const after = chain(spot.element);
    if (before.length) {
      const left = { element: hovered, x: spot.x, y: spot.y };
      fire(left, event, "pointerout", { relatedTarget: spot.element });
      fire(left, event, "mouseout", { relatedTarget: spot.element });
      before
        .filter((element) => !after.includes(element))
        .forEach((element) => {
          const at = { element, x: spot.x, y: spot.y };
          fire(at, event, "pointerleave", { bubbles: false });
          fire(at, event, "mouseleave", { bubbles: false });
        });
    }
    fire(spot, event, "pointerover", { relatedTarget: hovered });
    fire(spot, event, "mouseover", { relatedTarget: hovered });
    after
      .filter((element) => !before.includes(element))
      .reverse()
      .forEach((element) => {
        const at = { element, x: spot.x, y: spot.y };
        fire(at, event, "pointerenter", { bubbles: false });
        fire(at, event, "mouseenter", { bubbles: false });
      });
    hovered = spot.element;
  }

  function active() {
    let element = document.activeElement;
    for (;;) {
      if (element && element.shadowRoot && element.shadowRoot.activeElement) {
        element = element.shadowRoot.activeElement;
        continue;
      }
      if (element && element.tagName === "IFRAME") {
        let inner = null;
        try {
          inner = element.contentDocument;
        } catch (_) {
          inner = null;
        }
        if (inner && inner.activeElement && inner.activeElement !== inner.body) {
          element = inner.activeElement;
          continue;
        }
      }
      return element;
    }
  }

  function finishEdit(element) {
    if (element && edited.has(element)) {
      edited.delete(element);
      element.dispatchEvent(new Event("change", { bubbles: true }));
    }
  }

  function moveFocus(element) {
    const old = active();
    if (old === element) {
      return;
    }
    let heard = false;
    const listen = () => {
      heard = true;
    };
    finishEdit(old);
    if (!element) {
      if (old && old.blur) {
        old.blur();
      }
      return;
    }
    element.addEventListener("focus", listen, { once: true, capture: true });
    element.focus({ preventScroll: true });
    element.removeEventListener("focus", listen, { capture: true });
    if (heard || active() !== element) {
      return;
    }
    const related = (kind, target, other, bubbles) =>
      target.dispatchEvent(new FocusEvent(kind, { bubbles, composed: true, relatedTarget: other }));
    if (old && old !== document.body && old.isConnected) {
      related("blur", old, element, false);
      related("focusout", old, element, true);
    }
    related("focus", element, old, false);
    related("focusin", element, old, true);
  }

  const FOCUSABLE =
    'a[href], area[href], button, input:not([type="hidden"]), select, textarea, summary, iframe, ' +
    'audio[controls], video[controls], [tabindex], [contenteditable=""], [contenteditable="true"], ' +
    '[contenteditable="plaintext-only"]';

  function placeCaret(spot, element) {
    if (typeof element.value === "string" && element.tagName !== "SELECT") {
      try {
        element.setSelectionRange(element.value.length, element.value.length);
      } catch (_) {
        return;
      }
      return;
    }
    if (element.isContentEditable) {
      const owner = element.ownerDocument;
      const range = owner.caretRangeFromPoint && owner.caretRangeFromPoint(spot.x, spot.y);
      if (range && element.contains(range.startContainer)) {
        const selection = owner.defaultView.getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
      }
    }
  }

  const BUTTON = { left: 0, middle: 1, right: 2, none: 0 };
  const HELD = { left: 1, middle: 4, right: 2, none: 0 };

  function mouse(event) {
    const spot = hit(event.x, event.y);
    if (!spot) {
      if (event.kind === "mouseMoved") {
        return "";
      }
      throw new Error("that point is outside the page");
    }
    if (event.kind === "mouseWheel") {
      return wheel(spot, event);
    }
    if (event.kind === "mouseMoved") {
      hover(spot, event);
      const held = { button: 0, buttons: pressed ? HELD[pressed.button] : 0 };
      fire(spot, event, "pointermove", Object.assign({}, held, { button: -1 }));
      fire(spot, event, "mousemove", held);
      return "";
    }
    if (spot.foreign) {
      throw new Error(
        "that point is inside a frame from another site, which Forge cannot click on macOS; open the frame's own address instead",
      );
    }
    const button = BUTTON[event.button] || 0;
    const detail = Math.max(1, event.clicks || 1);
    if (event.kind === "mousePressed") {
      hover(spot, event);
      const down = { button, buttons: HELD[event.button] || 0, detail };
      const wanted = fire(spot, event, "pointerdown", Object.assign({}, down, { detail: 0 }));
      const allowed = fire(spot, event, "mousedown", down);
      pressed = { element: spot.element, button: event.button };
      if (wanted || allowed) {
        if (allowed) {
          const target = chain(spot.element).find((at) => at.matches && at.matches(FOCUSABLE) && !at.matches(":disabled"));
          moveFocus(target || null);
          if (target) {
            placeCaret(spot, target);
          }
        }
      }
      if (event.button === "right") {
        fire(spot, event, "contextmenu", { button, buttons: 2 });
      }
      return "";
    }
    const up = { button, buttons: 0, detail };
    fire(spot, event, "pointerup", Object.assign({}, up, { detail: 0 }));
    fire(spot, event, "mouseup", up);
    const start = pressed;
    pressed = null;
    if (!start || start.button !== event.button || !start.element.isConnected) {
      return "";
    }
    const shared = chain(start.element).find((at) => chain(spot.element).includes(at));
    if (!shared) {
      return "";
    }
    const at = { element: shared, x: spot.x, y: spot.y };
    if (event.button === "left") {
      fire(at, event, "click", up);
      if (detail === 2) {
        fire(at, event, "dblclick", up);
      }
    } else {
      fire(at, event, "auxclick", up);
    }
    return "";
  }

  function wheel(spot, event) {
    const allowed = spot.element.dispatchEvent(
      new WheelEvent("wheel", init(spot, event, { deltaX: event.deltaX || 0, deltaY: event.deltaY || 0, deltaMode: 0 })),
    );
    if (allowed) {
      scrollFrom(spot.element, event.deltaX || 0, event.deltaY || 0);
    }
    return "";
  }

  function scrollFrom(element, dx, dy) {
    const root = document.scrollingElement || document.documentElement;
    for (const at of chain(element)) {
      const style = getComputedStyle(at);
      const roomY = dy !== 0 && /auto|scroll/.test(style.overflowY) && at.scrollHeight > at.clientHeight;
      const roomX = dx !== 0 && /auto|scroll/.test(style.overflowX) && at.scrollWidth > at.clientWidth;
      if ((roomY || roomX) && at !== root && at !== document.body) {
        const top = at.scrollTop;
        const left = at.scrollLeft;
        at.scrollBy(dx, dy);
        if (at.scrollTop !== top || at.scrollLeft !== left) {
          return;
        }
      }
    }
    window.scrollBy(dx, dy);
  }

  function setValue(element, value, data, kind) {
    element.value = value;
    element.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, data, inputType: kind }));
  }

  function takesText(element) {
    if (!element) {
      return false;
    }
    if (element.isContentEditable || element.tagName === "TEXTAREA") {
      return !element.readOnly;
    }
    return element.tagName === "INPUT" && !element.readOnly && (TEXT_TYPES.has(element.type) || PICKED_TYPES.has(element.type));
  }

  function pickOption(element, text) {
    const wanted = squeeze(text).toLowerCase();
    const options = Array.from(element.options).filter((option) => !option.disabled);
    const found =
      options.find((option) => squeeze(option.label).toLowerCase() === wanted) ||
      options.find((option) => option.value.toLowerCase() === wanted) ||
      options.find((option) => squeeze(option.label).toLowerCase().startsWith(wanted));
    if (!found || !wanted) {
      const labels = options.slice(0, 20).map((option) => squeeze(option.label));
      throw new Error(`the list has no option "${cut(text, 80)}"; its options are: ${labels.join(", ")}`);
    }
    if (element.selectedIndex !== found.index) {
      element.selectedIndex = found.index;
      element.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
      element.dispatchEvent(new Event("change", { bubbles: true }));
    }
  }

  function text(value) {
    const element = active();
    if (element && element.tagName === "SELECT") {
      pickOption(element, value);
      return "";
    }
    if (!takesText(element)) {
      throw new Error("nothing on the page is ready to take text; click a text field first");
    }
    if (element.isContentEditable) {
      element.ownerDocument.execCommand("insertText", false, value);
      return "";
    }
    if (PICKED_TYPES.has(element.type)) {
      setValue(element, value, value, "insertReplacementText");
      element.dispatchEvent(new Event("change", { bubbles: true }));
      if (element.value === "" && value !== "") {
        throw new Error(`the ${element.type} field did not take "${cut(value, 80)}"; use its standard form, for example 2026-01-31 for a date`);
      }
      return "";
    }
    const line = element.tagName === "TEXTAREA" ? value : value.replace(/[\r\n]+/g, " ");
    const before = element.value;
    let refused = false;
    const watch = (event) => {
      refused = event.defaultPrevented;
    };
    const view = viewOf(element);
    view.addEventListener("beforeinput", watch);
    const done = element.ownerDocument.execCommand("insertText", false, line);
    view.removeEventListener("beforeinput", watch);
    if (!done && !refused && element.value === before && line !== "") {
      let start = before.length;
      let end = before.length;
      try {
        if (element.selectionStart !== null) {
          start = element.selectionStart;
          end = element.selectionEnd;
        }
      } catch (_) {
        start = before.length;
        end = before.length;
      }
      setValue(element, before.slice(0, start) + line + before.slice(end), line, "insertText");
    }
    edited.add(element);
    return "";
  }

  const KEY_CODES = {
    Backspace: 8,
    Tab: 9,
    Enter: 13,
    Shift: 16,
    Control: 17,
    Alt: 18,
    Escape: 27,
    " ": 32,
    PageUp: 33,
    PageDown: 34,
    End: 35,
    Home: 36,
    ArrowLeft: 37,
    ArrowUp: 38,
    ArrowRight: 39,
    ArrowDown: 40,
    Insert: 45,
    Delete: 46,
    Meta: 91,
  };

  function keyCode(key) {
    if (KEY_CODES[key]) {
      return KEY_CODES[key];
    }
    const digit = /^F(\d{1,2})$/.exec(key);
    if (digit) {
      return 111 + Number(digit[1]);
    }
    return key.length === 1 ? key.toUpperCase().charCodeAt(0) : 0;
  }

  function codeOf(key, code) {
    if (code && code !== key) {
      return code;
    }
    if (/^[a-z]$/i.test(key)) {
      return `Key${key.toUpperCase()}`;
    }
    if (/^[0-9]$/.test(key)) {
      return `Digit${key}`;
    }
    return key === " " ? "Space" : key;
  }

  function submitFrom(element) {
    const form = element.form;
    if (!form) {
      finishEdit(element);
      return;
    }
    finishEdit(element);
    const button = Array.from(form.elements).find(
      (at) => (at.tagName === "BUTTON" || at.tagName === "INPUT") && (at.type === "submit" || at.type === "image"),
    );
    if (button) {
      if (!button.disabled) {
        button.click();
      }
      return;
    }
    const fields = Array.from(form.elements).filter((at) => at.tagName === "INPUT" && TEXT_TYPES.has(at.type));
    if (fields.length > 1) {
      return;
    }
    if (form.requestSubmit) {
      form.requestSubmit();
    } else if (form.reportValidity() && form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }))) {
      form.submit();
    }
  }

  function tabFrom(element, back) {
    const list = Array.from(document.querySelectorAll(FOCUSABLE)).filter(
      (at) => at.tabIndex >= 0 && !at.matches(":disabled") && at.getClientRects().length > 0 && getComputedStyle(at).visibility === "visible",
    );
    if (!list.length) {
      return;
    }
    const at = list.indexOf(element);
    const next = back ? (at <= 0 ? list.length - 1 : at - 1) : at === list.length - 1 ? 0 : at + 1;
    const target = list[next];
    moveFocus(target);
    target.scrollIntoView({ block: "nearest", inline: "nearest" });
    if (target.tagName === "INPUT" && TEXT_TYPES.has(target.type)) {
      target.select();
    }
  }

  function moveCaret(element, direction, unit, extend) {
    const selection = viewOf(element).getSelection();
    if (selection && selection.modify) {
      selection.modify(extend ? "extend" : "move", direction, unit);
    }
  }

  function stepRadio(element, delta) {
    const scope = element.form || document;
    const group = Array.from(scope.querySelectorAll('input[type="radio"]')).filter(
      (at) => at.name === element.name && !at.disabled,
    );
    const next = group[(group.indexOf(element) + delta + group.length) % group.length];
    if (next && next !== element) {
      moveFocus(next);
      next.click();
    }
  }

  function stepSelect(element, index) {
    const options = Array.from(element.options);
    const step = index > element.selectedIndex ? 1 : -1;
    let at = Math.min(Math.max(index, 0), options.length - 1);
    while (options[at] && options[at].disabled) {
      at += step;
    }
    if (options[at] && at !== element.selectedIndex) {
      element.selectedIndex = at;
      element.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
      element.dispatchEvent(new Event("change", { bubbles: true }));
    }
  }

  function arrow(element, event) {
    const { key } = event;
    const shift = (event.modifiers & 8) !== 0;
    const vertical = key === "ArrowUp" || key === "ArrowDown";
    const forward = key === "ArrowDown" || key === "ArrowRight" || key === "End" || key === "PageDown";
    const edge = key === "Home" || key === "End";
    const page = key === "PageUp" || key === "PageDown";
    if (element && element.tagName === "SELECT") {
      const last = element.options.length - 1;
      stepSelect(element, edge ? (forward ? last : 0) : element.selectedIndex + (forward ? 1 : -1));
      return;
    }
    if (element && element.tagName === "INPUT" && element.type === "radio" && !edge && !page) {
      stepRadio(element, forward ? 1 : -1);
      return;
    }
    const steps = element && element.tagName === "INPUT" && (element.type === "range" || (element.type === "number" && vertical));
    if (steps && !edge && !page) {
      const up = key === "ArrowUp" || key === "ArrowRight";
      if (up) {
        element.stepUp();
      } else {
        element.stepDown();
      }
      element.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
      element.dispatchEvent(new Event("change", { bubbles: true }));
      return;
    }
    if (takesText(element) && !page) {
      moveCaret(element, forward ? "forward" : "backward", edge ? "lineboundary" : vertical ? "line" : "character", shift);
      return;
    }
    const height = innerHeight * 0.9;
    const all = document.documentElement.scrollHeight;
    const amount = edge ? all : page ? height : 40;
    const signed = forward ? amount : -amount;
    if (vertical || edge || page) {
      scrollFrom(element || document.body, 0, signed);
    } else {
      scrollFrom(element || document.body, signed, 0);
    }
  }

  function act(element, event) {
    const { key } = event;
    const mods = event.modifiers || 0;
    const owner = (element && element.ownerDocument) || document;
    const tag = element ? element.tagName : "";
    if ((mods & (2 | 4)) !== 0) {
      if (key.toLowerCase() === "a") {
        owner.execCommand("selectAll");
      }
      return;
    }
    const clickable =
      tag === "BUTTON" ||
      tag === "SUMMARY" ||
      (tag === "INPUT" && ["button", "submit", "reset", "image", "file", "checkbox", "radio"].includes(element.type));
    switch (key) {
      case "Enter":
        if (tag === "TEXTAREA") {
          owner.execCommand("insertLineBreak");
          edited.add(element);
        } else if (element && element.isContentEditable) {
          owner.execCommand("insertParagraph");
        } else if (tag === "INPUT" && !["button", "submit", "reset", "image", "file"].includes(element.type)) {
          submitFrom(element);
        } else if (clickable || tag === "A" || tag === "AREA") {
          element.click();
        }
        return;
      case "Tab":
        tabFrom(element, (mods & 8) !== 0);
        return;
      case "Escape": {
        const open = Array.from(owner.querySelectorAll("dialog[open]")).pop();
        if (open && open.matches(":modal") && open.dispatchEvent(new Event("cancel", { cancelable: true }))) {
          open.close();
        }
        return;
      }
      case "Backspace":
      case "Delete":
        if (takesText(element)) {
          owner.execCommand(key === "Delete" ? "forwardDelete" : "delete");
          edited.add(element);
        }
        return;
      case "ArrowUp":
      case "ArrowDown":
      case "ArrowLeft":
      case "ArrowRight":
      case "Home":
      case "End":
      case "PageUp":
      case "PageDown":
        arrow(element, event);
        return;
      default:
    }
    if (key === " " && clickable) {
      element.click();
      return;
    }
    if (event.text) {
      if (takesText(element) && !PICKED_TYPES.has(element.type)) {
        text(event.text);
      } else if (key === " ") {
        scrollFrom(element || document.body, 0, innerHeight * (mods & 8 ? -0.9 : 0.9));
      }
    }
  }

  function key(event) {
    const element = active() || document.body || document.documentElement;
    const mods = event.modifiers || 0;
    const code = keyCode(event.key);
    const make = (kind, legacy) =>
      new KeyboardEvent(kind, {
        bubbles: true,
        cancelable: true,
        composed: true,
        view: viewOf(element),
        key: event.key,
        code: codeOf(event.key, event.code),
        keyCode: legacy,
        which: legacy,
        charCode: kind === "keypress" ? legacy : 0,
        altKey: (mods & 1) !== 0,
        ctrlKey: (mods & 2) !== 0,
        metaKey: (mods & 4) !== 0,
        shiftKey: (mods & 8) !== 0,
      });
    if (event.kind === "keyUp") {
      element.dispatchEvent(make("keyup", code));
      return "";
    }
    if (!element.dispatchEvent(make("keydown", code))) {
      return "";
    }
    const typed = event.text && event.text.length === 1 ? event.text : event.key === "Enter" ? "\r" : "";
    if (typed && (mods & (2 | 4)) === 0 && !element.dispatchEvent(make("keypress", typed.charCodeAt(0)))) {
      return "";
    }
    act(active(), event);
    return "";
  }

  function size() {
    const root = document.documentElement;
    const body = document.body;
    return JSON.stringify({
      x: -window.scrollX,
      y: -window.scrollY,
      width: Math.max(root.clientWidth, root.scrollWidth),
      height: Math.max(root.clientHeight, root.scrollHeight, body ? body.scrollHeight : 0),
      zoom: 1,
    });
  }

  let strips = null;

  // One screen of a whole-page picture. What follows the scroll would be in every screen, so
  // after the first one it is hidden or put back in its place until strip() ends the picture.
  function strip(top) {
    if (top === undefined) {
      if (strips) {
        for (const [element, style] of strips.changed) {
          if (style === null) {
            element.removeAttribute("style");
          } else {
            element.style.cssText = style;
          }
        }
        window.scrollTo({ left: strips.x, top: strips.y, behavior: "instant" });
      }
      strips = null;
      return "";
    }
    if (!strips) {
      strips = { x: window.scrollX, y: window.scrollY, changed: [], settled: false };
    }
    if (top > 0 && !strips.settled) {
      strips.settled = true;
      const all = document.querySelectorAll("body *");
      for (let at = 0; at < all.length && at < MAX_ELEMENTS; at += 1) {
        const element = all[at];
        const position = getComputedStyle(element).position;
        if (position !== "fixed" && position !== "sticky") {
          continue;
        }
        strips.changed.push([element, element.getAttribute("style")]);
        element.style.setProperty("transition", "none", "important");
        if (position === "fixed") {
          element.style.setProperty("visibility", "hidden", "important");
        } else {
          element.style.setProperty("position", "relative", "important");
          element.style.setProperty("inset", "auto", "important");
        }
      }
    }
    window.scrollTo({ left: 0, top, behavior: "instant" });
    const root = document.documentElement;
    return JSON.stringify({
      y: window.scrollY,
      width: root.clientWidth,
      height: window.innerHeight,
      document: performance.timeOrigin,
    });
  }
  window.addEventListener("pagehide", () => strip());

  globalThis.forgePage = Object.freeze({ ax, scroll, quads, mouse, key, text, size, strip });
})();
