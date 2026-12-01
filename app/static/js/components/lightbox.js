/**
 * Lightbox modal for inspecting downloaded page thumbnails/images
 */

import { el } from '../utils.js';
import { t } from '../i18n.js';

let activeLightbox = null;

export function closeLightbox() {
  if (activeLightbox) {
    activeLightbox.cleanup();
    activeLightbox = null;
  }
}

export function openLightbox(items = [], startIndex = 0) {
  closeLightbox();
  if (!items || items.length === 0) return;

  let current = Math.max(0, Math.min(items.length - 1, startIndex));
  const prevFocus = document.activeElement;

  const img = el('img', { className: 'lightbox-img', alt: '' });
  const counter = el('span', { className: 'mono text-sm' });
  const btnPrev = el('button', {
    type: 'button',
    className: 'btn lightbox-nav lightbox-prev',
    'aria-label': 'Ảnh trước',
    text: '←',
  });
  const btnNext = el('button', {
    type: 'button',
    className: 'btn lightbox-nav lightbox-next',
    'aria-label': 'Ảnh sau',
    text: '→',
  });
  const btnClose = el('button', {
    type: 'button',
    className: 'btn btn-sm',
    text: t('common.close'),
  });

  function render() {
    const item = items[current];
    img.src = item.src;
    img.alt = `Ảnh ${item.idx}`;
    counter.textContent = `${current + 1} / ${items.length} (#${item.idx})`;
    btnPrev.disabled = current <= 0;
    btnNext.disabled = current >= items.length - 1;
  }

  function step(delta) {
    const next = current + delta;
    if (next >= 0 && next < items.length) {
      current = next;
      render();
    }
  }

  const onKeyDown = (e) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      closeLightbox();
    } else if (e.key === 'ArrowLeft') {
      e.preventDefault();
      step(-1);
    } else if (e.key === 'ArrowRight') {
      e.preventDefault();
      step(1);
    }
  };

  btnPrev.addEventListener('click', (e) => {
    e.stopPropagation();
    step(-1);
  });
  btnNext.addEventListener('click', (e) => {
    e.stopPropagation();
    step(1);
  });
  btnClose.addEventListener('click', () => closeLightbox());

  const backdrop = el('div', {
    className: 'lightbox-backdrop',
    role: 'dialog',
    'aria-modal': 'true',
    'aria-label': 'Xem ảnh',
  }, [
    el('div', { className: 'lightbox-topbar' }, [counter, btnClose]),
    btnPrev,
    img,
    btnNext,
  ]);

  backdrop.addEventListener('click', (e) => {
    if (e.target === backdrop) closeLightbox();
  });

  document.addEventListener('keydown', onKeyDown);
  document.body.appendChild(backdrop);
  render();
  btnClose.focus();

  activeLightbox = {
    cleanup: () => {
      document.removeEventListener('keydown', onKeyDown);
      backdrop.remove();
      if (prevFocus && typeof prevFocus.focus === 'function') {
        prevFocus.focus();
      }
    },
  };
}
