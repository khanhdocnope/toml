/**
 * View: Lịch sử (Combines finished jobs from /api/jobs and offline library from /api/library)
 */

import { api } from '../api.js';
import { t } from '../i18n.js';
import { getHistoryJobs, getState, setState } from '../store.js';
import { el, formatBytes, formatChapterLabel, formatDate, readerHref } from '../utils.js';
import { createStatusChip } from '../components/chip.js';
import { openModal } from '../components/modal.js';
import { showToast } from '../components/toast.js';
import { syncJobs } from '../events.js';

function mergeHistoryAndLibrary(historyJobs, libraryMangas) {
  const rows = [];
  const matchedLibKeys = new Set();

  const libIndex = new Map();
  for (const manga of libraryMangas || []) {
    for (const ch of manga.chapters || []) {
      const k1 = `${manga.id}::${ch.id}`.toLowerCase();
      const k2 = `${manga.title || manga.id}::${ch.title || ch.id}`.toLowerCase();
      libIndex.set(k1, { manga, ch });
      libIndex.set(k2, { manga, ch });
    }
  }

  for (const job of historyJobs || []) {
    const seriesTitle = job.series_title || job.manga_title || job.series_slug || 'Không rõ';
    const seriesSlug = job.series_slug || '';
    const chapSlug = job.chapter_slug || '';
    const chapTitle = formatChapterLabel(job);

    const k1 = `${seriesSlug}::${chapSlug}`.toLowerCase();
    const k2 = `${seriesTitle}::${chapTitle}`.toLowerCase();
    const libMatch = libIndex.get(k1) || libIndex.get(k2);
    if (libMatch) {
      matchedLibKeys.add(`${libMatch.manga.id}::${libMatch.ch.id}`.toLowerCase());
    }

    const exportsList = Array.isArray(job.exports) ? job.exports : [];
    const formats = Array.from(new Set([
      ...exportsList.map((ex) => String(ex.format || '').toLowerCase()).filter(Boolean),
      ...(libMatch?.ch?.formats || []),
    ]));
    const totalBytes = exportsList.reduce((acc, ex) => acc + (Number(ex.bytes) || 0), 0)
      || (libMatch?.ch?.files || []).reduce((acc, f) => acc + (Number(f.size) || 0), 0);

    rows.push({
      key: `job-${job.id}`,
      jobId: job.id,
      batchId: job.batch_id,
      seriesTitle,
      chapterTitle: chapTitle,
      date: job.finished_at || job.created_at,
      pagesCount: job.done_images || libMatch?.ch?.page_count || 0,
      totalImages: job.total_images || libMatch?.ch?.page_count || 0,
      sizeBytes: totalBytes,
      status: job.status,
      formats,
      files: libMatch?.ch?.files || [],
      outputDir: job.output_dir || null,
      mangaId: libMatch?.manga?.id || seriesSlug || null,
      chapterId: libMatch?.ch?.id || chapSlug || null,
      canReadOffline: Boolean(
        (libMatch?.manga?.id && libMatch?.ch?.id) ||
        (seriesSlug && chapSlug && (job.done_images || 0) > 0)
      ),
    });
  }

  for (const manga of libraryMangas || []) {
    for (const ch of manga.chapters || []) {
      const lk = `${manga.id}::${ch.id}`.toLowerCase();
      if (matchedLibKeys.has(lk)) continue;
      const files = ch.files || [];
      const sizeBytes = files.reduce((acc, f) => acc + (Number(f.size) || 0), 0);
      const formats = ch.formats || [];
      const hasReadable = formats.some((f) => f === 'folder' || f === 'cbz' || f === 'zip');

      rows.push({
        key: `lib-${lk}`,
        jobId: null,
        batchId: null,
        seriesTitle: manga.title || manga.id,
        chapterTitle: ch.title || ch.id,
        date: null,
        pagesCount: ch.page_count || 0,
        totalImages: ch.page_count || 0,
        sizeBytes,
        status: 'completed',
        formats,
        files,
        outputDir: manga.id,
        mangaId: manga.id,
        chapterId: ch.id,
        canReadOffline: hasReadable && (ch.page_count || 0) > 0,
        isLibraryOnly: true,
      });
    }
  }

  return rows;
}

export function mountHistoryView(container, { onNavigate } = {}) {
  let searchQuery = '';
  let statusFilter = 'all';
  let seriesFilter = 'all';

  async function refreshAll() {
    try {
      const [_, lib] = await Promise.all([
        syncJobs(),
        api.getLibrary().catch(() => []),
      ]);
      const mangas = Array.isArray(lib) ? lib : (lib?.mangas || []);
      setState({ library: mangas, libraryLoaded: true });
    } catch (err) {
      showToast({ type: 'err', message: err.message });
    }
  }

  function openReexportModal(row) {
    const selected = new Set(['cbz']);
    const box = el('div', { style: 'display:flex; flex-direction:column; gap:12px;' });
    if (row.status === 'partial') {
      box.appendChild(el('div', { className: 'alert-box warn', text: t('history.reexportPartialWarn') }));
    }
    const fmtWrap = el('div', { className: 'format-group' });
    ['cbz', 'pdf', 'zip'].forEach((fmt) => {
      const cb = el('input', { type: 'checkbox', checked: selected.has(fmt) });
      cb.addEventListener('change', () => {
        if (cb.checked) selected.add(fmt);
        else selected.delete(fmt);
      });
      fmtWrap.appendChild(
        el('label', { className: `format-check ${selected.has(fmt) ? 'checked' : ''}`.trim() }, [
          cb,
          el('span', { text: fmt.toUpperCase() }),
        ])
      );
    });
    box.appendChild(fmtWrap);

    openModal({
      title: t('history.reexportModalTitle'),
      content: box,
      confirmText: t('history.reexport'),
      onConfirm: async () => {
        const fmts = Array.from(selected);
        if (fmts.length === 0) return false;
        try {
          await api.exportJob(row.jobId, fmts, row.status === 'partial');
          showToast({ type: 'ok', message: `Đã bắt đầu xuất ${fmts.join(', ').toUpperCase()}` });
          await refreshAll();
        } catch (err) {
          showToast({ type: 'err', message: err.message });
        }
      },
    });
  }

  function openDeleteModal(row) {
    let deleteFiles = false;
    const cb = el('input', { type: 'checkbox' });
    cb.addEventListener('change', () => {
      deleteFiles = cb.checked;
    });

    const content = el('div', { style: 'display:flex; flex-direction:column; gap:12px;' }, [
      el('p', { text: t('history.deleteModalMsg', { name: `${row.seriesTitle} › ${row.chapterTitle}` }) }),
      el('label', { className: 'toggle-row', style: 'justify-content:flex-start; gap:8px; cursor:pointer;' }, [
        cb,
        el('span', { className: 'text-sm', text: t('history.deleteFilesLabel') }),
      ]),
    ]);

    openModal({
      title: t('history.deleteModalTitle'),
      content,
      confirmText: t('history.delete'),
      danger: true,
      onConfirm: async () => {
        try {
          await api.deleteJob(row.jobId, deleteFiles);
          showToast({ type: 'ok', message: 'Đã xoá khỏi lịch sử.' });
          await refreshAll();
        } catch (err) {
          showToast({ type: 'err', message: err.message });
        }
      },
    });
  }

  function render() {
    const activeSearch = document.activeElement?.id === 'historySearchInput'
      ? { start: document.activeElement.selectionStart, end: document.activeElement.selectionEnd }
      : null;

    const state = getState();
    const allRows = mergeHistoryAndLibrary(getHistoryJobs(state), state.library);
    const seriesNames = Array.from(new Set(allRows.map((r) => r.seriesTitle))).sort();

    const filtered = allRows.filter((row) => {
      if (seriesFilter !== 'all' && row.seriesTitle !== seriesFilter) return false;
      if (statusFilter !== 'all') {
        if (statusFilter === 'failed' && row.status !== 'failed' && row.status !== 'cancelled') return false;
        if (statusFilter !== 'failed' && row.status !== statusFilter) return false;
      }
      if (searchQuery.trim()) {
        const q = searchQuery.trim().toLowerCase();
        if (!row.seriesTitle.toLowerCase().includes(q) && !row.chapterTitle.toLowerCase().includes(q)) {
          return false;
        }
      }
      return true;
    });

    container.innerHTML = '';

    container.appendChild(
      el('div', { className: 'view-header' }, [
        el('div', {}, [
          el('h1', { className: 'view-title', text: t('history.title') }),
          el('p', { className: 'view-subtitle', text: t('history.subtitle') }),
        ]),
        el('button', {
          type: 'button',
          className: 'btn btn-sm',
          text: t('common.refresh'),
          onClick: refreshAll,
        }),
      ])
    );

    const searchInput = el('input', {
      id: 'historySearchInput',
      type: 'search',
      className: 'input',
      value: searchQuery,
      placeholder: t('history.searchPlaceholder'),
      'aria-label': t('history.searchPlaceholder'),
      style: 'min-width:220px;',
    });
    searchInput.addEventListener('input', (e) => {
      searchQuery = e.target.value;
      renderTableOnly();
    });

    const seriesSelect = el('select', { className: 'select', 'aria-label': t('history.filterAllSeries') }, [
      el('option', { value: 'all', text: t('history.filterAllSeries') }),
      ...seriesNames.map((name) => el('option', { value: name, text: name, selected: seriesFilter === name })),
    ]);
    seriesSelect.addEventListener('change', (e) => {
      seriesFilter = e.target.value;
      render();
    });

    const statusSelect = el('select', { className: 'select', 'aria-label': t('history.filterAll') }, [
      el('option', { value: 'all', text: t('history.filterAll'), selected: statusFilter === 'all' }),
      el('option', { value: 'completed', text: t('history.filterCompleted'), selected: statusFilter === 'completed' }),
      el('option', { value: 'partial', text: t('history.filterPartial'), selected: statusFilter === 'partial' }),
      el('option', { value: 'failed', text: t('history.filterFailed'), selected: statusFilter === 'failed' }),
    ]);
    statusSelect.addEventListener('change', (e) => {
      statusFilter = e.target.value;
      render();
    });

    container.appendChild(
      el('div', { className: 'history-filters' }, [
        searchInput,
        el('div', { className: 'history-filters-selects' }, [seriesSelect, statusSelect]),
        el('span', { className: 'mono text-sm muted', text: `${filtered.length} mục` }),
      ])
    );

    const tableHolder = el('div');
    container.appendChild(tableHolder);

    function renderTableOnly() {
      const q = searchQuery.trim().toLowerCase();
      const visible = allRows.filter((row) => {
        if (seriesFilter !== 'all' && row.seriesTitle !== seriesFilter) return false;
        if (statusFilter !== 'all') {
          if (statusFilter === 'failed' && row.status !== 'failed' && row.status !== 'cancelled') return false;
          if (statusFilter !== 'failed' && row.status !== statusFilter) return false;
        }
        if (q && !row.seriesTitle.toLowerCase().includes(q) && !row.chapterTitle.toLowerCase().includes(q)) return false;
        return true;
      });

      tableHolder.innerHTML = '';

      if (visible.length === 0) {
        tableHolder.appendChild(
          el('div', { className: 'empty-state' }, [
            el('div', { style: 'font-weight:600; color:var(--text); margin-bottom:6px;', text: t('history.emptyTitle') }),
            el('p', { className: 'text-sm', text: t('history.emptyDesc') }),
          ])
        );
        return;
      }

      const tbody = el('tbody');
      visible.forEach((row) => {
        const formatChips = row.formats.length > 0
          ? row.formats.map((f) => el('span', { className: 'chip chip-mono', text: f.toUpperCase() }))
          : [el('span', { className: 'muted text-sm', text: '—' })];

        let primaryReadEl = null;
        const extraActions = [];
        const menuItems = [];

        const addMenuAction = (label, onSelect, { href = null, download = null, danger = false } = {}) => {
          if (href) {
            const a = el('a', {
              className: `row-menu-item ${danger ? 'row-menu-item-danger' : ''}`.trim(),
              href,
              text: label,
            });
            if (download !== null) a.setAttribute('download', download);
            menuItems.push(a);
          } else {
            menuItems.push(
              el('button', {
                type: 'button',
                className: `row-menu-item ${danger ? 'row-menu-item-danger' : ''}`.trim(),
                text: label,
                onClick: () => {
                  dropdown.classList.add('hidden');
                  onSelect();
                },
              })
            );
          }
        };

        if (row.canReadOffline && row.mangaId && row.chapterId) {
          primaryReadEl = el('a', {
            className: 'btn btn-primary btn-sm',
            href: readerHref(row.mangaId, row.chapterId),
            text: t('history.readOffline'),
          });
        }

        if (row.outputDir) {
          const openFn = async () => {
            try {
              await api.openFolder(row.outputDir);
            } catch (err) {
              showToast({ type: 'err', message: err.message });
            }
          };
          extraActions.push(el('button', { type: 'button', className: 'btn btn-sm', text: t('history.openFolder'), onClick: openFn }));
          addMenuAction(t('history.openFolder'), openFn);
        }

        if (row.jobId != null) {
          const dlFormats = row.formats.filter((f) => ['cbz', 'pdf', 'zip'].includes(f));
          const listToOffer = dlFormats.length > 0 ? dlFormats : (row.status === 'completed' ? ['cbz'] : []);
          listToOffer.forEach((fmt) => {
            const dlLabel = t('history.downloadFormat', { fmt: fmt.toUpperCase() });
            const dlUrl = api.downloadJobUrl(row.jobId, fmt);
            extraActions.push(el('a', { className: 'btn btn-sm', href: dlUrl, download: '', text: dlLabel }));
            addMenuAction(dlLabel, null, { href: dlUrl, download: '' });
          });

          if (row.status === 'completed' || row.status === 'partial') {
            const reexpFn = () => openReexportModal(row);
            extraActions.push(el('button', { type: 'button', className: 'btn btn-sm', text: t('history.reexport'), onClick: reexpFn }));
            addMenuAction(t('history.reexport'), reexpFn);
          }

          if (row.batchId != null && row.status === 'completed') {
            const mergeFn = async () => {
              try {
                const res = await api.exportMergedBatch(row.batchId, ['cbz']);
                showToast({ type: 'ok', message: t('history.mergeSuccess') });
                if (res?.download_url) {
                  const a = document.createElement('a');
                  a.href = res.download_url;
                  a.setAttribute('download', '');
                  document.body.appendChild(a);
                  a.click();
                  a.remove();
                }
                await refreshAll();
              } catch (err) {
                showToast({ type: 'err', message: err.message });
              }
            };
            extraActions.push(el('button', { type: 'button', className: 'btn btn-sm', text: t('history.mergeExport'), onClick: mergeFn }));
            addMenuAction(t('history.mergeExport'), mergeFn);
          }

          const retryFn = async () => {
            try {
              await api.retryJob(row.jobId);
              showToast({ type: 'ok', message: 'Đã đưa chapter vào hàng đợi tải lại.' });
              await syncJobs();
              if (onNavigate) onNavigate('queue');
            } catch (err) {
              showToast({ type: 'err', message: err.message });
            }
          };
          extraActions.push(el('button', { type: 'button', className: 'btn btn-sm', text: t('history.retry'), onClick: retryFn }));
          addMenuAction(t('history.retry'), retryFn);

          const delFn = () => openDeleteModal(row);
          extraActions.push(el('button', { type: 'button', className: 'btn btn-ghost btn-sm btn-danger-text', text: t('history.delete'), onClick: delFn }));
          addMenuAction(t('history.delete'), delFn, { danger: true });
        } else {
          (row.files || [])
            .filter((f) => ['cbz', 'pdf', 'zip'].includes(String(f.format || '').toLowerCase()))
            .forEach((f) => {
              const dlLabel = t('history.downloadFormat', { fmt: String(f.format).toUpperCase() });
              extraActions.push(el('a', { className: 'btn btn-sm', href: f.path, download: f.name || '', text: dlLabel }));
              addMenuAction(dlLabel, null, { href: f.path, download: f.name || '' });
            });
        }

        const dropdown = el('div', { className: 'row-menu-dropdown hidden' }, menuItems);
        const menuWrap = menuItems.length > 0
          ? el('div', { className: 'row-menu-wrap' }, [
              el('button', {
                type: 'button',
                className: 'btn btn-sm',
                'aria-haspopup': 'true',
                text: `${t('history.moreActions')} ⋯`,
                onClick: (e) => {
                  e.stopPropagation();
                  const wasHidden = dropdown.classList.contains('hidden');
                  document.querySelectorAll('.row-menu-dropdown').forEach((d) => d.classList.add('hidden'));
                  if (wasHidden) dropdown.classList.remove('hidden');
                },
              }),
              dropdown,
            ])
          : null;

        const libLink = row.mangaId
          ? el('a', {
              className: 'history-lib-link',
              href: `#library?manga=${encodeURIComponent(row.mangaId)}`,
              text: t('history.viewInLibrary'),
            })
          : null;

        tbody.appendChild(
          el('tr', {}, [
            el('td', { className: 'history-primary-cell' }, [
              el('div', { className: 'history-series-cell' }, [
                el('span', { text: row.seriesTitle }),
                row.isLibraryOnly ? el('span', { className: 'chip', text: t('history.libraryBadge') }) : null,
                libLink,
              ]),
            ]),
            el('td', { 'data-label': t('history.colChapter'), text: row.chapterTitle }),
            el('td', { 'data-label': t('history.colDate'), className: 'mono text-sm muted', text: formatDate(row.date) }),
            el('td', { 'data-label': t('history.colPages'), className: 'mono text-sm', text: row.totalImages ? `${row.pagesCount}/${row.totalImages}` : String(row.pagesCount || '—') }),
            el('td', { 'data-label': t('history.colSize'), className: 'mono text-sm muted', text: formatBytes(row.sizeBytes) }),
            el('td', { 'data-label': t('history.colStatus') }, [createStatusChip(row.status)]),
            el('td', { 'data-label': t('history.colFormats') }, [el('div', { className: 'toolbar-cluster' }, formatChips)]),
            el('td', {}, [
              el('div', { className: 'row-actions' }, [
                primaryReadEl,
                el('div', { className: 'row-actions row-actions-desktop-extra' }, extraActions),
                menuWrap,
              ]),
            ]),
          ])
        );
      });

      const table = el('table', { className: 'data-table history-table' }, [
        el('thead', {}, [
          el('tr', {}, [
            el('th', { text: t('history.colSeries') }),
            el('th', { text: t('history.colChapter') }),
            el('th', { text: t('history.colDate') }),
            el('th', { text: t('history.colPages') }),
            el('th', { text: t('history.colSize') }),
            el('th', { text: t('history.colStatus') }),
            el('th', { text: t('history.colFormats') }),
            el('th', { text: t('history.colActions') }),
          ]),
        ]),
        tbody,
      ]);

      tableHolder.appendChild(el('div', { className: 'panel history-table-wrap' }, [table]));
    }

    renderTableOnly();
    if (activeSearch) {
      searchInput.focus();
      if (activeSearch.start != null && activeSearch.end != null) {
        searchInput.setSelectionRange(activeSearch.start, activeSearch.end);
      }
    }
  }

  document.addEventListener('click', () => {
    document.querySelectorAll('.row-menu-dropdown').forEach((d) => d.classList.add('hidden'));
  });

  let lastHistorySig = null;

  function computeHistorySig(state) {
    const hist = Array.isArray(state.history) ? state.history : [];
    const jobs = Array.isArray(state.jobs) ? state.jobs : [];
    const hSig = hist.map((h) => `${h.id}:${h.status || ''}:${h.title || ''}`).join('|');
    const jSig = jobs.map((j) => `${j.id}:${j.status}:${j.done_images}:${j.failed_images}`).join('|');
    return `${state.historyLoaded ? 1 : 0}|${hSig}|${jSig}`;
  }

  if (!getState().libraryLoaded) {
    refreshAll();
  }
  lastHistorySig = computeHistorySig(getState());
  render();
  return {
    update: (state) => {
      const nextSig = computeHistorySig(state);
      if (nextSig !== lastHistorySig) {
        lastHistorySig = nextSig;
        render();
      }
    },
  };
}
