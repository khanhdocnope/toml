/**
 * Chapter selection table with toolbar:
 * Select All, Deselect All, Select From-To, Only Unread/Not-downloaded, Reverse Order, Search
 */

import { el, formatDate, getChapterNum } from '../utils.js';
import { t } from '../i18n.js';

export function createChapterTable({
  chapters = [],
  selectedKeys = new Set(),
  onSelectionChange = () => {},
} = {}) {
  let reversed = false;
  let onlyNotDownloaded = false;
  let searchQuery = '';
  let lastClickedIndex = null;

  const keyOf = (ch, idx) => String(ch.url || ch.id || idx);

  const root = el('div');

  const inputFrom = el('input', {
    type: 'number',
    step: 'any',
    className: 'input',
    placeholder: t('add.rangeFrom'),
    'aria-label': t('add.rangeFrom'),
  });
  const inputTo = el('input', {
    type: 'number',
    step: 'any',
    className: 'input',
    placeholder: t('add.rangeTo'),
    'aria-label': t('add.rangeTo'),
  });

  const btnOnlyUnread = el('button', {
    type: 'button',
    className: 'btn btn-sm',
    'aria-pressed': 'false',
    text: t('add.onlyUnread'),
  });

  const btnReverse = el('button', {
    type: 'button',
    className: 'btn btn-sm',
    'aria-pressed': 'false',
    text: t('add.reverseOrder'),
  });

  const searchInput = el('input', {
    type: 'search',
    className: 'input',
    placeholder: t('add.searchPlaceholder'),
    'aria-label': t('add.searchPlaceholder'),
    style: 'min-width:190px;',
  });

  const headerCheckbox = el('input', {
    type: 'checkbox',
    'aria-label': t('add.selectAll'),
  });

  const tbody = el('tbody');

  function getFilteredList() {
    const base = reversed ? [...chapters].reverse() : [...chapters];
    const q = searchQuery.trim().toLowerCase();
    return base.filter((ch) => {
      if (onlyNotDownloaded && ch.downloaded) return false;
      if (!q) return true;
      const numStr = String(getChapterNum(ch) ?? '');
      const titleStr = String(ch.title || '').toLowerCase();
      return numStr.includes(q) || titleStr.includes(q);
    });
  }

  function renderRows() {
    const visible = getFilteredList();
    tbody.innerHTML = '';

    if (visible.length === 0) {
      tbody.appendChild(
        el('tr', {}, [
          el('td', {
            colSpan: 5,
            className: 'muted',
            style: 'text-align:center; padding:24px;',
            text: t('add.noChaptersMatch'),
          }),
        ])
      );
      headerCheckbox.checked = false;
      headerCheckbox.indeterminate = false;
      return;
    }

    let selectedVisible = 0;

    visible.forEach((ch, visibleIdx) => {
      const k = keyOf(ch, visibleIdx);
      const isSelected = selectedKeys.has(k);
      if (isSelected) selectedVisible += 1;

      const cb = el('input', {
        type: 'checkbox',
        checked: isSelected,
        'aria-label': ch.title || `Chapter ${getChapterNum(ch) ?? visibleIdx + 1}`,
      });

      const toggleRow = (shiftKey) => {
        const nextChecked = !selectedKeys.has(k);
        if (shiftKey && lastClickedIndex !== null) {
          const start = Math.min(lastClickedIndex, visibleIdx);
          const end = Math.max(lastClickedIndex, visibleIdx);
          for (let i = start; i <= end; i += 1) {
            const targetKey = keyOf(visible[i], i);
            if (nextChecked) selectedKeys.add(targetKey);
            else selectedKeys.delete(targetKey);
          }
        } else {
          if (nextChecked) selectedKeys.add(k);
          else selectedKeys.delete(k);
        }
        lastClickedIndex = visibleIdx;
        onSelectionChange(selectedKeys);
        renderRows();
      };

      cb.addEventListener('click', (e) => {
        e.stopPropagation();
        toggleRow(e.shiftKey);
      });

      const num = getChapterNum(ch);
      const uploadDate = ch.upload_date ? formatDate(ch.upload_date) : '—';
      const statusCell = ch.downloaded
        ? el('span', { className: 'chip chip-ok', text: t('add.statusDownloaded') })
        : el('span', { className: 'muted text-sm', text: t('add.statusNotDownloaded') });

      const tr = el('tr', {
        className: `${isSelected ? 'is-selected' : ''} ${ch.downloaded ? 'is-downloaded' : ''}`.trim(),
        tabIndex: '0',
      }, [
        el('td', { className: 'col-check' }, [cb]),
        el('td', { className: 'mono', text: num !== null ? String(num) : '—' }),
        el('td', { text: ch.title || (num !== null ? `Chapter ${num}` : '—') }),
        el('td', { className: 'mono text-sm muted', text: uploadDate }),
        el('td', {}, [statusCell]),
      ]);

      tr.addEventListener('click', (e) => {
        toggleRow(e.shiftKey);
      });
      tr.addEventListener('keydown', (e) => {
        if (e.key === ' ' || e.key === 'Enter') {
          e.preventDefault();
          toggleRow(e.shiftKey);
        }
      });

      tbody.appendChild(tr);
    });

    headerCheckbox.checked = selectedVisible > 0 && selectedVisible === visible.length;
    headerCheckbox.indeterminate = selectedVisible > 0 && selectedVisible < visible.length;
  }

  headerCheckbox.addEventListener('change', () => {
    const visible = getFilteredList();
    if (headerCheckbox.checked) {
      visible.forEach((ch, idx) => selectedKeys.add(keyOf(ch, idx)));
    } else {
      visible.forEach((ch, idx) => selectedKeys.delete(keyOf(ch, idx)));
    }
    onSelectionChange(selectedKeys);
    renderRows();
  });

  const btnSelectAll = el('button', {
    type: 'button',
    className: 'btn btn-sm',
    text: t('add.selectAll'),
    onClick: () => {
      getFilteredList().forEach((ch, idx) => selectedKeys.add(keyOf(ch, idx)));
      onSelectionChange(selectedKeys);
      renderRows();
    },
  });

  const btnDeselectAll = el('button', {
    type: 'button',
    className: 'btn btn-sm',
    text: t('add.deselectAll'),
    onClick: () => {
      selectedKeys.clear();
      onSelectionChange(selectedKeys);
      renderRows();
    },
  });

  const applyRange = () => {
    const fromVal = inputFrom.value !== '' ? Number(inputFrom.value) : null;
    const toVal = inputTo.value !== '' ? Number(inputTo.value) : null;
    if (fromVal === null && toVal === null) return;
    const min = fromVal !== null && toVal !== null ? Math.min(fromVal, toVal) : (fromVal ?? -Infinity);
    const max = fromVal !== null && toVal !== null ? Math.max(fromVal, toVal) : (toVal ?? Infinity);

    chapters.forEach((ch, idx) => {
      const num = getChapterNum(ch);
      const numeric = typeof num === 'number' ? num : idx + 1;
      if (numeric >= min && numeric <= max) {
        selectedKeys.add(keyOf(ch, idx));
      }
    });
    onSelectionChange(selectedKeys);
    renderRows();
  };

  const btnRange = el('button', {
    type: 'button',
    className: 'btn btn-sm',
    text: t('add.applyRange'),
    onClick: applyRange,
  });

  btnOnlyUnread.addEventListener('click', () => {
    onlyNotDownloaded = !onlyNotDownloaded;
    btnOnlyUnread.classList.toggle('btn-primary', onlyNotDownloaded);
    btnOnlyUnread.setAttribute('aria-pressed', String(onlyNotDownloaded));
    renderRows();
  });

  btnReverse.addEventListener('click', () => {
    reversed = !reversed;
    btnReverse.classList.toggle('btn-primary', reversed);
    btnReverse.setAttribute('aria-pressed', String(reversed));
    renderRows();
  });

  searchInput.addEventListener('input', (e) => {
    searchQuery = e.target.value;
    renderRows();
  });

  const toolbar = el('div', { className: 'table-toolbar' }, [
    el('div', { className: 'toolbar-cluster' }, [
      btnSelectAll,
      btnDeselectAll,
      el('div', { className: 'range-box' }, [inputFrom, el('span', { className: 'muted', text: '–' }), inputTo, btnRange]),
      btnOnlyUnread,
      btnReverse,
    ]),
    el('div', { className: 'toolbar-cluster' }, [searchInput]),
  ]);

  const table = el('table', { className: 'data-table' }, [
    el('thead', {}, [
      el('tr', {}, [
        el('th', { className: 'col-check' }, [headerCheckbox]),
        el('th', { text: t('add.colNumber') }),
        el('th', { text: t('add.colTitle') }),
        el('th', { text: t('add.colDate') }),
        el('th', { text: t('add.colStatus') }),
      ]),
    ]),
    tbody,
  ]);

  root.appendChild(toolbar);
  root.appendChild(el('div', { className: 'table-scroll' }, [table]));

  renderRows();
  return root;
}
