(() => {
  "use strict";
  const port = window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.forgePageLog;
  if (!port) {
    return;
  }
  const stringify = JSON.stringify.bind(JSON);
  const send = port.postMessage.bind(port);
  const MAX_PART = 2000;
  const MAX_PARTS = 20;
  let nextId = 1;

  const post = (record) => {
    try {
      send(stringify(record));
    } catch (_) {
      return;
    }
  };
  const cut = (text) => (text.length > MAX_PART ? text.slice(0, MAX_PART) : text);
  const show = (value) => {
    try {
      if (typeof value === "string") {
        return cut(value);
      }
      if (value instanceof Error) {
        return cut(`${value.name}: ${value.message}`);
      }
      if (value !== null && typeof value === "object") {
        return cut(stringify(value) || String(value));
      }
      return cut(String(value));
    } catch (_) {
      return "[value]";
    }
  };
  const address = (value) => {
    try {
      return cut(new URL(String(value), document.baseURI).href);
    } catch (_) {
      return cut(String(value));
    }
  };

  for (const [name, level] of [
    ["log", "log"],
    ["info", "info"],
    ["warn", "warning"],
    ["error", "error"],
    ["debug", "debug"],
  ]) {
    const original = console[name];
    console[name] = function (...args) {
      post({ k: "console", level, text: args.slice(0, MAX_PARTS).map(show).join(" ") });
      return original.apply(this, args);
    };
  }

  window.addEventListener(
    "error",
    (event) => {
      const target = event.target;
      if (target && target !== window && target.tagName) {
        const url = target.currentSrc || target.src || target.href;
        if (url) {
          const id = nextId;
          nextId += 1;
          post({ k: "net", phase: "start", id, method: "GET", url: address(url), type: target.tagName.toLowerCase() });
          post({ k: "net", phase: "fail", id, error: "failed to load" });
        }
        return;
      }
      post({ k: "error", text: cut(event.error ? show(event.error) : String(event.message)) });
    },
    true,
  );
  window.addEventListener("unhandledrejection", (event) => {
    post({ k: "error", text: `Unhandled promise rejection: ${show(event.reason)}` });
  });

  const realFetch = window.fetch;
  if (typeof realFetch === "function") {
    window.fetch = function (input, options) {
      const id = nextId;
      nextId += 1;
      const request = typeof Request === "function" && input instanceof Request ? input : null;
      const method = String((options && options.method) || (request && request.method) || "GET").toUpperCase();
      post({ k: "net", phase: "start", id, method: cut(method), url: address(request ? request.url : input), type: "fetch" });
      const result = realFetch.apply(this, arguments);
      return result.then(
        (response) => {
          post({ k: "net", phase: "done", id, status: response.status });
          return response;
        },
        (error) => {
          post({ k: "net", phase: "fail", id, error: show(error) });
          throw error;
        },
      );
    };
  }

  const xhr = window.XMLHttpRequest && window.XMLHttpRequest.prototype;
  if (xhr) {
    const open = xhr.open;
    const start = xhr.send;
    const opened = new WeakMap();
    xhr.open = function (method, url) {
      opened.set(this, { method: String(method).toUpperCase(), url: address(url) });
      return open.apply(this, arguments);
    };
    xhr.send = function () {
      const about = opened.get(this);
      if (about) {
        const id = nextId;
        nextId += 1;
        post({ k: "net", phase: "start", id, method: cut(about.method), url: about.url, type: "xhr" });
        this.addEventListener(
          "loadend",
          () => {
            if (this.status) {
              post({ k: "net", phase: "done", id, status: this.status });
            } else {
              post({ k: "net", phase: "fail", id, error: "the request failed or was blocked" });
            }
          },
          { once: true },
        );
      }
      return start.apply(this, arguments);
    };
  }

  try {
    new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) {
        if (entry.initiatorType === "fetch" || entry.initiatorType === "xmlhttprequest") {
          continue;
        }
        const id = nextId;
        nextId += 1;
        post({ k: "net", phase: "start", id, method: "GET", url: cut(entry.name), type: entry.initiatorType || "other" });
        post({
          k: "net",
          phase: "done",
          id,
          status: entry.responseStatus || 0,
          ms: Math.round(entry.duration),
          size: entry.transferSize || 0,
        });
      }
    }).observe({ type: "resource", buffered: true });
  } catch (_) {
    return;
  }
})();
