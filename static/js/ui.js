import { _, _n, STORAGE_PREFIX } from './i18n.js';
// Small DOM helpers, virtual list, toasts and modal dialogs (no browser alert/confirm).

export function h(tag, props = {}, ...children) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (v == null || v === false) continue;
    if (k === 'class') el.className = v;
    else if (k === 'style' && typeof v === 'object') Object.assign(el.style, v);
    else if (k === 'dataset') Object.assign(el.dataset, v);
    else if (k.startsWith('on') && typeof v === 'function') el.addEventListener(k.slice(2).toLowerCase(), v);
    else if (k in el && typeof v !== 'string') el[k] = v;
    else el.setAttribute(k, v === true ? '' : v);
  }
  append(el, children);
  return el;
}

function append(el, children) {
  for (const c of children.flat(Infinity)) {
    if (c == null || c === false) continue;
    el.append(c instanceof Node ? c : document.createTextNode(String(c)));
  }
}

export function clear(el, ...children) {
  el.replaceChildren();
  append(el, children);
  return el;
}

export const fmt = {
  duration(ms) {
    if (!ms) return '–';
    const s = Math.round(ms / 1000);
    return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
  },
  bpm(b) {
    if (!b) return '–';
    return Math.abs(b - Math.round(b)) < 0.05 ? String(Math.round(b)) : b.toFixed(1);
  },
  date(sec) {
    if (!sec) return '–';
    const d = new Date(sec * 1000);
    return `${d.getFullYear()}/${String(d.getMonth() + 1).padStart(2, '0')}/${String(d.getDate()).padStart(2, '0')}`;
  },
  time(ms) {
    const d = new Date(ms);
    return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
  },
  size(bytes) {
    if (!bytes) return '–';
    return bytes > 1e6 ? `${(bytes / 1e6).toFixed(1)} MB` : `${Math.round(bytes / 1e3)} KB`;
  },
  bitrate(t) {
    if (['wav', 'aiff', 'aif', 'flac'].includes((t.format || '').toLowerCase())) return t.format.toUpperCase();
    return t.bitRate ? `${Math.round(t.bitRate / 1000)} kbps` : (t.format || '').toUpperCase();
  },
  shortPath(p) {
    return p.replace(/^\/Users\/[^/]+/, '~');
  },
};

export function isTyping(e) {
  const t = e.target;
  return t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT' || t.isContentEditable);
}

export const prefs = {
  get(key, fallback) {
    try {
      const v = localStorage.getItem(`${STORAGE_PREFIX}${key}`);
      return v == null ? fallback : JSON.parse(v);
    } catch {
      return fallback;
    }
  },
  set(key, value) {
    try {
      localStorage.setItem(`${STORAGE_PREFIX}${key}`, JSON.stringify(value));
    } catch {
      /* storage unavailable: preference just isn't remembered */
    }
  },
  remove(key) {
    try {
      localStorage.removeItem(`${STORAGE_PREFIX}${key}`);
    } catch {
      /* storage unavailable: nothing to remove */
    }
  },
};

// ---------- Virtual list (fixed row height) ----------
export class VirtualList {
  constructor({ rowHeight, renderRow, className = '' }) {
    this.rowHeight = rowHeight;
    this.renderRow = renderRow;
    this.items = [];
    this.el = h('div', { class: `vlist ${className}` });
    this.spacer = h('div', { class: 'vlist-spacer' });
    this.rows = h('div', { class: 'vlist-rows' });
    this.empty = null;
    this.el.append(this.spacer, this.rows);
    this.el.addEventListener('scroll', () => this.render(), { passive: true });
    this.ro = new ResizeObserver(() => this.render());
    this.ro.observe(this.el);
  }
  setItems(items, emptyNode) {
    this.items = items;
    this.empty = emptyNode || null;
    this.spacer.style.height = `${items.length * this.rowHeight}px`;
    this.render();
  }
  render() {
    const { scrollTop, clientHeight } = this.el;
    if (!this.items.length) {
      clear(this.rows, this.empty);
      return;
    }
    const start = Math.max(0, Math.floor(scrollTop / this.rowHeight) - 6);
    const end = Math.min(this.items.length, Math.ceil((scrollTop + clientHeight) / this.rowHeight) + 6);
    const frag = document.createDocumentFragment();
    for (let i = start; i < end; i++) {
      const row = this.renderRow(this.items[i], i);
      row.style.transform = `translateY(${i * this.rowHeight}px)`;
      row.style.height = `${this.rowHeight}px`;
      frag.append(row);
    }
    this.rows.replaceChildren(frag);
  }
  scrollToIndex(i) {
    if (i < 0) return;
    const top = i * this.rowHeight;
    const bottom = top + this.rowHeight;
    if (top < this.el.scrollTop) this.el.scrollTop = top;
    else if (bottom > this.el.scrollTop + this.el.clientHeight) this.el.scrollTop = bottom - this.el.clientHeight;
    this.render();
  }
  destroy() {
    this.ro.disconnect();
  }
}

// ---------- Toasts ----------
let toastHost;
export function toast(message, { action, actionLabel = _('common.undo'), tone = 'info', timeout = 4000 } = {}) {
  toastHost ||= document.body.appendChild(h('div', { class: 'toast-host' }));
  const el = h(
    'div',
    { class: `toast toast-${tone}` },
    h('span', {}, message),
    action &&
      h('button', {
        class: 'btn btn-ghost btn-sm',
        onclick: () => {
          action();
          el.remove();
        },
      }, actionLabel),
  );
  toastHost.append(el);
  // Fast sorting makes a toast per song: keep only the latest few on screen.
  while (toastHost.children.length > 3) toastHost.firstChild.remove();
  setTimeout(() => el.remove(), timeout);
}

// ---------- Modals ----------
export function modal({ title, body, actions, onKey, wide = false, className = '' }) {
  return new Promise((resolve) => {
    const close = (value) => {
      document.removeEventListener('keydown', keyHandler, true);
      backdrop.remove();
      resolve(value);
    };
    const keyHandler = (e) => {
      // A dialog opened from this one (Settings › Edit music folders) gets the keys while it is open.
      if ([...document.querySelectorAll('.modal-backdrop')].at(-1) !== backdrop) return;
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        close(null);
      } else if (onKey) {
        onKey(e, close);
        // A key the dialog used (e.g. Enter that saved and closed it) must not reach the view behind it too.
        if (e.defaultPrevented) e.stopPropagation();
      }
    };
    const box = h(
      'div',
      { class: `modal ${wide ? 'modal-wide' : ''} ${className}`, role: 'dialog', 'aria-modal': 'true' },
      h('h2', { class: 'modal-title' }, title),
      h('div', { class: 'modal-body' }, typeof body === 'function' ? body(close) : body),
      actions && h('div', { class: 'modal-actions' }, actions(close)),
    );
    const backdrop = h('div', { class: 'modal-backdrop', onmousedown: (e) => e.target === backdrop && close(null) }, box);
    document.body.append(backdrop);
    document.addEventListener('keydown', keyHandler, true);
    requestAnimationFrame(() => (box.querySelector('[data-autofocus]') ?? box.querySelector('input, button.btn-primary, button'))?.focus());
  });
}

export function confirmDialog({ title, message, okText = _('common.ok'), danger = false }) {
  return modal({
    title,
    body: h('p', {}, message),
    actions: (close) => [
      h('button', { class: 'btn', onclick: () => close(false) }, _('common.cancel')),
      h('button', { class: `btn ${danger ? 'btn-danger' : 'btn-primary'}`, onclick: () => close(true) }, okText),
    ],
    onKey: (e, close) => {
      if (e.key === 'Enter') {
        e.preventDefault();
        close(true);
      }
    },
  }).then((v) => v === true);
}

export function promptDialog({ title, value = '', placeholder = '', okText = _('common.ok'), validate, allowEmpty = false }) {
  const input = h('input', { class: 'input', value, placeholder });
  const err = h('div', { class: 'field-error' });
  const submit = (close) => {
    const v = input.value.trim();
    const problem = !v && !allowEmpty ? _('common.enterName') : validate?.(v);
    if (problem) {
      err.textContent = problem;
      return;
    }
    close(v);
  };
  return modal({
    title,
    body: [input, err],
    actions: (close) => [
      h('button', { class: 'btn', onclick: () => close(null) }, _('common.cancel')),
      h('button', { class: 'btn btn-primary', onclick: () => submit(close) }, okText),
    ],
    onKey: (e, close) => {
      if (e.key === 'Enter') {
        e.preventDefault();
        submit(close);
      }
    },
  }).then((v) => {
    return v;
  });
}

export function download(filename, text, type = 'application/json') {
  const url = URL.createObjectURL(new Blob([text], { type }));
  const a = h('a', { href: url, download: filename });
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

// ---------- Context menu (right click) ----------
// items: { label, action, hint?, danger?, disabled? } | 'sep' | null (skipped). Keyboard: ↑ ↓, Enter, Esc.
let openMenu = null;

export function closeContextMenu() {
  openMenu?.close();
}

export function contextMenu(e, items) {
  e.preventDefault();
  e.stopPropagation();
  closeContextMenu();
  const list = items.filter(Boolean).filter((it, i, all) => it !== 'sep' || (i > 0 && i < all.length - 1 && all[i - 1] !== 'sep'));
  if (!list.length) return;
  const menu = h(
    'div',
    { class: 'ctx-menu', role: 'menu' },
    list.map((it) =>
      it === 'sep'
        ? h('div', { class: 'ctx-sep' })
        : h(
            'button',
            {
              class: `ctx-item ${it.danger ? 'is-danger' : ''}`,
              role: 'menuitem',
              disabled: !!it.disabled,
              onclick: () => {
                close();
                it.action();
              },
            },
            h('span', {}, it.label),
            it.hint ? h('kbd', {}, it.hint) : null,
          ),
    ),
  );
  document.body.append(menu);
  const r = menu.getBoundingClientRect();
  const x = Math.max(4, Math.min(e.clientX, window.innerWidth - r.width - 4));
  const y = e.clientY + r.height > window.innerHeight - 4 ? Math.max(4, e.clientY - r.height) : e.clientY;
  Object.assign(menu.style, { left: `${x}px`, top: `${y}px` });

  const buttons = () => [...menu.querySelectorAll('.ctx-item:not(:disabled)')];
  const onDown = (ev) => {
    if (!menu.contains(ev.target)) close();
  };
  const onKey = (ev) => {
    const all = buttons();
    const i = all.indexOf(document.activeElement);
    if (ev.key === 'Escape') close();
    else if (ev.key === 'ArrowDown' || ev.key === 'ArrowUp') all[(i + (ev.key === 'ArrowDown' ? 1 : all.length - 1)) % all.length]?.focus();
    else if (ev.key === 'Enter' && i >= 0) all[i].click();
    else return close(); // any other key goes on to the page (shortcuts keep working)
    ev.preventDefault();
    ev.stopPropagation();
  };
  function close() {
    if (openMenu?.menu !== menu) return;
    openMenu = null;
    menu.remove();
    document.removeEventListener('mousedown', onDown, true);
    document.removeEventListener('keydown', onKey, true);
    document.removeEventListener('scroll', close, true);
    window.removeEventListener('blur', close);
    window.removeEventListener('resize', close);
  }
  openMenu = { menu, close };
  document.addEventListener('mousedown', onDown, true);
  document.addEventListener('keydown', onKey, true);
  document.addEventListener('scroll', close, true);
  window.addEventListener('blur', close);
  window.addEventListener('resize', close);
}

/** Show a file in Finder (only scanned folders and library songs are allowed by the server). */
export async function revealInFinder(path) {
  try {
    const res = await fetch('/api/reveal', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ path }) });
    if (!res.ok) throw new Error((await res.json().catch(() => ({}))).error || res.statusText);
  } catch (err) {
    toast(_('common.couldNotOpen', { error: err.message }), { tone: 'danger' });
  }
}

/**
 * A button that opens a menu (contextMenu's items) under itself: for actions a page used to show as a row of buttons.
 * items: the list, or a function giving it when the menu opens.
 */
export function menuButton(label, items, { title, cls = 'btn btn-sm', ...props } = {}) {
  const btn = h(
    'button',
    {
      ...props,
      class: cls,
      title,
      'aria-haspopup': 'menu',
      onclick: () => {
        const r = btn.getBoundingClientRect();
        contextMenu({ preventDefault() {}, stopPropagation() {}, clientX: r.left, clientY: r.bottom + 4 }, typeof items === 'function' ? items() : items);
      },
    },
    label,
  );
  return btn;
}

/**
 * An "i" for help text that used to sit on the page all the time: clicked, the text opens next to it; another click,
 * Esc, a click elsewhere or scrolling closes it. text: a string or nodes.
 */
export function info(text, { label = _('common.moreInfo') } = {}) {
  const pop = h('div', { class: 'info-pop', role: 'note', hidden: true }, text);
  const btn = h('button', { type: 'button', class: 'info-btn', 'aria-label': label, 'aria-expanded': 'false', onmousedown: (e) => e.preventDefault() }, 'i');
  const wrap = h('span', { class: 'info' }, btn);
  const onDown = (e) => {
    if (!wrap.contains(e.target) && !pop.contains(e.target)) close();
  };
  const onKey = (e) => {
    if (e.key !== 'Escape') return;
    close();
    e.stopPropagation();
    e.preventDefault();
  };
  function close() {
    if (pop.hidden) return;
    pop.hidden = true;
    pop.remove();
    btn.setAttribute('aria-expanded', 'false');
    document.removeEventListener('mousedown', onDown, true);
    document.removeEventListener('keydown', onKey, true);
    document.removeEventListener('scroll', close, true);
  }
  btn.addEventListener('click', (e) => {
    e.stopPropagation();
    if (!pop.hidden) return close();
    document.body.append(pop); // over everything, not clipped by a scrolling panel
    pop.hidden = false;
    btn.setAttribute('aria-expanded', 'true');
    const b = btn.getBoundingClientRect();
    const r = pop.getBoundingClientRect();
    const left = Math.max(8, Math.min(b.left - 10, window.innerWidth - r.width - 8));
    const below = b.bottom + 6 + r.height <= window.innerHeight - 8;
    Object.assign(pop.style, { left: `${left}px`, top: `${below ? b.bottom + 6 : Math.max(8, b.top - 6 - r.height)}px` });
    document.addEventListener('mousedown', onDown, true);
    document.addEventListener('keydown', onKey, true);
    document.addEventListener('scroll', close, true);
  });
  return wrap;
}
