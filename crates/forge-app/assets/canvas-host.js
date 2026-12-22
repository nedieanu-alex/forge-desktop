(() => {
  'use strict';
  const GAP = 56;
  const post = (message) => window.ipc.postMessage(JSON.stringify(message));
  const world = document.getElementById('world');
  const stage = document.getElementById('stage');
  const zoomLabel = document.getElementById('zoom');
  const boards = new Map();
  const M = window.ForgeViewMath;
  const view = { x: 40, y: 34, z: 1 };
  const ui = { tool: 'v', space: false, selected: null, editing: null, play: false, solo: null, marks: [], pins: [], touched: false, resume: null, note: null };

  const el = (tag, cls, text) => {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text !== undefined) node.textContent = text;
    return node;
  };

  const viewport = () => ({ w: world.clientWidth, h: world.clientHeight });
  const content = () => ({ w: stage.offsetWidth, h: stage.offsetHeight });
  let frameQueued = false;
  let zoomTimer = 0;
  function paint() {
    frameQueued = false;
    stage.style.transform = 'translate(' + view.x + 'px,' + view.y + 'px) scale(' + view.z + ')';
    stage.style.setProperty('--grow', M.counterScale(view.z));
    zoomLabel.textContent = Math.round(view.z * 100) + '%';
    placeNote();
  }
  function apply() {
    if (!frameQueued) { frameQueued = true; requestAnimationFrame(paint); }
  }
  function announceZoom() {
    clearTimeout(zoomTimer);
    zoomTimer = setTimeout(() => post({ msg: 'zoom', pct: Math.round(view.z * 100) }), 150);
  }
  function put(next, user) {
    const settled = M.clampView(next, content(), viewport());
    view.x = settled.x;
    view.y = settled.y;
    if (settled.z !== view.z) { view.z = settled.z; announceZoom(); }
    if (user) ui.touched = true;
    apply();
  }
  function setZoom(next, cx, cy) {
    const vp = viewport();
    put(M.zoomAt(view, next, cx === undefined ? vp.w / 2 : cx, cy === undefined ? vp.h / 2 : cy), true);
  }
  function fitAll() {
    ui.touched = true;
    put(M.fit(content(), viewport()), true);
  }
  function actualSize() { put(M.actualSize(view, content(), viewport()), true); }
  function relayout() {
    if (ui.play) return;
    if (ui.touched) put(view, false);
    else put(M.openView(content(), viewport()), false);
  }
  new ResizeObserver(relayout).observe(world);
  new ResizeObserver(relayout).observe(stage);

  function onWheel(event, ox, oy) {
    event.preventDefault();
    const vp = viewport();
    const scale = ox === undefined ? 1 : view.z;
    const px = event.clientX * scale + (ox || 0);
    const py = event.clientY * scale + (oy || 0);
    const dx = M.wheelPixels(event.deltaX, event.deltaMode, vp.h);
    const dy = M.wheelPixels(event.deltaY, event.deltaMode, vp.h);
    if (ui.play) return;
    if (event.ctrlKey) setZoom(view.z * M.zoomFactor(dy), px, py);
    else put(M.panByWheel(view, dx, dy, event.shiftKey), true);
  }
  world.addEventListener('wheel', (event) => onWheel(event), { passive: false });

  function panning() { return ui.tool === 'h' || ui.space; }
  function syncPan() { document.body.classList.toggle('pan', panning() && !ui.play); }
  let drag = null;
  function beginDrag(event) {
    drag = { button: event.button, x: event.screenX, y: event.screenY, vx: view.x, vy: view.y };
    document.body.classList.add('dragging');
  }
  function moveDrag(event) {
    if (!drag) return;
    if (event.buttons === 0) { endDrag(); return; }
    put({ x: drag.vx + event.screenX - drag.x, y: drag.vy + event.screenY - drag.y, z: view.z }, true);
  }
  function endDrag(event) {
    if (!drag || (event && event.button !== drag.button)) return;
    drag = null;
    document.body.classList.remove('dragging');
  }
  function onPress(event, inBoard) {
    if (ui.play || ui.editing) return;
    const bare = !inBoard && event.target.closest && !event.target.closest('.frame');
    const grab = event.button === 1 || event.button === 2 || (event.button === 0 && (panning() || bare));
    if (!grab) return;
    event.preventDefault();
    beginDrag(event);
  }
  function wireDrag(target, inBoard) {
    target.addEventListener('mousedown', (event) => onPress(event, inBoard));
    target.addEventListener('mousemove', moveDrag);
    target.addEventListener('mouseup', endDrag);
    target.addEventListener('contextmenu', (event) => event.preventDefault());
    target.addEventListener('auxclick', (event) => event.preventDefault());
  }
  wireDrag(world);
  window.addEventListener('mousemove', moveDrag);
  window.addEventListener('mouseup', endDrag);
  window.addEventListener('blur', () => endDrag());
  document.getElementById('fit').addEventListener('click', fitAll);
  document.getElementById('actual').addEventListener('click', actualSize);

  function setTool(tool) {
    if (tool === 'f' || tool === 'r') return;
    ui.tool = tool;
    document.querySelectorAll('#tools button').forEach((button) => button.classList.toggle('on', button.dataset.tool === tool));
    syncPan();
  }
  document.querySelectorAll('#tools button').forEach((button) => button.addEventListener('click', () => setTool(button.dataset.tool)));

  function nodeOf(board, fid) {
    const doc = board.iframe.contentDocument;
    return doc ? doc.querySelector('[data-fid="' + CSS.escape(fid) + '"]') : null;
  }
  function boxOf(board, node) {
    const frame = board.frame.getBoundingClientRect();
    const rect = node.getBoundingClientRect();
    return { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom, w: rect.width, h: rect.height, frame, z: view.z };
  }
  function outline(node, on) {
    if (!node) return;
    const grow = M.counterScale(view.z);
    const ink = getComputedStyle(document.documentElement).getPropertyValue('--accent').trim() || 'orange';
    node.style.outline = on ? 2 * grow + 'px solid ' + ink : '';
    node.style.outlineOffset = on ? 3 * grow + 'px' : '';
  }
  function select(boardId, fid, notify) {
    if (ui.selected) {
      const old = boards.get(ui.selected.board);
      if (old) outline(nodeOf(old, ui.selected.fid), false);
    }
    ui.selected = fid ? { board: boardId, fid } : null;
    const board = boards.get(boardId);
    const node = board && fid ? nodeOf(board, fid) : null;
    if (node) outline(node, true);
    if (node && !notify) revealNode(board, node);
    if (notify && fid) post({ msg: 'select', board: boardId, fid });
  }
  function revealNode(board, node) {
    const frame = board.frame.getBoundingClientRect();
    const rect = node.getBoundingClientRect();
    const z = view.z;
    const box = {
      left: frame.left + rect.left * z,
      top: frame.top + rect.top * z,
      right: frame.left + rect.right * z,
      bottom: frame.top + rect.bottom * z,
    };
    put(M.reveal(view, box, viewport()), true);
  }

  let hintTimer = 0;
  function hint(text) {
    const tip = document.getElementById('hint');
    tip.textContent = text;
    tip.classList.add('on');
    clearTimeout(hintTimer);
    hintTimer = setTimeout(() => tip.classList.remove('on'), 3200);
  }

  function textAt(doc, x, y) {
    const spot = doc.caretPositionFromPoint ? doc.caretPositionFromPoint(x, y) : null;
    if (spot) return spot.offsetNode;
    const range = doc.caretRangeFromPoint ? doc.caretRangeFromPoint(x, y) : null;
    return range ? range.startContainer : null;
  }

  function onText(doc, text, x, y) {
    const range = doc.createRange();
    range.selectNodeContents(text);
    return [...range.getClientRects()].some((r) => x >= r.left - 4 && x <= r.right + 4 && y >= r.top - 4 && y <= r.bottom + 4);
  }

  function editAt(board, node, x, y, add) {
    if (ui.editing) return;
    if (board.conflict) { hint('This board changed. Choose Keep mine or Use theirs first.'); return; }
    const doc = board.iframe.contentDocument;
    const text = textAt(doc, x, y);
    const near = text && text.nodeType === 3 && text.data.trim() && node.contains(text);
    if (near && (!add || !M.takesTextBlocks(node.localName) || onText(doc, text, x, y))) {
      const owner = text.parentElement.closest('[data-fid]');
      const fid = owner.getAttribute('data-fid');
      if (owner.childElementCount === 0) { startEdit(board, owner, fid); return; }
      if (text.parentElement === owner) { startRun(board, owner, fid, text); return; }
    }
    if (M.editStart(node.localName, node.childElementCount, node.textContent) === 'edit') {
      startEdit(board, node, node.getAttribute('data-fid'));
      return;
    }
    if (add) writeHere(board, node);
    else hint('Double-click a piece of text to change it.');
  }

  function runText(owner, run) {
    let at = 0;
    for (const child of owner.childNodes) {
      if (child.nodeType === 1) at += 1;
      else if (at === run && child.nodeType === 3 && child.data.trim()) return child;
    }
    return null;
  }

  function startRun(board, owner, fid, text, restored) {
    if (ui.editing) return;
    let run = 0;
    for (let back = text.previousSibling; back; back = back.previousSibling) if (back.nodeType === 1) run += 1;
    const doc = board.iframe.contentDocument;
    const box = doc.createElement('span');
    const key = fid + '#' + run;
    const lines = M.keepsLines(board.iframe.contentWindow.getComputedStyle(owner).whiteSpace);
    const shown = lines ? text.data : M.oneLine(text.data);
    const saved = board.unsaved.has(key) ? board.unsaved.get(key) : shown;
    const piece = pieceOf(run, saved);
    box.textContent = typeof restored === 'string' ? restored : shown;
    if (!lines) box.style.whiteSpace = 'pre-wrap';
    text.replaceWith(box);
    ui.editing = { board: board.id, fid, run };
    post({ msg: 'draft', board: board.id, fid, rev: board.shown });
    const typing = tellTyping(board, box, fid, piece);
    if (typeof restored === 'string') typing.now();
    typeInto(board, box, true, (commit) => {
      typing.stop();
      const now = commit ? M.tidyText(box.textContent, saved) : saved;
      box.replaceWith(doc.createTextNode(now));
      if (now !== saved) {
        board.unsaved.set(key, saved);
        post({ msg: 'commit', board: board.id, fid, text: now, rev: board.shown, piece });
        return true;
      }
      board.unsaved.delete(key);
      post({ msg: 'cancel', board: board.id });
      return false;
    });
  }

  function pieceOf(run, was) {
    return { run, was: was.length <= 2000 ? was : undefined };
  }

  function sameWords(a, b) {
    return M.oneLine(a).trim() === M.oneLine(b).trim();
  }

  function typeInto(board, node, wordsOnly, done) {
    const doc = board.iframe.contentDocument;
    node.contentEditable = 'plaintext-only';
    node.focus();
    const selectAll = () => {
      const range = doc.createRange();
      const only = node.childNodes.length === 1 ? node.firstChild : null;
      if (wordsOnly && only && only.nodeType === 3) {
        const words = M.wordsIn(only.data);
        range.setStart(only, words.from);
        range.setEnd(only, words.to);
      } else {
        range.selectNodeContents(node);
      }
      const selection = board.iframe.contentWindow.getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
    };
    selectAll();
    const finish = (commit) => {
      if (!ui.editing) return;
      ui.editing = null;
      node.removeEventListener('blur', onBlur);
      node.removeEventListener('keydown', onKey);
      node.contentEditable = 'false';
      const sent = done(commit);
      if (!board.held) return;
      board.held = false;
      if (sent) { board.pending.remove(); board.pending = null; } else showPending(board);
    };
    const onBlur = () => finish(true);
    const onKey = (event) => {
      if (event.key === 'Enter' && !event.shiftKey) { event.preventDefault(); finish(true); }
      else if (event.key === 'Escape') { event.preventDefault(); finish(false); }
      else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'a') { event.preventDefault(); selectAll(); }
    };
    node.addEventListener('blur', onBlur);
    node.addEventListener('keydown', onKey);
  }

  function startEdit(board, node, fid, restored) {
    if (ui.editing) return;
    const start = M.editStart(node.localName, node.childElementCount, node.textContent, restored);
    if (start !== 'edit') {
      if (start) post({ msg: start, board: board.id });
      return;
    }
    const before = board.unsaved.has(fid) ? board.unsaved.get(fid) : node.textContent;
    ui.editing = { board: board.id, fid, before };
    if (typeof restored === 'string') node.textContent = restored;
    post({ msg: 'draft', board: board.id, fid, rev: board.shown });
    const typing = tellTyping(board, node, fid);
    if (typeof restored === 'string') typing.now();
    typeInto(board, node, false, (commit) => {
      if (!commit) node.textContent = before;
      const text = M.tidyText(node.textContent, before);
      const same = text === before;
      typing.stop();
      if (commit && (!same || board.unsaved.has(fid))) {
        board.unsaved.set(fid, before);
        post({ msg: 'commit', board: board.id, fid, text, rev: board.shown });
        return true;
      }
      board.unsaved.delete(fid);
      post({ msg: 'cancel', board: board.id });
      return false;
    });
  }

  function tellTyping(board, node, fid, piece) {
    let wait = 0;
    const now = () => {
      const text = node.textContent;
      if (text.length <= 2000) post({ msg: 'typing', board: board.id, fid, text, piece });
    };
    const later = () => { clearTimeout(wait); wait = setTimeout(now, 150); };
    node.addEventListener('input', later);
    return { now, stop: () => { clearTimeout(wait); node.removeEventListener('input', later); } };
  }

  function writeHere(board, node) {
    const now = performance.now();
    if (ui.editing || board.pending || now - (board.wroteAt || -5000) < 1500) return;
    board.wroteAt = now;
    let into = node;
    while (into && !M.takesTextBlocks(into.localName)) into = into.parentElement.closest('[data-fid]');
    const at = into ? into.getAttribute('data-fid') : null;
    post({ msg: 'write', board: board.id, at: at || undefined, rev: board.shown, first: isEmpty(board.iframe.contentDocument) });
  }

  function openNote(board, node, x, y, lost) {
    closeNote(true);
    const fid = node ? node.getAttribute('data-fid') : null;
    const asked = lost ? lost.fid : fid;
    const root = el('div', 'note');
    const about = ui.pins.filter((pin) => pin.board === board.id && (pin.fid || null) === (asked || null));
    about.forEach((pin) => {
      const row = el('div', 'said');
      row.append(el('p', 'who', pin.by), el('p', '', pin.text));
      const done = el('button', '', 'Resolve');
      done.addEventListener('click', () => { closeNote(true); post({ msg: 'resolve', comment: pin.id }); });
      row.append(done);
      root.append(row);
    });
    const input = el('textarea');
    input.rows = 3;
    input.maxLength = 2000;
    input.placeholder = about.length ? 'Add another comment' : 'Write a comment';
    input.value = ui.unsent || '';
    ui.unsent = '';
    const send = el('button', 'send', 'Comment');
    const commit = () => {
      const text = input.value.trim();
      if (!text) { input.focus(); return; }
      closeNote();
      post({ msg: 'note', text: '' });
      post({ msg: 'comment_add', board: board.id, fid: fid || undefined, text });
    };
    send.addEventListener('click', commit);
    input.addEventListener('keydown', (event) => {
      if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) { event.preventDefault(); commit(); }
      else if (event.key === 'Escape') { event.preventDefault(); dropNote(); }
    });
    input.addEventListener('input', () => post({ msg: 'note', text: input.value }));
    root.addEventListener('mousedown', (event) => event.stopPropagation());
    root.addEventListener('wheel', (event) => event.stopPropagation());
    root.append(input, send);
    world.append(root);
    ui.note = { root, input, board: board.id, fid, x, y };
    if (node) select(board.id, fid, true);
    placeNote();
    input.focus();
  }

  function placeNote() {
    const note = ui.note;
    const board = note ? boards.get(note.board) : null;
    if (!board) { closeNote(true); return; }
    const frame = board.frame.getBoundingClientRect();
    const node = note.fid ? nodeOf(board, note.fid) : null;
    const rect = node ? node.getBoundingClientRect() : { left: note.x, right: note.x, top: note.y };
    const box = {
      left: frame.left + rect.left * view.z,
      right: frame.left + rect.right * view.z,
      top: frame.top + rect.top * view.z,
    };
    const spot = M.noteSpot(box, { w: note.root.offsetWidth, h: note.root.offsetHeight }, viewport(), 12);
    note.root.style.left = spot.x + 'px';
    note.root.style.top = spot.y + 'px';
  }

  function closeNote(keep) {
    if (!ui.note) return;
    if (keep) ui.unsent = ui.note.input.value;
    ui.note.root.remove();
    ui.note = null;
  }

  function dropNote() {
    closeNote();
    post({ msg: 'note', text: '' });
  }

  function resumeEdit(board, last) {
    const want = ui.resume;
    if (!want || ui.editing) return;
    const target = board || boards.get(want.board);
    if (!target || target.id !== want.board || target.pending) return;
    const node = nodeOf(target, want.fid);
    if (!node) {
      if (last) { ui.resume = null; post({ msg: 'gone', board: target.id }); }
      return;
    }
    ui.resume = null;
    if (!want.piece) { startEdit(target, node, want.fid, want.text); return; }
    const text = runText(node, want.piece.run);
    const was = want.piece.was;
    if (text && (typeof was !== 'string' || sameWords(text.data, was))) startRun(target, node, want.fid, text, want.text);
    else post({ msg: text && sameWords(text.data, want.text) ? 'cancel' : 'gone', board: target.id });
  }

  function hostKey(event) {
    if (ui.editing) return;
    const key = event.key.toLowerCase();
    if (ui.note) {
      if (key === 'escape') dropNote();
      return;
    }
    if (ui.play) {
      if (key === 'escape') exitPlay(true);
      return;
    }
    if (event.ctrlKey && key === 'z') { event.preventDefault(); post({ msg: 'undo' }); return; }
    if (event.ctrlKey && key === '0') { event.preventDefault(); fitAll(); return; }
    if (event.ctrlKey && key === '1') { event.preventDefault(); actualSize(); return; }
    if (event.ctrlKey && (key === '=' || key === '+')) { event.preventDefault(); setZoom(view.z * 1.25); return; }
    if (event.ctrlKey && key === '-') { event.preventDefault(); setZoom(view.z / 1.25); return; }
    if (key === ' ') { ui.space = true; syncPan(); event.preventDefault(); return; }
    if ((key === 'delete' || key === 'backspace') && ui.selected) {
      event.preventDefault();
      const board = boards.get(ui.selected.board);
      if (board) post({ msg: 'delete', board: board.id, fids: [ui.selected.fid], rev: board.shown });
      return;
    }
    if (key === 'escape') { select(null, null, false); return; }
    if (!event.ctrlKey && !event.altKey && 'vtch'.includes(key) && key.length === 1) setTool(key);
  }
  function hostKeyUp(event) {
    if (event.key === ' ') { ui.space = false; syncPan(); }
  }
  document.addEventListener('keydown', hostKey);
  document.addEventListener('keyup', hostKeyUp);

  function fit(board) {
    const doc = board.iframe.contentDocument;
    if (!doc || !doc.body) return;
    const height = Math.max(doc.documentElement.offsetHeight, doc.body.offsetHeight, 200);
    board.iframe.style.height = height + 'px';
    board.shield.style.height = height + 'px';
  }
  function hookDocument(board) {
    const doc = board.iframe.contentDocument;
    if (!doc) return;
    fit(board);
    wireDrag(doc, true);
    doc.addEventListener('click', (event) => {
      if (panning()) return;
      const node = event.target.closest ? event.target.closest('[data-fid]') : null;
      if (ui.play) {
        const link = event.target.closest ? event.target.closest('[data-goto]') : null;
        if (link) { event.preventDefault(); soloBoard(link.getAttribute('data-goto')); }
        return;
      }
      event.preventDefault();
      const fid = node ? node.getAttribute('data-fid') : null;
      if (ui.tool === 'c') { openNote(board, node, event.clientX, event.clientY); return; }
      closeNote(true);
      if (ui.tool === 't' && !node) { writeHere(board, null); return; }
      if (!fid) { select(null, null, false); return; }
      select(board.id, fid, true);
      if (ui.tool === 't') editAt(board, node, event.clientX, event.clientY, true);
    });
    doc.addEventListener('dblclick', (event) => {
      if (ui.play || panning()) return;
      const node = event.target.closest ? event.target.closest('[data-fid]') : null;
      if (ui.tool === 'c') return;
      if (isEmpty(doc)) writeHere(board, node);
      else if (node) editAt(board, node, event.clientX, event.clientY);
    });
    doc.addEventListener('wheel', (event) => {
      const frame = board.frame.getBoundingClientRect();
      onWheel(event, frame.left, frame.top);
    }, { passive: false });
    doc.addEventListener('keydown', hostKey);
    doc.addEventListener('keyup', hostKeyUp);
    if (ui.selected && ui.selected.board === board.id) outline(nodeOf(board, ui.selected.fid), true);
    drawOverlays(board);
  }

  function isEmpty(doc) {
    return !!(doc && doc.body) && !doc.body.innerText.trim() && !doc.body.querySelector('img,svg,video,picture,[style*="background"]');
  }

  function drawOverlays(board) {
    board.overlay.replaceChildren();
    const doc = board.iframe.contentDocument;
    if (isEmpty(doc)) {
      const empty = el('div', 'empty');
      empty.append(el('b', '', 'This page is empty'), el('span', '', 'Double-click to write on it, or ask an agent in the Agent tab.'));
      board.overlay.appendChild(empty);
    }
    let loose = 0;
    ui.pins.filter((pin) => pin.board === board.id).forEach((pin) => {
      const node = pin.fid ? nodeOf(board, pin.fid) : null;
      const pinEl = el('div', 'pin', pin.label);
      const x = node ? node.getBoundingClientRect().right : 24 + 28 * loose;
      const y = node ? node.getBoundingClientRect().top : 24;
      if (!node) loose += 1;
      pinEl.style.left = x + 'px';
      pinEl.style.top = y + 'px';
      pinEl.addEventListener('click', () => openNote(board, node, x, y, node ? null : pin));
      board.overlay.appendChild(pinEl);
    });
    ui.marks.filter((mark) => mark.board === board.id).forEach((mark) => {
      const node = nodeOf(board, mark.fid);
      if (!node) return;
      const rect = node.getBoundingClientRect();
      const tag = el('div', 'tag', mark.label);
      tag.style.pointerEvents = 'none';
      tag.style.left = rect.left + 'px';
      tag.style.top = Math.max(0, rect.top - 22) + 'px';
      board.overlay.appendChild(tag);
    });
  }

  function makeBoard(spec) {
    const root = el('div', 'board');
    const head = el('div', 'head');
    const title = el('span');
    const presence = el('span', 'presence');
    presence.style.display = 'none';
    head.append(title, presence);
    const frame = el('div', 'frame');
    const iframe = document.createElement('iframe');
    iframe.setAttribute('sandbox', 'allow-same-origin');
    const shield = el('div', 'shield');
    const overlay = el('div');
    overlay.style.cssText = 'position:absolute;inset:0;pointer-events:none';
    overlay.addEventListener('pointerdown', (event) => event.stopPropagation());
    frame.append(iframe, shield, overlay);
    root.append(head, frame);
    return { id: spec.id, rev: 0, shown: 0, held: false, unsaved: new Map(), root, head, title, presence, frame, iframe, shield, overlay, pending: null };
  }
  function loadBoard(board, rev) {
    board.rev = rev;
    if (board.pending) board.pending.remove();
    const next = document.createElement('iframe');
    next.setAttribute('sandbox', 'allow-same-origin');
    next.style.cssText = 'position:absolute;left:0;top:0;visibility:hidden;width:' + board.iframe.style.width + ';height:' + board.iframe.style.height;
    board.pending = next;
    next.addEventListener('load', () => {
      if (board.pending !== next) return;
      const doc = next.contentDocument;
      if (!doc || doc.URL === 'about:blank') return;
      if (ui.editing && ui.editing.board === board.id) { board.held = true; board.unsaved.clear(); return; }
      showPending(board);
    });
    board.held = false;
    board.frame.insertBefore(next, board.shield);
    next.src = '/boards/' + encodeURIComponent(board.id) + '.html?r=' + rev;
  }

  function showPending(board) {
    const next = board.pending;
    const old = board.iframe;
    board.pending = null;
    board.shown = board.rev;
    board.unsaved.clear();
    next.style.cssText = 'width:' + old.style.width + ';height:' + old.style.height;
    old.remove();
    board.iframe = next;
    hookDocument(board);
    resumeEdit(board, true);
  }

  function load(specs) {
    const keep = new Set(specs.map((spec) => spec.id));
    for (const [id, board] of boards) if (!keep.has(id)) {
      if (ui.editing && ui.editing.board === id) { ui.editing = null; post({ msg: 'cancel', board: id }); }
      board.root.remove();
      boards.delete(id);
    }
    specs.forEach((spec) => {
      let board = boards.get(spec.id);
      const fresh = !board;
      if (!board) { board = makeBoard(spec); boards.set(spec.id, board); }
      board.title.textContent = spec.title + ' · ' + spec.width;
      board.iframe.style.width = spec.width + 'px';
      board.frame.style.width = spec.width + 'px';
      board.iframe.style.height = board.iframe.style.height || '900px';
      stage.appendChild(board.root);
      if (fresh || board.rev !== spec.rev) loadBoard(board, spec.rev);
    });
    if (ui.play) soloBoard(ui.solo || specs[0] && specs[0].id);
  }

  function soloBoard(id) {
    ui.solo = id;
    boards.forEach((board, key) => { board.root.style.display = !id || key === id ? '' : 'none'; });
    const board = boards.get(id);
    if (ui.play && board) {
      const width = parseFloat(board.frame.style.width) || 1;
      const height = board.iframe.clientHeight || 1;
      const z = Math.min(world.clientWidth / width, world.clientHeight / height, 1);
      view.z = z;
      view.x = (world.clientWidth - width * z) / 2;
      view.y = (world.clientHeight - height * z) / 2;
      apply();
    }
  }
  function enterPlay() {
    if (ui.play) return;
    ui.saved = { x: view.x, y: view.y, z: view.z };
    ui.play = true;
    document.body.classList.add('play');
    syncPan();
    soloBoard(ui.solo || (boards.keys().next().value));
  }
  function exitPlay(notify) {
    const was = ui.play;
    ui.play = false;
    document.body.classList.remove('play');
    soloBoard(null);
    if (was && ui.saved) {
      view.x = ui.saved.x;
      view.y = ui.saved.y;
      view.z = ui.saved.z;
      ui.saved = null;
      relayout();
    }
    if (notify) post({ msg: 'play', on: false });
  }
  document.getElementById('exit').addEventListener('click', () => exitPlay(true));

  const commands = {
    load: (cmd) => load(cmd.boards),
    reload: (cmd) => {
      const board = boards.get(cmd.board);
      if (board) loadBoard(board, cmd.rev);
    },
    mark: (cmd) => {
      ui.marks = ui.marks.filter((mark) => !(mark.board === cmd.board && mark.fid === cmd.fid));
      if (cmd.label) ui.marks.push({ board: cmd.board, fid: cmd.fid, label: cmd.label });
      const board = boards.get(cmd.board);
      if (board) drawOverlays(board);
    },
    pins: (cmd) => {
      ui.pins = cmd.pins;
      boards.forEach(drawOverlays);
    },
    presence: (cmd) => {
      const board = boards.get(cmd.board);
      if (!board) return;
      board.presence.style.display = cmd.label ? '' : 'none';
      board.presence.textContent = cmd.label || '';
      board.root.classList.toggle('agent', !!cmd.label);
    },
    conflict: (cmd) => {
      const board = boards.get(cmd.board);
      if (!board) return;
      board.conflict = !!cmd.on;
      board.root.classList.toggle('conflict', board.conflict);
    },
    select: (cmd) => select(cmd.board, cmd.fid, false),
    edit: (cmd) => { ui.resume = { board: cmd.board, fid: cmd.fid, text: cmd.text, piece: cmd.piece }; resumeEdit(null, false); },
    zoom: (cmd) => setZoom(cmd.pct / 100),
    play: (cmd) => (cmd.on ? enterPlay() : exitPlay(false)),
    solo: (cmd) => soloBoard(cmd.board),
    restore: () => soloBoard(null),
    theme: (cmd) => cmd.vars.forEach(([name, value]) => document.documentElement.style.setProperty(name, value)),
  };
  window.forgeHost = {
    cmd: (cmd) => {
      const run = commands[cmd.cmd];
      if (run) run(cmd);
    },
  };
  apply();
  post({ msg: 'ready' });
})();
