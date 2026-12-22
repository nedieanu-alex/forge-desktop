(() => {
  const MAX_ELEMENTS = 2000;
  const MAX_STYLE_ROWS = 2000;
  const MAX_ASSETS = 500;
  const MAX_HTML = 2 * 1024 * 1024;
  const PROPERTIES = [
    "color",
    "background-color",
    "border-top-color",
    "font-family",
    "font-size",
    "font-weight",
    "border-top-left-radius",
    "padding-top",
    "padding-left",
    "margin-top",
    "margin-bottom",
    "gap",
  ];

  const tallies = new Map();
  const elements = document.body ? document.body.querySelectorAll("*") : [];
  const sampled = Math.min(elements.length, MAX_ELEMENTS);
  for (let index = 0; index < sampled; index += 1) {
    const style = getComputedStyle(elements[index]);
    for (const property of PROPERTIES) {
      const value = style.getPropertyValue(property).trim();
      if (!value) {
        continue;
      }
      const key = property + "\u0000" + value;
      tallies.set(key, (tallies.get(key) || 0) + 1);
    }
  }
  const styles = [];
  for (const [key, count] of tallies) {
    const split = key.indexOf("\u0000");
    styles.push({ property: key.slice(0, split), value: key.slice(split + 1), count });
  }
  styles.sort((a, b) => b.count - a.count);

  const assets = [];
  const seen = new Set();
  const add = (kind, url) => {
    if (!url || assets.length >= MAX_ASSETS) {
      return;
    }
    let absolute;
    try {
      absolute = new URL(url, document.baseURI).href;
    } catch (_) {
      return;
    }
    if (!/^https?:/i.test(absolute)) {
      return;
    }
    const key = kind + " " + absolute;
    if (seen.has(key)) {
      return;
    }
    seen.add(key);
    assets.push({ kind, url: absolute });
  };
  const each = (selector, kind, attribute) => {
    document.querySelectorAll(selector).forEach((element) => add(kind, element.getAttribute(attribute)));
  };
  each("img[src]", "img", "src");
  each("link[rel~='stylesheet'][href]", "stylesheet", "href");
  each("script[src]", "script", "src");
  each("link[rel~='icon'][href]", "icon", "href");
  each("video[src], audio[src], source[src]", "media", "src");
  if (window.performance && performance.getEntriesByType) {
    performance.getEntriesByType("resource").forEach((entry) => {
      if (/\.(woff2?|ttf|otf)(\?|#|$)/i.test(entry.name)) {
        add("font", entry.name);
      }
    });
  }

  const copy = document.documentElement.cloneNode(true);
  copy.querySelectorAll("input").forEach((element) => element.removeAttribute("value"));
  copy.querySelectorAll("textarea").forEach((element) => {
    element.textContent = "";
  });
  copy.querySelectorAll("script:not([src])").forEach((element) => {
    element.textContent = "";
  });
  const html = ("<!DOCTYPE html>\n" + copy.outerHTML).slice(0, MAX_HTML);

  return JSON.stringify({
    url: location.href,
    title: document.title,
    html,
    styles: styles.slice(0, MAX_STYLE_ROWS),
    assets,
  });
})()
