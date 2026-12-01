/**
 * Status & mode chips
 */

import { el } from '../utils.js';
import { statusLabel, t } from '../i18n.js';

const STATUS_VARIANT = {
  queued: '',
  resolving: 'chip-accent',
  downloading: 'chip-accent',
  exporting: 'chip-accent',
  completed: 'chip-ok',
  partial: 'chip-warn',
  failed: 'chip-err',
  paused: 'chip-warn',
  cancelled: '',
  done: 'chip-ok',
  pending: '',
  skipped: '',
};

export function createStatusChip(status) {
  const variant = STATUS_VARIANT[status] || '';
  return el('span', {
    className: `chip ${variant}`.trim(),
    text: statusLabel(status),
  });
}

export function createModeChip(mode) {
  if (!mode) return null;
  const isBrowser = String(mode).toLowerCase() === 'playwright';
  return el('span', {
    className: `chip chip-mono ${isBrowser ? 'chip-warn' : ''}`.trim(),
    text: isBrowser ? t('queue.modePlaywright') : t('queue.modeHttp'),
  });
}

export function createReadingModeChip(readingMode) {
  const label =
    readingMode === 'vertical'
      ? t('add.readingModeVertical')
      : readingMode === 'paged'
        ? t('add.readingModePaged')
        : t('add.readingModeUnknown');
  return el('span', {
    className: 'chip chip-accent',
    text: label,
  });
}
