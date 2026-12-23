const $ = (s) => document.querySelector(s);

function h(tag, attrs, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v == null || v === false) continue;
    if (k === 'class') e.className = v;
    else if (k === 'text') e.textContent = v;
    else if (k === 'html') e.innerHTML = v;
    else if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
    else if (v === true) e.setAttribute(k, '');
    else e.setAttribute(k, v);
  }
  for (const c of kids.flat()) {
    if (c == null || c === false) continue;
    e.append(c.nodeType ? c : document.createTextNode(c));
  }
  return e;
}

const state = {
  files: [],
  path: null,
  seq: null,
  follow: true,
  focus: false,
  commentsPreference: null,
  baseOverride: null,
  revs: [],
  file: null,
  threads: [],
  details: new Map(),
  view: 'rendered',
  filter: 'open',
  sel: null,
  selAnchor: null,
  activeThread: null,
  quoteOpen: new Set(),
  drafts: {},
  diff: null,
  diffExpanded: new Set(),
  collapsedDirs: new Set(),
  wsOpen: false,
};

async function api(path, opts) {
  const res = await fetch(path, opts && opts.body !== undefined
    ? { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(opts.body) }
    : undefined);
  let data = null;
  try { data = await res.json(); } catch { /* empty body */ }
  if (!res.ok) throw new Error((data && data.error) || `HTTP ${res.status}`);
  return data;
}
const qs = (o) => new URLSearchParams(Object.entries(o).filter(([, v]) => v != null)).toString();

function ago(ms) {
  const s = Math.max(0, (Date.now() - ms) / 1000);
  if (s < 45) return 'just now';
  const m = s / 60;
  if (m < 60) return `${Math.round(m)}m ago`;
  const hr = m / 60;
  if (hr < 24) return `${Math.round(hr)}h ago`;
  const d = hr / 24;
  if (d < 30) return `${Math.round(d)}d ago`;
  return new Date(ms).toLocaleDateString();
}

let toastTimer;
function toast(msg) {
  const t = $('#toast');
  t.textContent = msg;
  t.hidden = false;
  requestAnimationFrame(() => t.classList.add('show'));
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => {
    t.classList.remove('show');
    setTimeout(() => { t.hidden = true; }, 300);
  }, 2400);
}
const fail = (e) => toast(e.message || String(e));

function wordOps(a, b) {
  const ta = a.split(/(\s+)/).filter(Boolean);
  const tb = b.split(/(\s+)/).filter(Boolean);
  const n = ta.length, m = tb.length;
  if (n * m > 400000) return [{ op: 'del', text: a }, { op: 'ins', text: b }];
  const w = m + 1;
  const dp = new Uint16Array((n + 1) * w);
  for (let i = n - 1; i >= 0; i--) {
    for (let j = m - 1; j >= 0; j--) {
      dp[i * w + j] = ta[i] === tb[j] ? dp[(i + 1) * w + j + 1] + 1 : Math.max(dp[(i + 1) * w + j], dp[i * w + j + 1]);
    }
  }
  const ops = [];
  const push = (op, text) => {
    const last = ops[ops.length - 1];
    if (last && last.op === op) last.text += text;
    else ops.push({ op, text });
  };
  let i = 0, j = 0;
  while (i < n && j < m) {
    if (ta[i] === tb[j]) { push('eq', ta[i]); i++; j++; }
    else if (dp[(i + 1) * w + j] >= dp[i * w + j + 1]) push('del', ta[i++]);
    else push('ins', tb[j++]);
  }
  while (i < n) push('del', ta[i++]);
  while (j < m) push('ins', tb[j++]);
  return ops;
}

function opsToNodes(ops, side) {
  const out = [];
  for (const o of ops) {
    if (o.op === 'eq') out.push(o.text);
    else if (o.op === 'del' && side !== 'new') out.push(h('del', { class: 'wd', text: o.text }));
    else if (o.op === 'ins' && side !== 'old') out.push(h('ins', { class: 'wd', text: o.text }));
  }
  return out;
}

function latestSeq() { return state.revs.length ? state.revs[state.revs.length - 1].seq : 1; }
function fileInfo(path) { return state.files.find((f) => f.path === path); }
const isReplied = t => t.status === 'open' && t.last_author?.startsWith('agent:');
const isAwaiting = (t) => t.status === 'open' && t.last_author === 'user';

function threadBlocks(t) {
  if (t.status === 'outdated' || t.anchor.state === 'lost') return null;
  if (state.seq === t.anchor.seq) return [t.anchor.start_block, t.anchor.end_block];
  if (state.seq === t.created_seq) return [t.start_block, t.end_block];
  return null;
}

function writeHash() {
  if (!state.path) return;
  const next = '#' + qs({ path: state.path, seq: state.seq, view: state.view === 'diff' ? 'diff' : null });
  if (location.hash !== next) history.replaceState(null, '', next);
}

function readHash() {
  const p = new URLSearchParams(location.hash.slice(1));
  return { path: p.get('path'), seq: p.get('seq') ? Number(p.get('seq')) : null, view: p.get('view') };
}

/* ---------- sidebar ---------- */

function buildTree(files) {
  const root = { dirs: new Map(), files: [] };
  for (const f of files) {
    const parts = f.path.split('/');
    let node = root;
    for (const p of parts.slice(0, -1)) {
      if (!node.dirs.has(p)) node.dirs.set(p, { dirs: new Map(), files: [] });
      node = node.dirs.get(p);
    }
    node.files.push({ name: parts[parts.length - 1], f });
  }
  return root;
}

function renderTree() {
  const tree = $('#tree');
  tree.replaceChildren();
  if (!state.files.length) {
    tree.append(h('div', { class: 'empty', text: 'No markdown files yet.' }));
    return;
  }
  const draw = (node, prefix) => {
    const frag = document.createDocumentFragment();
    for (const [name, sub] of [...node.dirs].sort((a, b) => a[0].localeCompare(b[0]))) {
      const key = prefix + name;
      const closed = !query && state.collapsedDirs.has(key);
      const kids = h('div', { class: 'tree-children' }, draw(sub, key + '/'));
      const dir = h('div', { class: 'tree-dir' + (closed ? ' closed' : '') },
        h('button', {
          class: 'tree-name', 'aria-expanded': String(!closed), onclick: () => {
            if (state.collapsedDirs.has(key)) state.collapsedDirs.delete(key); else state.collapsedDirs.add(key);
            renderTree();
          },
        }, icon(closed ? 'right' : 'down'), icon('folder'), h('span', { class: 'fname', text: name })), kids);
      frag.append(dir);
    }
    for (const { name, f } of node.files.sort((a, b) => a.name.localeCompare(b.name))) {
      const changed = f.reviewed_seq == null || f.latest_seq > f.reviewed_seq;
      frag.append(h('button', {
        class: 'tree-file' + (f.path === state.path ? ' on' : '') + (f.deleted ? ' deleted' : ''),
        title: f.path, 'aria-current': f.path === state.path ? 'page' : null,
        onclick: () => { if (narrow.matches) showSidebar(false); if (state.path !== f.path) openFile(f.path); },
      },
      icon('file'), h('span', { class: 'fname', text: name }),
      f.open_threads ? h('span', { class: 'pill', title: f.awaiting_agent + ' awaiting agent' }, icon('comment'), f.open_threads) : null,
      changed && f.latest_seq > 1 ? h('span', { class: 'dot', title: 'Changed since reviewed' }) : null));
    }
    return frag;
  };
  const query = $('#file-search').value.toLowerCase();
  const files = state.files.filter(f => f.path.toLowerCase().includes(query));
  tree.append(files.length ? draw(buildTree(files), '') : h('div', { class: 'empty', text: 'No matching files' }));
}

/* ---------- reader ---------- */

const icons = {
  expand: 'M4 9V4h5M15 4h5v5M20 15v5h-5M9 20H4v-5',
  shrink: 'M9 4v5H4M20 9h-5V4M15 20v-5h5M4 15h5v5',
  history: 'M3 11a9 9 0 1 1 2 7M3 5v6h6M12 7v6l3 2',
  clock: 'M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M12 7v5l3 2',
  folder: 'M3 5h7l2 2h9v12H3z',
  agent: 'M11 4Q11 12 3 13Q11 14 11 22Q12 14 20 13Q12 12 11 4ZM19 2v5M16.5 4.5h5',
  person: 'M16 8a4 4 0 1 1-8 0 4 4 0 0 1 8 0M4 21a8 7 0 0 1 16 0',
  panel: 'M4 4h16a1 1 0 0 1 1 1v14a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1M9 4v16',
  search: 'M18 10.5a7.5 7.5 0 1 1-15 0 7.5 7.5 0 1 1 15 0M16 16l5 5',
  keyboard: 'M2 5h20v14H2zM6 9h.1M10 9h.1M14 9h.1M18 9h.1M6 12h.1M10 12h.1M14 12h.1M18 12h.1M8 15h8',
  check: 'M4 12l5 5L20 6', close: 'M6 6l12 12M6 18L18 6',
  left: 'M15 6l-6 6 6 6', right: 'M9 6l6 6-6 6', up: 'M6 15l6-6 6 6', down: 'M6 9l6 6 6-6',
  comment: 'M21 14a4 4 0 0 1-4 4H9l-6 4V7a4 4 0 0 1 4-4h10a4 4 0 0 1 4 4z',
  file: 'M5 3h9l5 5v13H5zM14 3v6h5M9 13h6M9 17h4',
  diff: 'M3 4h18v16H3zM12 4v16M6 12h3M15 12h3M16.5 10.5v3',
};

function icon(name) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('aria-hidden', 'true');
  svg.innerHTML = '<path d="' + icons[name] + '"/>';
  return svg;
}

const narrow = matchMedia('(max-width: 1170px)');
const doc = $('#doc');
const panel = $('#threads-panel');
const sidebar = $('#sidebar');
const positions = new Map();
let blocks = [];
let headings = [];
let changes = [];
let currentChange = -1;

let focusPosition;
function setFocus(on) {
  if (state.focus === on || (on && (!state.file || state.view !== 'rendered'))) return;
  // A wider reader can clamp scrollTop near the end of a document.
  const anchor = !on && doc.scrollTop === focusPosition.top ? focusPosition.anchor : captureScroll();
  hidePopover();
  for (const menu of document.querySelectorAll('#topbar details')) menu.open = false;
  state.focus = on;
  $('#app').classList.toggle('focused', on);
  restoreScroll(anchor);
  focusPosition = on ? { anchor, top: doc.scrollTop } : null;
  updatePosition();
  (on ? doc : $('#focus')).focus({ preventScroll: true });
}

function showSidebar(open) {
  const anchor = captureScroll();
  sidebar.hidden = !open;
  $('#show-sidebar').hidden = open && !narrow.matches;
  restoreScroll(anchor);
}

function showComments(open, remember = true) {
  if (remember) state.commentsPreference = open;
  if (open === !panel.hidden) return;
  const anchor = captureScroll();
  panel.hidden = !open;
  $('#comments').setAttribute('aria-expanded', String(open));
  if (open) renderThreads();
  else {
    state.activeThread = null;
    setSel(null);
  }
  restoreScroll(anchor);
}

function updateTopbar() {
  const f = state.file;
  const latest = latestSeq();
  const name = state.path?.split('/').pop() || 'Galley';
  document.title = state.path ? name + ' · Galley' : name;
  $('#folder').textContent = state.path?.slice(0, -name.length).replaceAll('/', '  /  ') || '';
  $('#filename').textContent = name;
  $('#focus').disabled = !f || state.view === 'diff';
  $('#comments').disabled = !f;
  $('#latest').hidden = !f || f.seq >= latest;
  $('#latest').textContent = 'View latest revision (' + latest + ')';
  $('#filepath').title = state.path || '';
  $('#history').hidden = !f;
  $('#rev-slider').max = latest;
  $('#rev-slider').value = f?.seq || latest;
  $('#rev-slider').disabled = latest <= 1;
  $('#rev-prev').disabled = !f || f.seq <= 1;
  $('#rev-next').disabled = !f || f.seq >= latest;
  $('#rev-label').textContent = f ? 'Rev ' + f.seq : '';
  $('#rev-info').textContent = f ? 'Revision ' + f.seq + ' of ' + latest + ' · ' + ago(f.created_at) : '';
  const diff = state.view === 'diff';
  $('#view-diff').setAttribute('aria-pressed', String(diff));
  $('#view-diff').disabled = !diff && f?.base_seq == null;
  $('#view-diff span').textContent = diff ? 'Read' : 'Diff';
  $('#view-diff').setAttribute('aria-label', diff ? 'Read document' : 'Source diff');
  const fi = fileInfo(state.path);
  $('#count').hidden = !fi?.open_threads;
  $('#count').textContent = fi?.open_threads || '';
  const done = f && fi?.reviewed_seq >= f.seq;
  const btn = $('#mark-reviewed');
  btn.disabled = !f || done;
  btn.querySelector('span').textContent = done ? 'Reviewed' : 'Mark reviewed';
  btn.setAttribute('aria-label', btn.textContent);
}

function renderDocbar() {
  const bar = $('#docbar');
  bar.replaceChildren();
  const f = state.file;
  if (!f?.base_seq) return;
  const sel = h('select', { 'aria-label': 'Compare with', onchange: () => {
    state.baseOverride = Number(sel.value);
    loadView({ keepScroll: true });
  } });
  const reviewed = fileInfo(state.path)?.reviewed_seq;
  for (const r of state.revs.filter((r) => r.seq < f.seq).reverse()) {
    sel.append(h('option', { value: r.seq, selected: r.seq === f.base_seq, text: 'Rev ' + r.seq + (r.seq === reviewed ? ' · reviewed' : '') }));
  }
  bar.append(h('label', { class: 'setting' }, 'Compare with', sel));
}

function indexDocument() {
  const outline = $('#outline');
  outline.replaceChildren();
  headings = [...doc.querySelectorAll('.content > :is(h1,h2,h3,h4,h5,h6)')];
  $('#contents').hidden = !headings.length;
  for (const heading of headings) {
    const title = heading.textContent.trim();
    outline.append(h('button', {
      title, text: title, class: heading.matches('h3,h4,h5,h6') ? 'nested' : '',
      onclick: () => {
        if (narrow.matches) showSidebar(false);
        heading.closest('.block').scrollIntoView({ block: 'start' });
        updatePosition();
      },
    }));
  }
  changes = [...doc.querySelectorAll('.change-added, .change-modified, .removed')];
  currentChange = -1;
  $('#changes').hidden = !changes.length;
  $('#change-base').textContent = 'since rev ' + state.file.base_seq;
  $('#change-count').textContent = changes.length + (changes.length === 1 ? ' change' : ' changes');
  updatePosition();
}

// Find the first element past a viewport coordinate without measuring the entire document.
function firstBelow(elements, edge, y) {
  let lo = 0, hi = elements.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (elements[mid].getBoundingClientRect()[edge] <= y) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

function updatePosition() {
  const distance = doc.scrollHeight - doc.clientHeight;
  const percent = distance > 0 ? Math.round(doc.scrollTop / distance * 100) : 100;
  $('#progress').hidden = distance <= 0;
  $('#progress').value = percent;
  $('#percent').textContent = percent + '%';
  $('#progress').title = percent + '% read';
  if (!headings.length) return;
  const y = doc.getBoundingClientRect().top + 90;
  const i = distance > 0 && doc.scrollTop >= distance - 1
    ? headings.length - 1 : Math.max(0, firstBelow(headings, 'top', y) - 1);
  const active = $('#outline').children[i];
  if (active.hasAttribute('aria-current')) return;
  $('#outline [aria-current]')?.removeAttribute('aria-current');
  active.setAttribute('aria-current', 'location');
  if (!sidebar.hidden) active.scrollIntoView({ block: 'nearest' });
}

function jumpChange(direction) {
  if (!changes.length || state.view !== 'rendered') return;
  const top = doc.getBoundingClientRect().top;
  const previous = changes[currentChange];
  const rect = previous?.getBoundingClientRect();
  if (rect && rect.bottom > top && rect.top < top + doc.clientHeight) {
    currentChange += direction;
  } else {
    currentChange = firstBelow(changes, 'top', top - 1) - (direction < 0 ? 1 : 0);
  }
  currentChange = (currentChange + changes.length) % changes.length;
  const el = changes[currentChange];
  if (el.matches('.removed')) el.open = true;
  el.scrollIntoView({ block: el.offsetHeight > doc.clientHeight ? 'start' : 'center' });
  $('#change-count').textContent = (currentChange + 1) + ' of ' + changes.length;
  previous?.classList.remove('target');
  el.classList.add('target');
}

function setReading(size, face) {
  const anchor = captureScroll();
  size = Math.max(15, Math.min(26, size));
  doc.style.setProperty('--size', size + 'px');
  doc.classList.toggle('sans', face === 'sans');
  $('#size').textContent = size;
  $('#face').value = face;
  $('#smaller').disabled = size <= 15;
  $('#larger').disabled = size >= 26;
  localStorage.setItem('galley-size', size);
  localStorage.setItem('galley-face', face);
  restoreScroll(anchor);
  updatePosition();
}

/* ---------- document ---------- */

function renderRendered() {
  const f = state.file;
  blocks = [];
  doc.replaceChildren();
  if (!f) return;
  const inner = h('article', { class: 'doc-inner' });
  const words = (f.content.match(/\S+/g) || []).length;
  inner.append(h('div', { id: 'stats' }, icon('clock'),
    Math.ceil(words / 220) + ' min read', ' · ', words.toLocaleString() + ' words'));
  if (!f.blocks.length) inner.append(h('p', { class: 'empty', text: 'This document is empty.' }));
  const removedAfter = new Map();
  for (const r of f.removed) {
    const k = r.after_index == null ? -1 : r.after_index;
    if (!removedAfter.has(k)) removedAfter.set(k, []);
    removedAfter.get(k).push(r);
  }
  const drawRemoved = (k) => {
    const group = removedAfter.get(k);
    if (!group) return;
    const label = group.length === 1 ? '1 paragraph removed' : group.length + ' paragraphs removed';
    inner.append(h('details', { class: 'removed', ontoggle: updatePosition },
      h('summary', {}, icon('right'), label),
      h('pre', { text: group.map(r => r.old_text).join('\n\n') })));
  };
  drawRemoved(-1);
  for (const b of f.blocks) {
    const el = h('div', { class: `block change-${b.change}`, 'data-index': b.index },
      h('div', { class: 'gutter', title: b.change === 'unchanged' ? '' : `${b.change} block` }),
      h('div', { class: 'content', html: b.html }));
    blocks[b.index] = el;
    inner.append(el);
    drawRemoved(b.index);
  }
  doc.append(inner);
  renderPins();
  indexDocument();
}

function renderPins() {
  doc.querySelectorAll('.pin').forEach(el => el.remove());
  const pins = new Map();
  for (const t of sortedThreads()) {
    const range = threadBlocks(t);
    if (!range) continue;
    const i = range[0];
    if (!pins.has(i)) pins.set(i, []);
    pins.get(i).push(t);
  }
  for (const [i, list] of pins) {
    const t = list.find(t => t.status === 'open') || list[0];
    blocks[i]?.append(h('button', {
      class: 'pin' + (t.status === 'resolved' ? ' resolved' : ''), 'data-tid': t.id,
      title: list.length > 1 ? list.length + ' threads' : 'View comment',
      'aria-label': 'View comments on paragraph ' + (i + 1),
    }, icon('comment'), list.length > 1 ? list.length : null));
  }
  applyBlockClasses();
}

function applyBlockClasses() {
  const active = state.threads.find((t) => t.id === state.activeThread);
  const ab = active ? threadBlocks(active) : null;
  blocks.forEach((el, i) => {
    el.classList.toggle('selected', !!state.sel && i >= state.sel[0] && i <= state.sel[1]);
    el.classList.toggle('thread-active', !!ab && i >= ab[0] && i <= ab[1]);
  });
}

function captureScroll() {
  const top = doc.getBoundingClientRect().top;
  const index = firstBelow(blocks, 'bottom', top + 4);
  const offset = blocks[index] ? blocks[index].getBoundingClientRect().top - top : 0;
  return { index, offset, scrollTop: doc.scrollTop };
}

function rememberPosition() {
  if (!state.file) return;
  const { seq, base_seq } = state.file;
  const expanded = [];
  changes.forEach((el, i) => { if (el.open) expanded.push(i); });
  positions.set(state.path, { ...captureScroll(), seq, base_seq, expanded });
}

function restoreScroll(a) {
  if (!a) return;
  if (a.expanded && a.seq === state.file?.seq && a.base_seq === state.file?.base_seq) {
    for (const i of a.expanded) if (changes[i]?.matches('.removed')) changes[i].open = true;
  }
  const el = blocks[a.index];
  if (el) doc.scrollTop += el.getBoundingClientRect().top - doc.getBoundingClientRect().top - a.offset;
  else doc.scrollTop = a.scrollTop;
}

function setSel(a, b, opts = {}) {
  state.sel = a == null ? null : [Math.min(a, b), Math.max(a, b)];
  if (a == null) state.selAnchor = null;
  else if (opts.focus) state.activeThread = null;
  applyBlockClasses();
  if (opts.focus) showComments(true);
  renderComposer(opts.focus);
  if (opts.focus) blocks[b]?.scrollIntoView({ block: 'nearest' });
}

/* ---------- popover ---------- */

const pop = { timer: null, hideTimer: null, pinned: false, index: null };

function showPopover(i, pinned) {
  const b = state.file && state.file.blocks[i];
  const el = blocks[i];
  if (!b || !el || b.change === 'unchanged') return;
  const p = $('#popover');
  p.replaceChildren();
  if (b.change === 'modified' && b.old_text != null) {
    p.append(h('h4', { text: `Previous version (rev ${state.file.base_seq})` }), h('div', { class: 'pv', text: b.old_text }),
      h('h4', { text: 'Changes' }), h('div', { class: 'pv' }, opsToNodes(wordOps(b.old_text, b.text))));
  } else {
    p.append(h('h4', { text: 'New block' }), h('div', { class: 'pv', text: `Added since rev ${state.file.base_seq}.` }));
  }
  p.hidden = false;
  const r = el.getBoundingClientRect();
  const ph = p.offsetHeight;
  let top = r.bottom + 6;
  if (top + ph > window.innerHeight - 8) top = Math.max(8, r.top - ph - 6);
  const left = Math.min(Math.max(8, r.left + 14), window.innerWidth - p.offsetWidth - 8);
  p.style.top = `${top}px`;
  p.style.left = `${left}px`;
  pop.pinned = pinned;
  pop.index = i;
}

function hidePopover() {
  clearTimeout(pop.timer);
  clearTimeout(pop.hideTimer);
  pop.pinned = false;
  pop.index = null;
  $('#popover').hidden = true;
}

function setupDocEvents() {
  doc.addEventListener('mousedown', (e) => {
    if (e.shiftKey && state.selAnchor != null && e.target.closest('.block')) e.preventDefault();
  });
  doc.addEventListener('click', (e) => {
    if (state.focus) return;
    const pin = e.target.closest('.pin');
    if (pin) { showComments(true); activateThread(Number(pin.dataset.tid), { scroll: false }); return; }
    const block = e.target.closest('.block');
    if (!block) return;
    const i = Number(block.dataset.index);
    if (e.target.closest('.gutter')) {
      if (pop.pinned && pop.index === i) hidePopover(); else showPopover(i, true);
      return;
    }
    if (e.target.closest('a')) return;
    if (window.getSelection().toString()) return;
    if (e.shiftKey && state.selAnchor != null) {
      setSel(state.selAnchor, i, { focus: true });
    } else if (state.sel && state.sel[0] === i && state.sel[1] === i) {
      setSel(null);
    } else {
      state.selAnchor = i;
      setSel(i, i, { focus: true });
    }
  });
  doc.addEventListener('mouseover', (e) => {
    if (state.focus) return;
    const block = e.target.closest('.change-modified .gutter')?.parentElement;
    if (!block || pop.pinned) return;
    if (e.target.contains(e.relatedTarget)) return;
    clearTimeout(pop.hideTimer);
    clearTimeout(pop.timer);
    pop.timer = setTimeout(() => showPopover(Number(block.dataset.index), false), 350);
  });
  doc.addEventListener('mouseout', (e) => {
    const block = e.target.closest('.change-modified .gutter')?.parentElement;
    if (!block || e.target.contains(e.relatedTarget)) return;
    clearTimeout(pop.timer);
    if (!pop.pinned) pop.hideTimer = setTimeout(hidePopover, 220);
  });
  const p = $('#popover');
  p.addEventListener('mouseenter', () => clearTimeout(pop.hideTimer));
  p.addEventListener('mouseleave', () => { if (!pop.pinned) pop.hideTimer = setTimeout(hidePopover, 220); });
  document.addEventListener('mousedown', (e) => {
    if (pop.pinned && !e.target.closest('#popover') && !e.target.closest('.gutter')) hidePopover();
  });
  doc.addEventListener('scroll', () => { if (!pop.pinned) hidePopover(); }, { passive: true });
}

/* ---------- source diff ---------- */

async function renderDiff() {
  const f = state.file;
  const from = f?.base_seq;
  if (!f || from == null) {
    doc.replaceChildren(h('div', { class: 'diff-empty', text: 'No earlier revision to compare against.' }));
    updatePosition();
    return;
  }
  const key = `${state.path}:${from}:${f.seq}`;
  if (!state.diff || state.diff.key !== key) {
    doc.replaceChildren(h('div', { class: 'diff-empty', text: 'Loading diff...' }));
    try {
      const data = await api(`/api/diff?${qs({ path: state.path, from, to: f.seq })}`);
      if (state.file !== f) return;
      state.diff = { key, data };
      state.diffExpanded = new Set();
    } catch (e) { fail(e); return; }
  }
  if (state.view !== 'diff') return;
  drawDiff();
}

function buildRows(lines) {
  const rows = [];
  let i = 0;
  while (i < lines.length) {
    if (lines[i].op === 'equal') { rows.push({ t: 'eq', l: lines[i] }); i++; continue; }
    const dels = [], ins = [];
    while (i < lines.length && lines[i].op !== 'equal') {
      (lines[i].op === 'delete' ? dels : ins).push(lines[i]);
      i++;
    }
    const n = Math.max(dels.length, ins.length);
    for (let k = 0; k < n; k++) rows.push({ t: 'ch', d: dels[k] || null, i: ins[k] || null });
  }
  return rows;
}

function drawDiff() {
  const rows = buildRows(state.diff.data.lines);
  const tbody = h('tbody');
  const CTX = 3;
  const ln = (cls, n) => h('td', { class: `ln ${cls}`, text: n == null ? '' : String(n) });
  const cell = (cls, nodes) => h('td', { class: cls }, nodes.length ? nodes : ' ');
  const drawRow = (r) => {
    if (r.t === 'eq') {
      tbody.append(h('tr', {}, ln('o', r.l.old_no), cell('old', r.l.text), ln('n', r.l.new_no), cell('new', r.l.text)));
      return;
    }
    let left = r.d ? r.d.text : '', right = r.i ? r.i.text : '';
    let ln_ = left, rn_ = right;
    if (r.d && r.i) {
      const ops = wordOps(left, right);
      ln_ = opsToNodes(ops, 'old');
      rn_ = opsToNodes(ops, 'new');
    }
    tbody.append(h('tr', { class: 'pair' },
      ln('o', r.d && r.d.old_no), h('td', { class: 'old ' + (r.d ? 'd-del' : 'd-empty') }, r.d ? (ln_.length ? ln_ : ' ') : ''),
      ln('n', r.i && r.i.new_no), h('td', { class: 'new ' + (r.i ? 'd-ins' : 'd-empty') }, r.i ? (rn_.length ? rn_ : ' ') : '')));
  };
  let i = 0;
  while (i < rows.length) {
    if (rows[i].t !== 'eq') { drawRow(rows[i]); i++; continue; }
    let j = i;
    while (j < rows.length && rows[j].t === 'eq') j++;
    const len = j - i;
    const atStart = i === 0, atEnd = j === rows.length;
    const keepHead = atStart ? 0 : CTX, keepTail = atEnd ? 0 : CTX;
    if (len > keepHead + keepTail + 3 && !state.diffExpanded.has(i)) {
      for (let k = i; k < i + keepHead; k++) drawRow(rows[k]);
      const start = i;
      tbody.append(h('tr', { class: 'collapse', onclick: () => { state.diffExpanded.add(start); drawDiff(); } },
        h('td', { colspan: 4, text: `${len - keepHead - keepTail} unchanged lines` })));
      for (let k = j - keepTail; k < j; k++) drawRow(rows[k]);
    } else {
      for (let k = i; k < j; k++) drawRow(rows[k]);
    }
    i = j;
  }
  const top = doc.scrollTop;
  const labels = h('div', { class: 'diff-head' },
    h('strong', { text: 'Revision ' + state.file.base_seq }),
    h('strong', { text: 'Revision ' + state.file.seq }));
  doc.replaceChildren(h('div', { class: 'diff-wrap' }, labels, h('table', { class: 'diff' },
    h('colgroup', {}, h('col', { style: 'width:46px' }), h('col'), h('col', { style: 'width:46px' }), h('col')), tbody)));
  doc.scrollTop = top;
  updatePosition();
}

function renderCenter() {
  renderDocbar();
  hidePopover();
  if (state.view === 'rendered') renderRendered();
  else {
    blocks = [];
    changes = [];
    headings = [];
    $('#contents').hidden = true;
    $('#changes').hidden = true;
    renderDiff();
  }
}

/* ---------- threads ---------- */

function composerKey() {
  return 'composer:' + JSON.stringify([state.path, state.file?.seq, state.selAnchor]);
}

function renderComposer(focus) {
  const slot = $('#composer-slot');
  const existing = slot.querySelector('textarea');
  if (!state.sel) {
    slot.replaceChildren();
    return;
  }
  const [a, b] = state.sel;
  const title = a === b ? `Paragraph ${a + 1}` : `Paragraphs ${a + 1}–${b + 1}`;
  const excerpt = state.file.blocks[a].text;
  const key = composerKey();
  if (existing?.dataset.key === key) {
    slot.querySelector('.ct').textContent = title;
    slot.querySelector('.excerpt').textContent = excerpt;
    if (focus) existing.focus();
    return;
  }
  const ta = h('textarea', { 'data-key': key, placeholder: 'Write a comment…', 'aria-label': 'New comment' });
  ta.value = state.drafts[key] || '';
  const send = h('button', { class: 'primary', onclick: submitComposer, text: 'Comment', disabled: !ta.value.trim() });
  ta.addEventListener('input', () => {
    state.drafts[key] = ta.value;
    send.disabled = !ta.value.trim();
  });
  ta.addEventListener('keydown', (e) => {
    if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') { e.preventDefault(); submitComposer(); }
    else if (e.key === 'Escape') { e.stopPropagation(); ta.blur(); setSel(null); }
  });
  slot.replaceChildren(h('div', { class: 'composer' },
    h('div', { class: 'ct', text: title }), h('div', { class: 'excerpt', text: excerpt }), ta,
    h('div', { class: 'row-actions' },
      h('span', { class: 'hint', text: '⌘ / Ctrl + Enter' }),
      h('button', { class: 'ghost', onclick: () => setSel(null), text: 'Cancel' }),
      send)));
  if (focus) ta.focus();
}

async function submitComposer() {
  const key = composerKey();
  const body = (state.drafts[key] || '').trim();
  if (!state.sel || !body) return;
  try {
    const t = await api('/api/threads', { body: { path: state.path, seq: state.file.seq, start_block: state.sel[0], end_block: state.sel[1], body, author: 'user' } });
    if (state.drafts[key]?.trim() !== body) { scheduleRefresh(); return; }
    delete state.drafts[key];
    if (t.path !== state.path || key !== composerKey()) return;
    setSel(null);
    if (!['open', 'awaiting', 'all'].includes(state.filter)) state.filter = 'open';
    await loadThreads(state.path);
    if (t.path === state.path) await activateThread(t.id, { scroll: false });
    scheduleRefresh();
  } catch (e) { fail(e); }
}

const pendingDetails = new Set();
async function fetchDetails(t) {
  const cached = state.details.get(t.id);
  if (pendingDetails.has(t.id)) return;
  if (cached && cached.messages.length >= t.message_count &&
      (t.anchor.state !== 'modified' || cached.thread.anchor.seq >= t.anchor.seq)) return;
  pendingDetails.add(t.id);
  try {
    const d = await api(`/api/threads/${t.id}`);
    state.details.set(t.id, d);
    queueThreadsRender();
  } catch (e) { fail(e); }
  finally { pendingDetails.delete(t.id); }
}

let threadsRenderQueued = false;
function queueThreadsRender() {
  if (threadsRenderQueued) return;
  threadsRenderQueued = true;
  requestAnimationFrame(() => { threadsRenderQueued = false; renderThreads(); });
}

function sortedThreads() {
  return [...state.threads].sort((a, b) => a.anchor.start_block - b.anchor.start_block || a.created_at - b.created_at);
}

function matchesFilter(t) {
  if (state.filter === 'replied') return isReplied(t);
  if (state.filter === 'awaiting') return isAwaiting(t);
  return state.filter === 'all' || t.status === state.filter;
}

function renderThreads() {
  const box = $('#threads');
  const focused = document.activeElement;
  const refocus = focused && focused.dataset && focused.dataset.key && box.contains(focused)
    ? { key: focused.dataset.key, s: focused.selectionStart, e: focused.selectionEnd } : null;
  const scrollTop = box.scrollTop;
  if (panel.hidden) return;
  $('#filters').value = state.filter;
  const all = sortedThreads();
  const main = all.filter((t) => t.status !== 'outdated' && matchesFilter(t));
  const outdated = all.filter(t => t.status === 'outdated' && matchesFilter(t));
  box.replaceChildren();
  if (!main.length && !outdated.length) {
    box.append(h('div', { class: 'empty', text: state.filter === 'open' ? 'Click a paragraph to leave a comment.' : 'No comments.' }));
  }
  for (const t of main) box.append(threadCard(t));
  if (outdated.length) {
    box.append(h('div', { class: 'group-title', text: `Outdated (${outdated.length})` }));
    for (const t of outdated) box.append(threadCard(t));
  }
  box.scrollTop = scrollTop;
  if (refocus) {
    const ta = box.querySelector(`textarea[data-key="${refocus.key}"]`);
    if (ta) { ta.focus(); try { ta.setSelectionRange(refocus.s, refocus.e); } catch { /* ignore */ } }
  }
  for (const t of [...main, ...outdated]) fetchDetails(t);
}

function whereLabel(t) {
  const b = threadBlocks(t);
  const [a, z] = b || [t.start_block, t.end_block];
  return a === z ? `¶ ${a+1}` : `¶ ${a+1}–${z+1}`;
}

function messageBody(m) {
  const el = h('div', { class: 'msg-body', ...(m.html ? { html: m.html } : { text: m.body }) });
  for (const a of el.querySelectorAll('a:not([href^="#"])')) {
    a.target = '_blank';
    a.rel = 'noopener noreferrer';
  }
  el.addEventListener('click', (e) => {
    const a = e.target.closest('a');
    if (!a) return;
    e.stopPropagation();
    // The location hash holds the open file, so in-page links must not overwrite it.
    if (a.getAttribute('href')?.startsWith('#')) e.preventDefault();
  });
  return el;
}

function threadCard(t) {
  const d = state.details.get(t.id);
  const awaiting = isAwaiting(t);
  const replied = isReplied(t);
  const outdated = t.status === 'outdated' || t.anchor.state === 'lost';
  const cls = ['thread', t.id === state.activeThread && 'active', awaiting && 'awaiting', replied && 'replied', t.status === 'resolved' && 'resolved'];
  const qOpen = state.quoteOpen.has(t.id) || outdated;
  const quote = h('div', { class: 'quote' },
    outdated ? null : h('button', {
      class: 'link', text: qOpen ? 'Hide quote' : (t.anchor.state === 'modified' ? 'See changes' : 'Show quote'), 'aria-expanded': String(qOpen), onclick: (e) => {
        e.stopPropagation();
        if (state.quoteOpen.has(t.id)) state.quoteOpen.delete(t.id); else state.quoteOpen.add(t.id);
        renderThreads();
      },
    }),
    qOpen ? h('div', { class: 'quote-body', text: t.quote }) : null);
  if (qOpen && t.anchor.state === 'modified' && d && d.current_text != null) {
    quote.append(h('div', { class: 'now-label', text: 'Now' }),
      h('div', { class: 'quote-body' }, opsToNodes(wordOps(t.quote, d.current_text))));
  }
  const msgs = h('div', { class: 'msgs' }, (d ? d.messages : []).map((m) => {
    const agent = m.author !== 'user';
    const name = agent ? m.author.slice(6).replace(/^./, c => c.toUpperCase()) : 'You';
    return h('div', { class: 'msg' },
      h('div', { class: 'msg-meta' },
        h('span', { class: 'chip' + (agent ? ' agent' : '') }, icon(agent ? 'agent' : 'person'), name),
        ago(m.created_at)),
      messageBody(m));
  }));
  if (!d) msgs.append(h('div', { class: 'msg-meta', text: 'Loading...' }));
  const key = `r${t.id}`;
  const ta = h('textarea', { placeholder: 'Reply…', 'aria-label': 'Reply to ' + whereLabel(t), 'data-key': key, rows: 1 });
  ta.value = state.drafts[key] || '';
  const send = h('button', { class: 'primary', text: 'Reply', disabled: !ta.value.trim(),
    onclick: e => { e.stopPropagation(); reply(t.id); } });
  ta.addEventListener('input', () => {
    state.drafts[key] = ta.value;
    send.disabled = !ta.value.trim();
  });
  ta.addEventListener('keydown', (e) => {
    e.stopPropagation();
    if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') { e.preventDefault(); reply(t.id); }
    else if (e.key === 'Escape') ta.blur();
  });
  ta.addEventListener('click', (e) => e.stopPropagation());
  const foot = outdated ? null : h('div', { class: 'thread-foot' }, ta,
    h('button', { class: 'resolve',
      onclick: e => { e.stopPropagation(); setStatus(t.id, t.status === 'resolved' ? 'open' : 'resolved'); },
    }, icon(t.status === 'resolved' ? 'history' : 'check'), t.status === 'resolved' ? 'Reopen' : 'Resolve'),
    send);
  return h('div', { class: cls.filter(Boolean).join(' '), 'data-tid': t.id, onclick: () => activateThread(t.id, { scroll: true }) },
    h('div', { class: 'thread-head' },
      h('button', { class: 'link', text: whereLabel(t), title: 'Go to paragraph' }),
      awaiting ? h('span', { class: 'badge await', text: 'Awaiting agent' }) : null,
      replied ? h('span', { class: 'badge replied', text: t.message_count === 1 ? 'From agent' : 'Agent replied' }) : null,
      t.status === 'resolved' ? h('span', { class: 'badge res', text: 'Resolved' }) : null,
      t.status === 'outdated' ? h('span', { class: 'badge lost', text: 'Outdated' }) : null,
      quote), msgs, foot);
}

async function reply(id) {
  const key = `r${id}`;
  const body = (state.drafts[key] || '').trim();
  if (!body) return;
  try {
    await api(`/api/threads/${id}/messages`, { body: { author: 'user', body } });
    if (state.drafts[key]?.trim() === body) delete state.drafts[key];
    queueThreadsRender();
    scheduleRefresh();
  } catch (e) { fail(e); }
}

async function setStatus(id, status) {
  try {
    await api(`/api/threads/${id}/status`, { body: { status } });
    scheduleRefresh();
  } catch (e) { fail(e); }
}

async function activateThread(id, { scroll }) {
  const t = state.threads.find((x) => x.id === id);
  if (!t) return;
  state.activeThread = id;
  if (!matchesFilter(t)) state.filter = t.status;
  setSel(null);
  if (state.view === 'diff') setView('rendered');
  let b = threadBlocks(t);
  if (!b && t.anchor.state !== 'lost' && t.status !== 'outdated' && state.seq !== t.anchor.seq) {
    await goSeq(t.anchor.seq);
    b = threadBlocks(t);
  }
  renderThreads();
  applyBlockClasses();
  if (state.view !== 'rendered') return;
  if (b && scroll) blocks[b[0]]?.scrollIntoView({ block: 'center' });
  else if (!b) toast('This thread has no anchor in the shown revision');
  const card = $(`.thread[data-tid="${id}"]`);
  if (card) card.scrollIntoView({ block: 'nearest', behavior: 'auto' });
}

/* ---------- loading ---------- */

async function loadFiles() {
  state.files = await api('/api/files');
  renderTree();
  updateTopbar();
}

async function loadRevisions(path) {
  const revs = await api(`/api/revisions?${qs({ path })}`);
  if (path === state.path) state.revs = revs;
}

async function loadThreads(path) {
  const threads = await api(`/api/threads?${qs({ path })}`);
  if (path !== state.path) return;
  if (JSON.stringify(threads) === JSON.stringify(state.threads)) return;
  state.threads = threads;
  queueThreadsRender();
  const active = threads.find(t => t.id === state.activeThread);
  if (!active || !matchesFilter(active)) state.activeThread = null;
  if (state.view === 'rendered' && state.file) renderPins();
}

let viewRequest = 0;
function pauseUpdates() {
  return state.focus || state.sel || panel.querySelector('textarea:focus');
}

async function loadView({ keepScroll = false, followLatest = false } = {}) {
  if (!state.path) return;
  const params = { path: state.path, seq: followLatest ? null : state.seq, base: state.baseOverride };
  const request = ++viewRequest;
  try {
    const file = await api(`/api/file?${qs(params)}`);
    if (request !== viewRequest || params.path !== state.path) return;
    if (followLatest && pauseUpdates()) {
      state.follow = false;
      updateTopbar();
      return;
    }
    state.file = file;
  } catch (e) {
    if (request !== viewRequest || params.path !== state.path) return;
    if (state.file) state.seq = state.file.seq;
    else doc.replaceChildren(h('p', { class: 'empty', text: 'Could not load this document.' }));
    fail(e);
    return;
  }
  const a = keepScroll ? captureScroll() : null;
  state.seq = state.file.seq;

  if (state.baseOverride != null && state.baseOverride >= state.seq) state.baseOverride = null;
  if (state.sel && state.sel[1] >= state.file.blocks.length) state.sel = null;
  writeHash();
  updateTopbar();
  renderCenter();
  renderComposer();
  renderThreads();
  if (a) restoreScroll(a);
}

async function openFile(path, seq = null) {
  hidePopover();
  setFocus(false);
  if (state.view === 'rendered') rememberPosition();
  if (state.path) state.view = 'rendered';
  state.path = path;
  $('#composer-slot').replaceChildren();
  state.baseOverride = null;
  state.sel = null;
  state.selAnchor = null;
  state.activeThread = null;
  state.diff = null;
  state.file = null;
  state.revs = [];
  state.threads = [];
  state.filter = 'open';
  state.seq = seq;
  blocks = [];
  changes = [];
  headings = [];
  $('#contents').hidden = $('#changes').hidden = true;
  doc.replaceChildren(h('div', { class: 'empty', text: 'Loading document…' }));
  showComments(state.commentsPreference ?? (!narrow.matches && fileInfo(path)?.open_threads > 0), false);
  renderThreads();
  updateTopbar();
  try {
    await loadRevisions(path);
    if (path !== state.path) return;
    state.follow = seq == null || seq >= latestSeq();
    if (seq != null && seq > latestSeq()) state.seq = null;
    await Promise.all([loadThreads(path), loadView()]);
    if (path !== state.path) return;
  } catch (e) {
    if (path !== state.path) return;
    if (!state.file) doc.replaceChildren(h('p', { class: 'empty', text: 'Could not load this document.' }));
    fail(e);
  }
  renderTree();
  renderComposer();
  doc.scrollTop = 0;
  if (state.view === 'rendered' && positions.has(path)) restoreScroll(positions.get(path));
  updatePosition();
}

async function goSeq(n) {
  const latest = latestSeq();
  n = Math.max(1, Math.min(latest, n));
  if (n === state.seq) return;
  setSel(null);
  state.seq = n;
  state.follow = n === latest;
  if (state.baseOverride != null && state.baseOverride >= n) state.baseOverride = null;
  state.diff = null;
  await loadView({ keepScroll: true });
}

async function markReviewed() {
  if ($('#mark-reviewed').disabled || !state.file) return;
  const { path, seq } = state.file;
  try {
    await api('/api/review', { body: { path, seq } });
    await loadFiles();
    renderDocbar();
    if (path === state.path) toast(`Marked rev ${seq} as reviewed`);
  } catch (e) { fail(e); }
}

function setView(v) {
  if (state.view === v || (v === 'diff' && !state.file?.base_seq)) return;
  if (state.view === 'rendered') rememberPosition();
  state.view = v;
  writeHash();
  updateTopbar();
  renderCenter();
  if (v === 'rendered' && positions.has(state.path)) restoreScroll(positions.get(state.path));
}

/* ---------- live ---------- */

// A single edit can produce a revision event and many thread events. Refresh
// once per frame from the same snapshots used after reconnects and local posts.
let refreshing = false, refreshQueued = false;
function scheduleRefresh() {
  refreshQueued = true;
  if (refreshing) return;
  refreshing = true;
  requestAnimationFrame(async () => {
    refreshQueued = false;
    try { await refresh(); } catch (e) { if (state.wsOpen) fail(e); }
    refreshing = false;
    if (refreshQueued) scheduleRefresh();
  });
}

async function refresh() {
  await loadFiles();
  const path = state.path;
  if (!path && state.files.length) return openFile(state.files[0].path);
  if (!path || !state.file) return;
  if (fileInfo(path)?.latest_seq > latestSeq()) {
    await loadRevisions(path);
    if (path !== state.path) return;
    // Keep the displayed revision stable while reading or composing a comment.
    if (pauseUpdates()) state.follow = false;
    if (state.follow) {
      await loadView({ keepScroll: true, followLatest: true });
      if (path === state.path && state.seq === latestSeq() && !state.focus) toast(`Updated to rev ${state.seq}`);
    } else {
      updateTopbar();
      if (!state.focus) toast(`Rev ${latestSeq()} available`);
    }
  }
  if (path === state.path) await loadThreads(path);
}

let ws, backoff = 1000;
function connectWs() {
  const proto = location.protocol === 'https:' ? 'wss' : 'ws';
  try { ws = new WebSocket(`${proto}://${location.host}/api/events`); } catch { scheduleReconnect(); return; }
  ws.onopen = () => { state.wsOpen = true; backoff = 1000; scheduleRefresh(); };
  ws.onmessage = scheduleRefresh;
  ws.onclose = () => { state.wsOpen = false; scheduleReconnect(); };
  ws.onerror = () => { try { ws.close(); } catch { /* ignore */ } };
}
function scheduleReconnect() {
  setTimeout(connectWs, backoff);
  backoff = Math.min(backoff * 2, 15000);
}

/* ---------- keyboard ---------- */

function onKey(e) {
  const t = e.target;
  if ($('#shortcuts').open) return;
  if (state.focus) {
    if (e.key === 'Escape' || (e.key === 'z' && !e.metaKey && !e.ctrlKey && !e.altKey)) setFocus(false);
    return;
  }
  if (e.key === 'Escape') {
    const menu = $('#topbar details[open]');
    if (menu) menu.open = false;
    else if (!$('#file-search').hidden) toggleSearch(false);
    else if (narrow.matches && !sidebar.hidden) showSidebar(false);
    else if (!panel.hidden) showComments(false);
    else { hidePopover(); setSel(null); }
    return;
  }
  if (t && (t.tagName === 'TEXTAREA' || t.tagName === 'INPUT' && t.type !== 'range' || t.tagName === 'SELECT')) return;
  if (e.metaKey || e.ctrlKey || e.altKey) return;
  const n = state.file ? state.file.blocks.length : 0;
  switch (e.key) {
    case 'j':
    case 'k': {
      if (state.view !== 'rendered' || !n) return;
      const cur = state.sel ? (e.key === 'j' ? state.sel[1] : state.sel[0]) : null;
      const next = cur == null ? firstVisibleBlock() : Math.max(0, Math.min(n - 1, cur + (e.key === 'j' ? 1 : -1)));
      state.selAnchor = next;
      setSel(next, next);
      const el = blocks[next];
      if (el) el.scrollIntoView({ block: 'nearest' });
      break;
    }
    case 'c':
      if (state.view !== 'rendered' || !n) return;
      e.preventDefault();
      if (!state.sel) { const i = firstVisibleBlock(); state.selAnchor = i; setSel(i, i, { focus: true }); }
      else { showComments(true); renderComposer(true); }
      break;
    case 'z': setFocus(true); break;
    case 'r': markReviewed(); break;
    case 'd': setView(state.view === 'diff' ? 'rendered' : 'diff'); break;
    case '[': goSeq((state.seq || 1) - 1); break;
    case ']': goSeq((state.seq || 1) + 1); break;
    case 'f': showSidebar(sidebar.hidden); break;
    case '/': e.preventDefault(); toggleSearch(true); break;
    case 'n': jumpChange(1); break;
    case 'p': jumpChange(-1); break;
    case '?': $('#shortcuts').showModal(); break;
    default:
  }
}

function firstVisibleBlock() {
  const top = doc.getBoundingClientRect().top;
  return Math.min(blocks.length - 1, firstBelow(blocks, 'bottom', top + 20));
}

/* ---------- init ---------- */

function toggleSearch(open) {
  const search = $('#file-search');
  search.hidden = !open;
  $('#find').hidden = open;
  if (open) { showSidebar(true); search.focus(); }
  else { search.value = ''; renderTree(); }
}

async function init() {
  document.querySelectorAll('[data-icon]').forEach(el => el.prepend(icon(el.dataset.icon)));
  setupDocEvents();
  document.addEventListener('keydown', onKey);
  document.addEventListener('click', e => {
    for (const menu of document.querySelectorAll('#topbar details[open]')) {
      if (!menu.contains(e.target)) menu.open = false;
    }
  });
  showSidebar(!narrow.matches);
  narrow.addEventListener('change', () => showSidebar(!narrow.matches));
  $('#show-sidebar').onclick = () => showSidebar(true);
  $('#hide-sidebar').onclick = $('#shade').onclick = () => showSidebar(false);
  $('#find').onclick = () => toggleSearch($('#file-search').hidden);
  $('#file-search').oninput = renderTree;
  $('#help').onclick = () => $('#shortcuts').showModal();
  $('#focus').onclick = () => setFocus(true);
  $('#exit-focus').onclick = () => setFocus(false);
  $('#latest').onclick = () => goSeq(latestSeq());
  $('#comments').onclick = () => showComments(panel.hidden);
  $('#close-comments').onclick = () => showComments(false);
  $('#prev-change').onclick = () => jumpChange(-1);
  $('#next-change').onclick = () => jumpChange(1);
  setReading(Number(localStorage.getItem('galley-size')) || 19, localStorage.getItem('galley-face') || 'serif');
  $('#smaller').onclick = () => setReading(Number($('#size').textContent) - 1, $('#face').value);
  $('#larger').onclick = () => setReading(Number($('#size').textContent) + 1, $('#face').value);
  $('#face').onchange = () => setReading(Number($('#size').textContent), $('#face').value);
  doc.addEventListener('scroll', updatePosition, { passive: true });
  new ResizeObserver(updatePosition).observe(doc);
  $('#view-diff').onclick = () => setView(state.view === 'diff' ? 'rendered' : 'diff');
  $('#mark-reviewed').onclick = markReviewed;
  $('#rev-prev').onclick = () => goSeq((state.seq || 1) - 1);
  $('#rev-next').onclick = () => goSeq((state.seq || 1) + 1);
  $('#rev-slider').addEventListener('input', (e) => goSeq(Number(e.target.value)));
  $('#filters').onchange = e => {
    state.filter = e.target.value;
    state.activeThread = null;
    applyBlockClasses();
    renderThreads();
    $('#threads').scrollTop = 0;
  };
  window.addEventListener('hashchange', () => {
    const { path, seq } = readHash();
    if (!path) return;
    setFocus(false);
    if (path !== state.path) openFile(path, seq);
    else if (seq != null && seq !== state.seq) goSeq(seq);
  });
  await loadFiles().catch(fail);
  const { path, seq, view } = readHash();
  if (view === 'diff') state.view = 'diff';
  const start = state.files.find((f) => f.path === path) || state.files[0];
  if (start) await openFile(start.path, start.path === path ? seq : null);
  else {
    $('#doc').append(h('div', { class: 'diff-empty', text: 'Nothing to review yet. Edit a markdown file in the workspace.' }));
    renderThreads();
  }
  connectWs();
  setInterval(() => { if (!state.wsOpen) scheduleRefresh(); }, 4000);
  setInterval(updateTopbar, 30000);
}

init();
