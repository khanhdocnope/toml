/**
 * Toast notification component
 */

import { el } from '../utils.js';

export function showToast({ type = 'info', title = '', message = '', duration = 3500 } = {}) {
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

  const body = el('div', {}, [
    title ? el('div', { style: 'font-weight:600; margin-bottom:2px;', text: title }) : null,
    message ? el('div', { className: 'muted', text: message }) : null,
  ]);

  const toast = el('div', {
    className: `toast ${variantClass}`.trim(),
    role: 'status',
  }, [body, closeBtn]);

  const dismiss = () => {
    toast.remove();
  };
  closeBtn.addEventListener('click', dismiss);

  container.appendChild(toast);
  if (duration > 0) {
    setTimeout(dismiss, duration);
  }
}
