/**
 * Accessible modal dialog component
 */

import { el } from '../utils.js';
import { t } from '../i18n.js';

let activeBackdrop = null;

export function closeModal() {
  if (activeBackdrop) {
    activeBackdrop.remove();
    activeBackdrop = null;
  }
}

export function openModal({
  title = '',
  content = null,
  confirmText = t('common.confirm'),
  cancelText = t('common.cancel'),
  danger = false,
  hideCancel = false,
  dialogClass = '',
  onConfirm = null,
} = {}) {
  closeModal();

  const previousFocus = document.activeElement;

  const closeAndRestore = () => {
    closeModal();
    document.removeEventListener('keydown', onKeyDown);
    if (previousFocus && typeof previousFocus.focus === 'function') {
      previousFocus.focus();
    }
  };

  const onKeyDown = (e) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      closeAndRestore();
    }
  };
  document.addEventListener('keydown', onKeyDown);

  const btnClose = el('button', {
    type: 'button',
    className: 'btn btn-ghost btn-icon',
    'aria-label': t('common.close'),
    text: '×',
    onClick: closeAndRestore,
  });

  const btnCancel = hideCancel
    ? null
    : el('button', {
        type: 'button',
        className: 'btn',
        text: cancelText,
        onClick: closeAndRestore,
      });

  const btnConfirm = onConfirm
    ? el('button', {
        type: 'button',
        className: `btn ${danger ? 'btn-danger' : 'btn-primary'}`,
        text: confirmText,
        onClick: async () => {
          btnConfirm.disabled = true;
          try {
            const shouldClose = await onConfirm();
            if (shouldClose !== false) closeAndRestore();
          } finally {
            btnConfirm.disabled = false;
          }
        },
      })
    : null;

  const bodyNode = el('div', { className: 'modal-body' });
  if (typeof content === 'string') {
    bodyNode.textContent = content;
  } else if (content instanceof Node) {
    bodyNode.appendChild(content);
  }

  const dialog = el('div', {
    className: `modal-dialog ${dialogClass}`.trim(),
    role: 'dialog',
    'aria-modal': 'true',
    'aria-label': title,
  }, [
    el('div', { className: 'modal-header' }, [
      el('h3', { className: 'modal-title', text: title }),
      btnClose,
    ]),
    bodyNode,
    el('div', { className: 'modal-footer' }, [btnCancel, btnConfirm]),
  ]);

  const backdrop = el('div', { className: 'modal-backdrop' }, [dialog]);
  backdrop.addEventListener('click', (e) => {
    if (e.target === backdrop) closeAndRestore();
  });

  document.body.appendChild(backdrop);
  activeBackdrop = backdrop;

  const focusTarget = btnConfirm || btnCancel || btnClose;
  focusTarget.focus();

  return { close: closeAndRestore };
}
