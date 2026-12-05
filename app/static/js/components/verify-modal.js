/**
 * In-window Cloudflare verification modal hosting an embedded WebView2 child view.
 */

import { el } from '../utils.js';

function measureBounds(slot) {
  const rect = slot.getBoundingClientRect();
  return {
    x: Math.max(0, rect.left),
    y: Math.max(0, rect.top),
    width: Math.max(240, rect.width),
    height: Math.max(180, rect.height),
    dpr: window.devicePixelRatio || 1,
  };
}

export async function runInAppVerifyModal(url, timeoutSec, requestFn) {
  const existing = document.getElementById('cf-verify-backdrop');
  if (existing) existing.remove();

  let domainLabel = url;
  try {
    domainLabel = new URL(url).hostname || url;
  } catch {
    // keep raw url
  }

  const slot = el('div', { className: 'verify-webview-slot', id: 'cf-verify-slot' });
  const btnFinish = el('button', {
    type: 'button',
    className: 'btn btn-sm btn-primary',
    text: 'Hoàn tất & Lưu cookies',
    onClick: async () => {
      btnFinish.disabled = true;
      try {
        await requestFn('/api/cookies/verify-browser/finish', { method: 'POST' });
      } catch {
        btnFinish.disabled = false;
      }
    },
  });

  const btnCancel = el('button', {
    type: 'button',
    className: 'btn btn-sm',
    text: 'Huỷ / Đóng',
    onClick: async () => {
      btnCancel.disabled = true;
      try {
        await requestFn('/api/cookies/verify-browser/cancel', { method: 'POST' });
      } catch {
        // ignore
      }
    },
  });

  const dialog = el('div', {
    className: 'modal-dialog verify-modal-dialog',
    role: 'dialog',
    'aria-modal': 'true',
    'aria-label': `Xác minh Cloudflare — ${domainLabel}`,
  }, [
    el('div', { className: 'modal-header verify-modal-header' }, [
      el('div', { className: 'verify-modal-title-wrap' }, [
        el('h3', { className: 'modal-title', text: `Xác minh: ${domainLabel}` }),
        el('div', {
          className: 'text-sm muted',
          text: 'Thao tác trực tiếp bên dưới. Cửa sổ sẽ tự đóng khi nhận đủ cookie.',
        }),
      ]),
      el('div', { className: 'toolbar-cluster' }, [btnFinish, btnCancel]),
    ]),
    slot,
  ]);

  const backdrop = el('div', {
    className: 'modal-backdrop verify-modal-backdrop',
    id: 'cf-verify-backdrop',
  }, [dialog]);

  document.body.appendChild(backdrop);

  await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));

  let syncTimer = null;
  let closed = false;
  const syncBounds = () => {
    if (closed) return;
    clearTimeout(syncTimer);
    syncTimer = setTimeout(() => {
      if (closed) return;
      requestFn('/api/cookies/verify-browser/bounds', {
        method: 'POST',
        body: JSON.stringify(measureBounds(slot)),
      }).catch(() => {});
    }, 60);
  };

  let observer = null;
  if (typeof ResizeObserver !== 'undefined') {
    observer = new ResizeObserver(syncBounds);
    observer.observe(slot);
  }
  window.addEventListener('resize', syncBounds);

  const onKeyDown = (e) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      btnCancel.click();
    }
  };
  document.addEventListener('keydown', onKeyDown);

  try {
    return await requestFn('/api/cookies/verify-browser', {
      method: 'POST',
      body: JSON.stringify({
        url,
        timeout_sec: timeoutSec,
        bounds: measureBounds(slot),
      }),
    });
  } finally {
    closed = true;
    clearTimeout(syncTimer);
    if (observer) observer.disconnect();
    window.removeEventListener('resize', syncBounds);
    document.removeEventListener('keydown', onKeyDown);
    backdrop.remove();
  }
}
