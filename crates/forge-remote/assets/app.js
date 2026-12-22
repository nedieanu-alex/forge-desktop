"use strict";
(function () {
  var EVENT_KINDS = [
    "session.turn.ended", "planner.card.changed", "approval.requested", "approval.decided",
    "approval.expired", "workflow.run.started", "workflow.run.step", "workflow.gate.waiting",
    "workflow.run.finished", "seo.audit.finished", "terminal.exited"
  ];
  var COLUMNS = [
    ["needs_you", "Needs you"], ["running", "Running"], ["review", "In review"],
    ["queued", "Queued"], ["done", "Done"]
  ];
  var MAX_PROJECTS = 6;
  var MIN_REFRESH_MS = 8000;

  function takeCode() {
    var hash = window.location.hash || "";
    var match = /(?:^#|&)code=([A-Za-z0-9_-]+)/.exec(hash);
    if (hash) {
      window.history.replaceState(null, "", window.location.pathname + window.location.search);
    }
    return match ? match[1] : "";
  }

  var pairCode = takeCode();
  var state = {
    me: null, csrf: "", tab: "sessions", snap: null, selected: null, transcript: null,
    notes: [], stream: null, lastRefresh: 0, timer: null, seoSites: [], busy: false
  };

  function byId(id) { return document.getElementById(id); }

  function el(tag, cls, text) {
    var node = document.createElement(tag);
    if (cls) { node.className = cls; }
    if (text !== undefined && text !== null) { node.textContent = String(text); }
    return node;
  }

  function clear(node) {
    while (node.firstChild) { node.removeChild(node.firstChild); }
  }

  function add(parent) {
    for (var i = 1; i < arguments.length; i += 1) {
      if (arguments[i]) { parent.appendChild(arguments[i]); }
    }
    return parent;
  }

  function button(label, cls, onClick) {
    var node = el("button", "btn" + (cls ? " " + cls : ""), label);
    node.type = "button";
    node.addEventListener("click", function () { onClick(node); });
    return node;
  }

  function list(value) { return Array.isArray(value) ? value : []; }

  function cap(text) {
    var s = String(text || "");
    return s.charAt(0).toUpperCase() + s.slice(1);
  }

  function screen(name) {
    ["loading", "pair", "gone", "app"].forEach(function (id) {
      byId(id).hidden = id !== name;
    });
  }

  function failure(status, json) {
    var info = json && json.error ? json.error : {};
    var error = new Error(info.message || "Request failed (" + status + ")");
    error.status = status;
    error.code = info.code || "";
    error.next = info.next || "";
    return error;
  }

  function request(method, path, body, csrf) {
    var headers = {};
    var init = { method: method, credentials: "same-origin", cache: "no-store", headers: headers };
    if (body !== null) {
      headers["Content-Type"] = "application/json";
      init.body = JSON.stringify(body);
    }
    if (csrf) { headers["X-Forge-Csrf"] = csrf; }
    return fetch(path, init).then(function (res) {
      return res.json().catch(function () { return null; }).then(function (json) {
        if (!res.ok) { throw failure(res.status, json); }
        return json;
      });
    });
  }

  function post(path, body) { return request("POST", path, body, state.csrf); }
  function read(id, params) { return post("/api/read", { id: id, params: params || {} }); }
  function act(id, input) { return post("/api/do", { id: id, input: input }); }
  function rows(out) { return out && out.data ? list(out.data.rows) : []; }

  function has(ability) {
    return !!state.me && list(state.me.abilities).indexOf(ability) >= 0;
  }

  function toast(text, bad) {
    var node = byId("toast");
    node.textContent = String(text).slice(0, 300);
    node.className = "toast" + (bad ? " bad" : "");
    node.hidden = false;
    window.clearTimeout(toast.timer);
    toast.timer = window.setTimeout(function () { node.hidden = true; }, 5000);
  }

  function onError(error) {
    if (error && error.status === 401) {
      showGone("This phone is not paired", "Its access expired or was revoked. Pair again from Settings, Remote access, on the computer.", false);
      return;
    }
    toast(error && error.message ? error.message : "Something went wrong", true);
  }

  function showGone(title, body, retry) {
    closeStream();
    byId("gone-title").textContent = title;
    byId("gone-body").textContent = body;
    byId("gone-retry").hidden = !retry;
    screen("gone");
  }

  function browserName() {
    var ua = window.navigator.userAgent || "";
    var names = [["Edg/", "Edge"], ["SamsungBrowser", "Samsung"], ["Firefox", "Firefox"], ["CriOS", "Chrome"], ["Chrome", "Chrome"], ["Safari", "Safari"]];
    for (var i = 0; i < names.length; i += 1) {
      if (ua.indexOf(names[i][0]) >= 0) { return names[i][1]; }
    }
    return "Browser";
  }

  function showPair() {
    byId("pair-name").value = "Phone · " + browserName();
    byId("pair-error").hidden = true;
    screen("pair");
  }

  function confirmPair() {
    var name = byId("pair-name").value.trim().slice(0, 40) || "Phone";
    var errorBox = byId("pair-error");
    var go = byId("pair-confirm");
    var label = go.textContent;
    go.disabled = true;
    go.textContent = "Press Allow on the computer…";
    errorBox.hidden = true;
    request("POST", "/api/pair", { code: pairCode, name: name }, "").then(function () {
      pairCode = "";
      window.history.replaceState(null, "", "/");
      start();
    }).catch(function (error) {
      var text = error.message;
      go.textContent = label;
      if (error.status === 429) {
        text = "Too many tries. Wait a minute, then scan a new code.";
      } else if (error.status === 403 && String(error.message).indexOf("did not allow") >= 0) {
        text = "The computer did not allow this phone. Show a new code on the computer, scan it, and press Allow there.";
      } else if (error.status === 400 || error.status === 401 || error.status === 403) {
        text = "This code expired or was already used. On the computer, choose New code in Settings, Remote access, and scan again.";
      }
      errorBox.textContent = text;
      errorBox.hidden = false;
      go.disabled = false;
    });
  }

  function start() {
    screen("loading");
    request("GET", "/api/me", null, "").then(function (me) {
      state.me = me;
      state.csrf = me && me.csrf ? me.csrf : "";
      openApp();
    }).catch(function (error) {
      if (error.status === 401) {
        showGone("This phone is not paired", "On the computer, open Settings, Remote access, press Show pairing code and scan it with this phone.", true);
      } else if (error.status === 503) {
        showGone("Remote access is off", "Turn it on in Settings, Remote access, on the computer.", true);
      } else {
        showGone("Cannot reach your computer", "Check that Forge is running and this phone is on the same network.", true);
      }
    });
  }

  function computerName() {
    var raw = state.me && state.me.computer ? String(state.me.computer) : "";
    var first = raw.split(".")[0];
    if (!first || /^[0-9]+$/.test(first)) { return "This computer"; }
    return first;
  }

  function setOnline(on) {
    var dot = byId("dot");
    dot.className = "dot" + (on ? " on" : "");
    dot.setAttribute("aria-label", on ? "Online" : "Offline");
    var via = state.me && state.me.via === "tailscale" ? "Tailscale" : "Same Wi-Fi";
    byId("sub").textContent = computerName() + " · " + (on ? "online" : "offline") + " · via " + via;
  }

  function openApp() {
    screen("app");
    setOnline(false);
    openStream();
    selectTab(state.tab);
  }

  function closeStream() {
    if (state.stream) {
      state.stream.close();
      state.stream = null;
    }
  }

  function openStream() {
    if (state.stream || !window.EventSource) { return; }
    var source = new window.EventSource("/api/events");
    state.stream = source;
    source.onopen = function () { setOnline(true); };
    source.onerror = function () {
      setOnline(false);
      if (source.readyState === 2) {
        state.stream = null;
        window.setTimeout(function () {
          request("GET", "/api/me", null, "").then(openStream).catch(onError);
        }, 4000);
      }
    };
    var handle = function (event) {
      var message = null;
      try { message = JSON.parse(event.data); } catch (ignored) { message = null; }
      if (message && message.line) { toast(message.line, false); }
      scheduleRefresh(1200);
    };
    source.onmessage = handle;
    EVENT_KINDS.forEach(function (kind) { source.addEventListener(kind, handle); });
  }

  function scheduleRefresh(delay) {
    window.clearTimeout(state.timer);
    var wait = Math.max(delay, MIN_REFRESH_MS - (Date.now() - state.lastRefresh));
    state.timer = window.setTimeout(refresh, wait);
  }

  function refreshNow() {
    window.clearTimeout(state.timer);
    state.timer = window.setTimeout(refresh, 300);
  }

  function safe(promise, fallback) {
    return promise.then(function (out) { return out && out.data ? out.data : fallback; }).catch(function (error) {
      if (error.status === 401) { throw error; }
      state.problem = error.message;
      return fallback;
    });
  }

  function loadProject(project) {
    var params = { project: project.id };
    return Promise.all([
      safe(read("planner.cards", params), { cards: [] }),
      safe(read("approvals", params), { rows: [] }),
      safe(read("browser.tabs", params), { rows: [] }),
      safe(read("workflows", params), { rows: [] })
    ]).then(function (parts) {
      return { project: project, cards: list(parts[0].cards), approvals: list(parts[1].rows), tabs: list(parts[2].rows), workflows: list(parts[3].rows) };
    });
  }

  function refresh() {
    state.lastRefresh = Date.now();
    if (!has("watch")) {
      state.snap = { projects: [], parts: [] };
      render();
      return Promise.resolve();
    }
    state.problem = "";
    return read("projects", {}).then(function (out) {
      var projects = rows(out).slice(0, MAX_PROJECTS);
      return Promise.all([
        Promise.all(projects.map(loadProject)),
        safe(read("seo.sites", {}), { rows: [] })
      ]).then(function (result) {
        state.snap = { projects: projects, parts: result[0] };
        state.seoSites = list(result[1].rows);
        pickDefaultSession();
        render();
        if (state.problem) { toast(state.problem, true); }
      });
    }).catch(onError);
  }

  function pickDefaultSession() {
    if (state.selected) { return; }
    var parts = state.snap ? state.snap.parts : [];
    for (var i = 0; i < parts.length; i += 1) {
      for (var j = 0; j < parts[i].cards.length; j += 1) {
        var card = parts[i].cards[j];
        if (card.column === "running" || card.column === "needs_you") {
          state.selected = { session: card.session, title: card.title, project: card.project };
          return;
        }
      }
    }
  }

  function updateComposer() {
    var input = byId("send");
    var go = byId("send-go");
    var able = has("send") && !!state.selected;
    input.disabled = !able;
    go.disabled = !able;
    if (!has("send")) {
      input.placeholder = "Sending is turned off for phones";
    } else if (state.selected) {
      input.placeholder = "Message " + state.selected.title + "…";
    } else {
      input.placeholder = "Pick a session to message it";
    }
  }

  function sendMessage(event) {
    event.preventDefault();
    var input = byId("send");
    var text = input.value.trim();
    if (!text || !state.selected) { return; }
    var target = state.selected;
    input.value = "";
    act("session.send", { session: target.session, text: text }).then(function () {
      toast("Sent to " + target.title, false);
      refreshNow();
    }).catch(function (error) { input.value = text; onError(error); });
  }

  function selectTab(tab) {
    state.tab = tab;
    state.transcript = null;
    var buttons = byId("nav").querySelectorAll("button");
    for (var i = 0; i < buttons.length; i += 1) {
      buttons[i].className = buttons[i].getAttribute("data-tab") === tab ? "on" : "";
    }
    if (state.snap) { render(); }
    if (tab === "new") { return; }
    refresh();
  }

  function render() {
    var main = byId("main");
    updateComposer();
    if (!has("watch") && state.tab !== "new") {
      clear(main);
      add(main, el("p", "muted", "Watching is turned off for phones. Turn it on in Settings, Remote access, on the computer."));
      return;
    }
    if (state.transcript) { renderTranscript(main); return; }
    if (state.tab === "new") {
      if (!main.querySelector("form.newtask")) { renderNewTask(main); }
      return;
    }
    clear(main);
    if (!state.snap) { return; }
    if (state.tab === "planner") { renderPlanner(main); }
    else if (state.tab === "seo") { renderSeo(main); }
    else { renderSessions(main); }
  }

  function targetList(items) {
    var box = el("div", "targets");
    list(items).slice(0, 8).forEach(function (item) { add(box, el("div", "", item)); });
    return box;
  }

  function startsNegative(text) { return /^can(?:'|’)?t|^cannot|^can not/i.test(String(text || "")); }

  function approvalCard(view) {
    var intent = view.intent || {};
    var card = el("div", "card ask");
    add(card, add(el("div", "row small"), el("span", "chip", view.class), el("span", "muted", view.who)));
    add(card, el("div", "what", intent.what));
    add(card, targetList(intent.targets));
    var undo = intent.undo || (view.class === "destructive" || view.class === "external" ? "Can't be undone" : "");
    if (undo) { add(card, el("div", "line" + (startsNegative(undo) ? " bad" : ""), undo)); }
    add(card, el("div", "wait", cap(view.waits)));
    if (has("approve")) {
      add(card, add(el("div", "btns"),
        button("Deny", "", function () { decide(view, false); }),
        button("Allow", "pri", function () { decide(view, true); })));
    } else {
      add(card, el("div", "wait", "Decide on the desktop"));
    }
    return card;
  }

  function decide(view, allow) {
    post("/api/approval", { id: view.id, allow: allow }).then(function (res) {
      var what = view.intent ? view.intent.what : "";
      state.notes.push({
        title: (allow ? "You allowed: " : "You denied: ") + what,
        sub: allow ? String(res && res.text ? res.text : "").slice(0, 200) : "The agent was told and carries on without it"
      });
      window.setTimeout(function () { state.notes.shift(); if (state.tab === "sessions") { render(); } }, 10000);
      refreshNow();
    }).catch(onError);
  }

  function selectSession(card) {
    state.selected = { session: card.session, title: card.title, project: card.project };
    updateComposer();
  }

  function openTranscript(card) {
    selectSession(card);
    state.transcript = { session: card.session, title: card.title, project: card.project };
    render();
  }

  function livePath(url) {
    try {
      var parsed = new URL(String(url), window.location.href);
      return parsed.pathname + parsed.search;
    } catch (ignored) {
      return String(url || "");
    }
  }

  function runningCard(card, part) {
    var node = el("div", "card");
    var head = el("div", "row");
    var title = el("b", "tap", card.title);
    title.addEventListener("click", function () { openTranscript(card); });
    add(head, title, el("span", "right", card.meta));
    add(node, head);
    var heads = card.heads && card.heads[0] > 0 ? " · " + card.heads[0] + (card.heads[0] === 1 ? " head" : " heads") : "";
    add(node, el("div", "sub", card.agent + heads + " · " + part.project.name));
    var tab = part.tabs.filter(function (row) { return row.owner === "session" && row.session === card.session; })[0];
    if (tab) {
      add(node, add(el("div", "live"), add(el("div", "bar"),
        el("span", "tag", "● LIVE"), el("span", "where", (tab.title || "Browser") + " · " + livePath(tab.url)))));
    }
    if (has("stop")) {
      add(node, add(el("div", "btns"),
        button("Pause", "", function () { runAct("session.interrupt", { session: card.session }, "Paused"); }),
        button("Stop", "danger", function () { runAct("planner.card.stop", { session: card.session }, "Stopped"); })));
    }
    return node;
  }

  function runAct(id, input, done) {
    act(id, input).then(function () { toast(done, false); refreshNow(); }).catch(onError);
  }

  function siteNames(workflow) {
    var ids = workflow.touches && workflow.touches.sites ? list(workflow.touches.sites) : [];
    var names = ids.map(function (id) {
      var site = state.seoSites.filter(function (row) { return row.id === id; })[0];
      return site ? site.name || site.origin : "";
    }).filter(Boolean);
    return names.length ? names.join(", ") : "SEO";
  }

  function isSeo(workflow) {
    return !!workflow.touches && list(workflow.touches.sites).length > 0;
  }

  function seoRunning(workflow) {
    var run = workflow.last_run;
    return !!run && (run.state === "running" || run.state === "waiting");
  }

  function percentCard(workflow, project) {
    var node = el("div", "card");
    var head = el("div", "row");
    add(head, add(el("div", "grow"), el("b", "", workflow.name), el("div", "sub", siteNames(workflow) + " · SEO bot")));
    var meter = el("progress");
    meter.max = 100;
    meter.value = 0;
    var label = el("span", "right", "…");
    add(head, label);
    add(node, head, meter);
    post("/api/read", { id: "workflow", params: { project: project.id, workflow: workflow.slug } }).then(function (out) {
      var steps = out && out.data ? list(out.data.steps) : [];
      var at = workflow.last_run ? workflow.last_run.at_step : null;
      var index = 0;
      steps.forEach(function (step, i) { if (step.id === at) { index = i; } });
      var pct = steps.length ? Math.round((index / steps.length) * 100) : 0;
      meter.value = pct;
      label.textContent = pct + "%";
    }).catch(function () { label.textContent = ""; });
    if (has("seo")) {
      add(node, add(el("div", "btns"),
        button("Pause", "", function () { runAct("workflow.disable", { project: project.id, workflow: workflow.slug }, "Paused"); }),
        button("Stop", "danger", function () { runAct("workflow.stop", { project: project.id, workflow: workflow.slug, run: workflow.last_run.n }, "Stopped"); })));
    }
    return node;
  }

  function renderSessions(main) {
    var parts = state.snap.parts;
    var asks = [];
    parts.forEach(function (part) { part.approvals.forEach(function (view) { asks.push(view); }); });
    if (asks.length) {
      add(main, el("div", "eyebrow warn", "Approve actions · " + asks.length));
      var last = null;
      asks.forEach(function (view) {
        var asker = view.asker || {};
        var key = asker.head ? asker.head.lead : asker.session;
        if (key !== last) { add(main, el("div", "group", asker.title)); last = key; }
        add(main, approvalCard(view));
      });
    }
    state.notes.forEach(function (note) {
      add(main, add(el("div", "card slim"), add(el("div", "grow"), el("b", "", note.title), el("div", "sub", note.sub))));
    });
    add(main, el("div", "note", "Standing rules (\"Always allow…\") are made on the desktop only: the phone never changes settings."));
    var empty = true;
    parts.forEach(function (part) {
      part.cards.filter(function (card) { return card.column === "needs_you" && !card.ask; }).forEach(function (card) {
        empty = false;
        var node = el("div", "card ask");
        add(node, el("div", "eyebrow", "Needs you"), el("div", "what", card.title + " · " + part.project.name), el("div", "body", card.meta));
        var btns = el("div", "btns");
        if (has("approve") && has("send")) {
          add(btns, button("Approve", "pri", function () {
            runAct("session.send", { session: card.session, mode: "build", text: "Approved. Go ahead." }, "Approved");
          }));
        }
        if (has("send")) {
          add(btns, button("Change plan", "", function () { selectSession(card); byId("send").focus(); }));
        }
        if (btns.childNodes.length) { add(node, btns); }
        add(main, node);
      });
    });
    var running = [];
    parts.forEach(function (part) {
      part.cards.filter(function (card) { return card.column === "running"; }).forEach(function (card) { running.push(runningCard(card, part)); });
      part.workflows.filter(function (wf) { return isSeo(wf) && seoRunning(wf); }).forEach(function (wf) { running.push(percentCard(wf, part.project)); });
    });
    if (running.length) {
      empty = false;
      add(main, el("div", "eyebrow", "Running"));
      running.forEach(function (node) { add(main, node); });
    }
    var done = [];
    parts.forEach(function (part) {
      part.cards.filter(function (card) { return card.column === "done"; }).forEach(function (card) {
        done.push(add(el("div", "card slim"), add(el("div", "grow"), el("b", "", card.title), el("div", "sub", card.meta)), el("span", "", "✓")));
      });
    });
    if (done.length) {
      empty = false;
      add(main, el("div", "eyebrow", "Done today"));
      done.forEach(function (node) { add(main, node); });
    }
    if (empty && !asks.length) { add(main, el("p", "muted", "Nothing needs you and nothing is running.")); }
  }

  function renderPlanner(main) {
    var any = false;
    COLUMNS.forEach(function (column) {
      var cards = [];
      state.snap.parts.forEach(function (part) {
        part.cards.filter(function (card) { return card.column === column[0]; }).forEach(function (card) { cards.push([card, part]); });
      });
      if (!cards.length) { return; }
      any = true;
      add(main, el("div", "eyebrow", column[1] + " · " + cards.length));
      cards.forEach(function (pair) {
        var card = pair[0];
        var node = el("div", "card");
        var title = el("b", "tap", card.title);
        title.addEventListener("click", function () { openTranscript(card); });
        add(node, add(el("div", "row"), title, el("span", "right", card.meta)), el("div", "sub", pair[1].project.name + " · " + card.agent));
        if (column[0] === "queued" && has("send")) {
          add(node, add(el("div", "btns"), button("Start", "pri", function () { runAct("planner.card.start", { session: card.session }, "Started"); })));
        } else if (column[0] === "running" && has("stop")) {
          add(node, add(el("div", "btns"), button("Stop", "danger", function () { runAct("planner.card.stop", { session: card.session }, "Stopped"); })));
        }
        add(main, node);
      });
    });
    if (!any) { add(main, el("p", "muted", "The planner board is empty.")); }
  }

  function renderNewTask(main) {
    clear(main);
    if (!has("send")) {
      add(main, el("p", "muted", "Starting tasks is turned off for phones. Turn it on in Settings, Remote access, on the computer."));
      return;
    }
    var projects = state.snap ? state.snap.projects : [];
    var form = el("form", "newtask");
    form.autocomplete = "off";
    var select = el("select");
    projects.forEach(function (project) {
      var option = el("option", "", project.name);
      option.value = String(project.id);
      add(select, option);
    });
    var title = el("input");
    title.type = "text";
    title.maxLength = 120;
    var brief = el("textarea");
    brief.maxLength = 4000;
    var now = el("input");
    now.type = "checkbox";
    now.checked = true;
    var field = function (label, control) { return add(el("label", "field"), el("span", "muted", label), control); };
    var go = el("button", "btn pri", "Add task");
    go.type = "submit";
    add(form, field("Project", select), field("Title", title), field("What should it do?", brief),
      add(el("label", "check"), now, el("span", "", "Start now")), go);
    form.addEventListener("submit", function (event) {
      event.preventDefault();
      if (!title.value.trim() || !brief.value.trim() || !select.value) { toast("Give the task a title and a brief", true); return; }
      go.disabled = true;
      act("planner.task.create", { project: Number(select.value), title: title.value.trim(), brief: brief.value.trim(), start: now.checked }).then(function () {
        title.value = "";
        brief.value = "";
        toast("Task added", false);
        go.disabled = false;
        refreshNow();
      }).catch(function (error) { go.disabled = false; onError(error); });
    });
    add(main, form);
    if (!projects.length) { refresh(); }
  }

  function renderSeo(main) {
    if (!has("seo")) {
      add(main, el("p", "muted", "SEO controls are turned off for phones. Turn them on in Settings, Remote access, on the computer."));
      return;
    }
    add(main, el("div", "eyebrow", "Sites"));
    if (!state.seoSites.length) { add(main, el("p", "muted", "No websites yet.")); }
    state.seoSites.forEach(function (site) {
      var node = el("div", "card");
      var audit = site.last_audit;
      var line = audit ? audit.state + " · " + audit.errors + " errors · " + audit.warnings + " warnings" : "No audit yet";
      add(node, el("b", "", site.name || site.origin), el("div", "sub", line));
      add(node, add(el("div", "btns"), button("Run audit", "", function () { runAct("seo.audit.run", { site: site.id }, "Audit started"); })));
      add(main, node);
    });
    var bots = [];
    state.snap.parts.forEach(function (part) {
      part.workflows.filter(isSeo).forEach(function (wf) { bots.push([wf, part.project]); });
    });
    if (bots.length) { add(main, el("div", "eyebrow", "SEO bots")); }
    bots.forEach(function (pair) {
      var wf = pair[0];
      var node = el("div", "card");
      add(node, el("b", "", wf.name), el("div", "sub", siteNames(wf) + " · " + wf.state));
      var run = button("Run", "pri", function () { runAct("workflow.start", { project: pair[1].id, workflow: wf.slug }, "Started"); });
      var pause = button("Pause", "", function () { runAct("workflow.disable", { project: pair[1].id, workflow: wf.slug }, "Paused"); });
      run.disabled = wf.state !== "on" || seoRunning(wf);
      add(node, add(el("div", "btns"), run, pause));
      add(main, node);
    });
  }

  function renderTranscript(main) {
    clear(main);
    var back = el("button", "back", "‹ Back");
    back.type = "button";
    back.addEventListener("click", function () { state.transcript = null; render(); });
    add(main, back, el("div", "eyebrow", state.transcript.title));
    var holder = el("div", "muted", "Loading…");
    add(main, holder);
    read("session.transcript", { session: state.transcript.session, turns: 5 }).then(function (out) {
      clear(holder);
      holder.className = "";
      var turns = rows(out);
      if (!turns.length) { add(holder, el("p", "muted", "No turns yet.")); }
      turns.forEach(function (turn) {
        var node = el("div", "card turn");
        add(node, el("div", "you", turn.prompt), el("div", "ans", turn.answer));
        var tools = list(turn.tools).map(function (tool) { return tool.name + " ×" + tool.calls; });
        if (tools.length) { add(node, el("div", "small muted", tools.join(" · "))); }
        if (turn.outcome) { add(node, el("div", "small muted", turn.outcome)); }
        add(holder, node);
      });
    }).catch(function (error) { holder.textContent = ""; onError(error); });
  }

  function forgetPhone() {
    var go = byId("forget");
    if (!forgetPhone.armed) {
      forgetPhone.armed = true;
      go.textContent = "Tap again to forget";
      window.setTimeout(function () { forgetPhone.armed = false; go.textContent = "Forget this phone"; }, 4000);
      return;
    }
    forgetPhone.armed = false;
    go.disabled = true;
    post("/api/forget", {}).then(function () {
      state.csrf = "";
      showGone("This phone is forgotten", "It can no longer reach Forge. To use it again, pair it from Settings, Remote access, on the computer.", false);
    }).catch(function (error) { go.disabled = false; go.textContent = "Forget this phone"; onError(error); });
  }

  byId("pair-confirm").addEventListener("click", confirmPair);
  byId("forget").addEventListener("click", forgetPhone);
  byId("gone-retry").addEventListener("click", function () { start(); });
  byId("composer").addEventListener("submit", sendMessage);
  Array.prototype.forEach.call(byId("nav").querySelectorAll("button"), function (node) {
    node.addEventListener("click", function () { selectTab(node.getAttribute("data-tab")); });
  });

  if (pairCode) {
    showPair();
  } else if (window.location.pathname === "/pair") {
    showGone("This pairing link has no code", "On the computer, choose Show pairing code in Settings, Remote access, and scan the new code.", false);
  } else {
    start();
  }
})();
