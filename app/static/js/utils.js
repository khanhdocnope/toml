/**
 * Shared DOM, escaping, and formatting utilities
 */

export function escapeHtml(str) {
  if (str == null) return '';
  return String(str)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

export function formatBytes(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n <= 0) return '—';
  const units = ['B', 'KB', 'MB', 'GB'];
  let idx = 0;
  let val = n;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx += 1;
  }
  return `${val >= 10 || idx === 0 ? Math.round(val) : val.toFixed(1)} ${units[idx]}`;
}

export function formatDate(isoStr) {
  if (!isoStr) return '—';
  const d = new Date(isoStr);
  if (Number.isNaN(d.getTime())) return String(isoStr);
  return d.toLocaleDateString('vi-VN', {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
  });
}

export function getChapterNum(ch) {
  if (!ch) return null;
  const raw = ch.chapter_number ?? ch.number;
  if (raw === undefined || raw === null || raw === '') return null;
  const n = Number(raw);
  return Number.isFinite(n) ? n : raw;
}

export function formatChapterLabel(ch) {
  const num = getChapterNum(ch);
  const title = ch?.chapter_title ?? ch?.title ?? '';
  if (num !== null && title && !String(title).toLowerCase().includes(String(num))) {
    return `Ch. ${num} — ${title}`;
  }
  if (title) return title;
  if (num !== null) return `Chapter ${num}`;
  return ch?.chapter_slug || ch?.slug || ch?.id || 'Chapter';
}

export function el(tag, attrs = {}, children = []) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === undefined || v === null) continue;
    if (k === 'className') node.className = v;
    else if (k === 'text') node.textContent = v;
    else if (k === 'html') node.innerHTML = v;
    else if (k.startsWith('on') && typeof v === 'function') {
      node.addEventListener(k.slice(2).toLowerCase(), v);
    } else if (typeof v === 'boolean') {
      if (v) node.setAttribute(k, '');
    } else {
      node.setAttribute(k, String(v));
    }
  }
  const list = Array.isArray(children) ? children : [children];
  for (const child of list) {
    if (child == null) continue;
    if (typeof child === 'string' || typeof child === 'number') {
      node.appendChild(document.createTextNode(String(child)));
    } else {
      node.appendChild(child);
    }
  }
  return node;
}

export function readerHref(mangaId, chapterId, from = '') {
  const qs = new URLSearchParams();
  if (mangaId) qs.set('manga_id', mangaId);
  if (chapterId) qs.set('chapter_id', chapterId);
  if (from) qs.set('from', from);
  return `/static/reader.html?${qs.toString()}`;
}
