(function (root) {
  'use strict';
  const ZOOM_MIN = 0.1;
  const ZOOM_MAX = 4;
  const KEEP = 96;
  const PAD = 48;
  const OPEN_MIN_ZOOM = 0.25;

  const clamp = (value, low, high) => Math.min(high, Math.max(low, value));
  const clampZoom = (z) => clamp(Number.isFinite(z) ? z : 1, ZOOM_MIN, ZOOM_MAX);

  function clampView(view, content, vp) {
    const z = clampZoom(view.z);
    const cw = content.w * z;
    const ch = content.h * z;
    const keepX = Math.min(KEEP, cw, vp.w);
    const keepY = Math.min(KEEP, ch, vp.h);
    return {
      x: clamp(view.x, keepX - cw, vp.w - keepX),
      y: clamp(view.y, keepY - ch, vp.h - keepY),
      z,
    };
  }

  function zoomAt(view, next, px, py) {
    const z = clampZoom(next);
    const k = z / view.z;
    return { x: px - (px - view.x) * k, y: py - (py - view.y) * k, z };
  }

  function fit(content, vp, floor) {
    if (!(content.w > 0 && content.h > 0 && vp.w > 0 && vp.h > 0)) return { x: PAD, y: PAD, z: 1 };
    const wanted = Math.min((vp.w - 2 * PAD) / content.w, (vp.h - 2 * PAD) / content.h, 1);
    const z = clampZoom(Math.max(wanted, floor || ZOOM_MIN));
    const x = (vp.w - content.w * z) / 2;
    const y = content.h * z > vp.h - 2 * PAD ? PAD : (vp.h - content.h * z) / 2;
    return { x, y, z };
  }

  function openView(content, vp) {
    return fit(content, vp, OPEN_MIN_ZOOM);
  }

  function actualSize(view, content, vp) {
    return clampView(zoomAt(view, 1, vp.w / 2, vp.h / 2), content, vp);
  }

  function wheelPixels(delta, mode, page) {
    return delta * (mode === 1 ? 16 : mode === 2 ? page : 1);
  }

  function zoomFactor(deltaY) {
    return clamp(Math.exp(-deltaY * 0.0015), 0.5, 2);
  }

  function panByWheel(view, dx, dy, shift) {
    const horizontal = shift && dx === 0;
    return {
      x: view.x - (horizontal ? dy : dx),
      y: horizontal ? view.y : view.y - dy,
      z: view.z,
    };
  }

  function reveal(view, box, vp) {
    const margin = 24;
    let dx = 0;
    let dy = 0;
    if (box.left < margin) dx = margin - box.left;
    else if (box.right > vp.w - margin) dx = vp.w - margin - box.right;
    if (box.top < margin) dy = margin - box.top;
    else if (box.bottom > vp.h - margin) dy = vp.h - margin - box.bottom;
    if (box.right - box.left > vp.w - 2 * margin) dx = margin - box.left;
    if (box.bottom - box.top > vp.h - 2 * margin) dy = margin - box.top;
    return { x: view.x + dx, y: view.y + dy, z: view.z };
  }

  const NO_TEXT = ['area', 'base', 'br', 'col', 'embed', 'hr', 'img', 'input', 'link', 'meta', 'source', 'track', 'wbr', 'script', 'style', 'textarea', 'title'];

  function holdsOnlyText(tag, children) {
    return children === 0 && !NO_TEXT.includes(tag.toLowerCase());
  }

  function editStart(tag, children, now, restored) {
    if (typeof restored === 'string' && restored === now) return 'cancel';
    if (holdsOnlyText(tag, children)) return 'edit';
    return typeof restored === 'string' ? 'gone' : null;
  }

  function tidyText(text, before) {
    return before.includes('\u00a0') ? text : text.replace(/\u00a0/g, ' ');
  }

  function oneLine(text) {
    return text.replace(/[ \t\r\n\f]+/g, ' ');
  }

  const LINES_KEPT = ['pre', 'pre-wrap', 'pre-line', 'break-spaces'];

  function keepsLines(whiteSpace) {
    return LINES_KEPT.includes(whiteSpace);
  }

  function wordsIn(text) {
    const from = text.length - text.trimStart().length;
    return { from, to: Math.max(from, text.trimEnd().length) };
  }

  const TAKES_TEXT_BLOCKS = ['main', 'section', 'article', 'div', 'header', 'footer', 'aside', 'nav', 'body', 'form', 'figure', 'td', 'blockquote'];

  function takesTextBlocks(tag) {
    return TAKES_TEXT_BLOCKS.includes(tag.toLowerCase());
  }

  function noteSpot(box, size, vp, margin) {
    const right = box.right + margin;
    const x = right + size.w <= vp.w - margin ? right : box.left - margin - size.w;
    return {
      x: clamp(x, margin, Math.max(margin, vp.w - margin - size.w)),
      y: clamp(box.top, margin, Math.max(margin, vp.h - margin - size.h)),
    };
  }

  function counterScale(z) {
    return clamp(1 / z, 1, 4);
  }

  const api = {
    ZOOM_MIN, ZOOM_MAX, KEEP, PAD, OPEN_MIN_ZOOM,
    clamp, clampZoom, clampView, zoomAt, fit, openView, actualSize,
    wheelPixels, zoomFactor, panByWheel, reveal, holdsOnlyText, editStart, tidyText, oneLine, keepsLines, wordsIn, takesTextBlocks, noteSpot, counterScale,
  };
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.ForgeViewMath = api;
})(typeof globalThis !== 'undefined' ? globalThis : this);
