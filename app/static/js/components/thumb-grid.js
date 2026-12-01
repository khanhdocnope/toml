/**
 * Thumbnail grid component for job detail drawer with flicker-free incremental patching
 */

import { api } from '../api.js';
import { el } from '../utils.js';
import { t } from '../i18n.js';
import { openLightbox } from './lightbox.js';

function normalizeImages(jobId, images) {
  return (images || [])
    .map((img, i) => {
      const idx = Number(img.idx ?? (i + 1));
      const src = img.thumb_url || api.thumbUrl(jobId, idx);
      return {
        idx,
        src,
        status: img.status || 'pending',
        error_code: img.error_code || null,
        error_message: img.error_message || null,
      };
    })
    .sort((a, b) => a.idx - b.idx);
}

function buildThumbInner(item) {
  if (item.status === 'done') {
    const imgNode = el('img', {
      src: item.src,
      loading: 'lazy',
      decoding: 'async',
      alt: `Trang ${item.idx}`,
    });
    imgNode.addEventListener('error', () => {
      imgNode.replaceWith(el('span', { className: 'thumb-placeholder', text: `#${item.idx}` }));
    });
    return imgNode;
  }
  const isFailed = item.status === 'failed';
  return el('span', {
    className: 'thumb-placeholder',
    style: isFailed ? 'color:var(--err-text);' : '',
    text: isFailed ? 'Lỗi' : `#${item.idx}`,
  });
}

function createThumbCell(grid, item) {
  const isFailed = item.status === 'failed';
  const cell = el('button', {
    type: 'button',
    className: `thumb-cell ${isFailed ? 'is-failed' : ''}`.trim(),
    'data-idx': String(item.idx),
    'data-status': item.status,
    'data-src': item.src,
    title: `Ảnh ${item.idx}${item.error_code ? ` (${item.error_code})` : ''}`,
    onClick: () => {
      if (cell.dataset.status === 'done') {
        const doneList = (grid._viewable || []).filter((v) => v.status === 'done');
        const startPos = doneList.findIndex((v) => v.idx === item.idx);
        openLightbox(doneList, Math.max(0, startPos));
      }
    },
  }, [
    buildThumbInner(item),
    el('span', { className: 'thumb-idx', text: String(item.idx) }),
  ]);
  return cell;
}

export function patchThumbGrid(grid, { jobId, images = [] } = {}) {
  const viewable = normalizeImages(jobId, images);
  grid._viewable = viewable;

  if (viewable.length === 0) {
    grid.dataset.jobId = String(jobId ?? '');
    grid.className = 'muted text-sm';
    grid.textContent = t('queue.noThumbs');
    return grid;
  }

  if (grid.dataset.jobId !== String(jobId ?? '') || grid.className !== 'thumb-grid') {
    grid.innerHTML = '';
    grid.className = 'thumb-grid';
    grid.dataset.jobId = String(jobId ?? '');
  }

  const existingByIdx = new Map();
  Array.from(grid.children).forEach((child) => {
    if (child.dataset && child.dataset.idx != null) {
      existingByIdx.set(child.dataset.idx, child);
    } else {
      child.remove();
    }
  });

  const keepKeys = new Set();
  viewable.forEach((item, pos) => {
    const key = String(item.idx);
    keepKeys.add(key);
    let cell = existingByIdx.get(key);

    if (!cell) {
      cell = createThumbCell(grid, item);
    } else {
      const prevStatus = cell.dataset.status;
      const prevSrc = cell.dataset.src;
      if (prevStatus !== item.status || (item.status === 'done' && prevSrc !== item.src)) {
        cell.className = `thumb-cell ${item.status === 'failed' ? 'is-failed' : ''}`.trim();
        cell.dataset.status = item.status;
        cell.dataset.src = item.src;
        cell.title = `Ảnh ${item.idx}${item.error_code ? ` (${item.error_code})` : ''}`;
        const firstChild = cell.firstElementChild;
        const nextInner = buildThumbInner(item);
        if (firstChild && !firstChild.classList.contains('thumb-idx')) {
          firstChild.replaceWith(nextInner);
        } else {
          cell.insertBefore(nextInner, firstChild);
        }
      }
    }

    const currentAtPos = grid.children[pos] || null;
    if (currentAtPos !== cell) {
      grid.insertBefore(cell, currentAtPos);
    }
  });

  existingByIdx.forEach((cell, key) => {
    if (!keepKeys.has(key)) {
      cell.remove();
    }
  });

  return grid;
}

export function createThumbGrid({ jobId, images = [] } = {}) {
  const grid = el('div', { className: 'thumb-grid' });
  return patchThumbGrid(grid, { jobId, images });
}
