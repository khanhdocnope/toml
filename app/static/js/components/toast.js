/**
 * Toast notification component
 */

import { el } from '../utils.js';

export function showToast({ type = 'info', title = '', message = '', duration = 3500, actionLabel = '', onAction = null } = {}) {
  const container = document.getElementById('toastContainer');
  if (!container) return;

  const variantClass =
    type === 'ok' ? 'toast-ok' :
    type === 'warn' ? 'toast-warn' :
    type === 'err' ? 'toast-err' : '';

  const closeBtn = el('button', {
    type: 'button',
    className: 'btn btn-ghost btn-icon',
    'aria-label': 'Đóng thông báo',
    text: '×',
  });

  const actionBtn = actionLabel && typeof onAction === 'function'
    ? el('button', {
        type: 'button',
        className: 'btn btn-primary btn-sm',
        style: 'margin-top:8px;',
        text: actionLabel,
        onClick: () => {
          dismiss();
          onAction();
        },
      })
    : null;

  const body = el('div', {}, [
    title ? el('div', { style: 'font-weight:600; margin-bottom:2px;', text: title }) : null,
    message ? el('div', { className: 'muted', text: message }) : null,
    actionBtn,
  ]);

  const toast = el('div', {
    className: `toast ${variantClass}`.trim(),
    role: 'status',
  }, [body, closeBtn]);

  function dismiss() {
    toast.remove();
  }
  closeBtn.addEventListener('click', dismiss);

  container.appendChild(toast);
  if (duration > 0) {
    setTimeout(dismiss, duration);
  }
}
