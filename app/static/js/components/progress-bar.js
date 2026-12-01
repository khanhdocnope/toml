/**
 * Progress bar component with done/total + failed segment and aria-live support
 */

import { el } from '../utils.js';

export function createProgressBar({ total = 0, done = 0, failed = 0, status = '' } = {}) {
  const tCount = Math.max(0, Number(total) || 0);
  const dCount = Math.max(0, Number(done) || 0);
  const fCount = Math.max(0, Number(failed) || 0);

  const okPct = tCount > 0 ? Math.min(100, (dCount / tCount) * 100) : 0;
  const errPct = tCount > 0 ? Math.min(100 - okPct, (fCount / tCount) * 100) : 0;
  const pctText = tCount > 0 ? `${Math.round(((dCount + fCount) / tCount) * 100)}%` : '0%';

  const fillOk = el('div', {
    className: `progress-fill-ok ${status === 'completed' ? 'progress-fill-done' : ''}`.trim(),
    style: `width:${okPct.toFixed(1)}%`,
  });

  const fillErr = fCount > 0
    ? el('div', {
        className: 'progress-fill-err',
        style: `width:${errPct.toFixed(1)}%`,
      })
    : null;

  const track = el('div', {
    className: 'progress-track',
    role: 'progressbar',
    'aria-valuemin': '0',
    'aria-valuemax': String(tCount),
    'aria-valuenow': String(dCount),
  }, [fillOk, fillErr]);

  const countLabel = el('span', {}, [
    `${dCount}/${tCount}`,
    fCount > 0 ? el('span', { style: 'color:var(--err-text); margin-left:6px;', text: `+${fCount} lỗi` }) : null,
  ]);

  const meta = el('div', { className: 'progress-meta', 'aria-live': 'polite' }, [
    countLabel,
    el('span', { text: pctText }),
  ]);

  return el('div', { className: 'progress-wrap' }, [track, meta]);
}
