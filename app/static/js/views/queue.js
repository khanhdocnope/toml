/**
 * View: Hàng đợi (Queue + Right Detail Panel with Thumb Grid, Lightbox, Failed Images, Logs)
 */

import { api } from '../api.js';
import { t } from '../i18n.js';
import { getQueueJobs, getState, RUNNING_JOB_STATUSES, setState } from '../store.js';
import { el, formatChapterLabel, readerHref } from '../utils.js';
import { createModeChip, createReadingModeChip, createStatusChip } from '../components/chip.js';
import { createProgressBar } from '../components/progress-bar.js';
import { createThumbGrid, patchThumbGrid } from '../components/thumb-grid.js';
import { showToast } from '../components/toast.js';
import { syncJobs } from '../events.js';

export function mountQueueView(container, { onNavigate } = {}) {
  let draggingJobId = null;
  let renderedDetailJobId = null;
  let detailRefs = null;
  let workspaceRefs = null;

  async function selectJob(jobId) {
    if (jobId == null) {
      setState({ selectedJobId: null, selectedJobDetail: null });
      return;
    }
    setState({ selectedJobId: jobId });
    try {
      const detail = await api.getJob(jobId, 2000, 0);
      setState({ selectedJobDetail: detail });
    } catch (err) {
      showToast({ type: 'err', message: err.message });
    }
  }

  async function moveJob(jobId, delta) {
    const queue = getQueueJobs();
    const idx = queue.findIndex((j) => String(j.id) === String(jobId));
    const targetIdx = idx + delta;
    if (idx < 0 || targetIdx < 0 || targetIdx >= queue.length) return;

    const reordered = queue.slice();
    const [moved] = reordered.splice(idx, 1);
    reordered.splice(targetIdx, 0, moved);
    const ids = reordered.map((j) => j.id);

    try {
      await api.reorderJobs(ids);
      await syncJobs();
    } catch (err) {
      showToast({ type: 'err', message: err.message });
    }
  }

  async function handleReorderDrop(targetJobId) {
    if (draggingJobId == null || String(draggingJobId) === String(targetJobId)) return;
    const queue = getQueueJobs();
    const fromIdx = queue.findIndex((j) => String(j.id) === String(draggingJobId));
    const toIdx = queue.findIndex((j) => String(j.id) === String(targetJobId));
    if (fromIdx < 0 || toIdx < 0) return;

    const reordered = queue.slice();
    const [moved] = reordered.splice(fromIdx, 1);
    reordered.splice(toIdx, 0, moved);
    try {
      await api.reorderJobs(reordered.map((j) => j.id));
      await syncJobs();
    } catch (err) {
      showToast({ type: 'err', message: err.message });
    }
  }

  function mergeJobLogs(activeLogs, liveLogs) {
    const out = [];
    const seen = new Set();
    [...(Array.isArray(activeLogs) ? activeLogs : []), ...(Array.isArray(liveLogs) ? liveLogs : [])].forEach((entry) => {
      const key = typeof entry === 'string'
        ? entry
        : `${entry.time || ''}|${entry.level || ''}|${entry.message || ''}`;
      if (!seen.has(key)) {
        seen.add(key);
        out.push(entry);
      }
    });
    return out;
  }

  function renderDetailPanel(job, detail) {
    const active = detail && String(detail.id) === String(job.id) ? detail : job;
    const images = active.images || [];
    const failedImages = images.filter((img) => img.status === 'failed');
    const logs = mergeJobLogs(active.logs, getState().jobLogs[String(job.id)]);

    const seriesTitle = active.series_title || active.manga_title || '';
    const chapTitle = formatChapterLabel(active);
    const mangaId = active.series_slug || active.manga_id || '';
    const chapterId = active.chapter_slug || active.chapter_id || '';

    const btnClose = el('button', {
      type: 'button',
      className: 'btn btn-ghost btn-icon',
      'aria-label': t('queue.closeDetail'),
      text: '×',
      onClick: () => selectJob(null),
    });

    const actionButtons = [];
    if (active.status === 'paused') {
      actionButtons.push(
        el('button', {
          type: 'button',
          className: 'btn btn-primary btn-sm',
          text: t('queue.resume'),
          onClick: async () => {
            await api.resumeJob(active.id);
            await syncJobs();
          },
        })
      );
    } else if (['queued', 'resolving', 'downloading', 'exporting'].includes(active.status)) {
      actionButtons.push(
        el('button', {
          type: 'button',
          className: 'btn btn-sm',
          text: t('queue.pause'),
          onClick: async () => {
            await api.pauseJob(active.id);
            await syncJobs();
          },
        })
      );
    }

    if ((active.failed_images || 0) > 0 || failedImages.length > 0) {
      actionButtons.push(
        el('button', {
          type: 'button',
          className: 'btn btn-primary btn-sm',
          text: t('queue.retryFailedImages'),
          onClick: async () => {
            await api.retryFailedImages(active.id);
            showToast({ type: 'ok', message: 'Đang thử lại các ảnh bị lỗi.' });
            await syncJobs();
          },
        })
      );
    }

    if (['failed', 'partial', 'cancelled'].includes(active.status)) {
      actionButtons.push(
        el('button', {
          type: 'button',
          className: 'btn btn-sm',
          text: t('queue.retryChapter'),
          onClick: async () => {
            await api.retryJob(active.id);
            await syncJobs();
          },
        })
      );
      if (['CLOUDFLARE_CHALLENGE', 'HTTP_403'].includes(active.error_code) && active.chapter_url) {
        const btnVerifyQueue = el('button', {
          type: 'button',
          className: 'btn btn-sm',
          text: t('add.verifyBrowser'),
          onClick: async () => {
            btnVerifyQueue.disabled = true;
            btnVerifyQueue.textContent = t('add.verifyingBrowser');
            try {
              const res = await api.verifyBrowser(active.chapter_url);
              showToast({
                type: 'ok',
                message: t('add.verifyBrowserDone', {
                  count: res?.count ?? 0,
                  domain: res?.domain || '',
                }),
              });
              await api.retryJob(active.id);
              await syncJobs();
            } catch (err) {
              showToast({ type: 'err', message: err.message || t('common.error') });
              btnVerifyQueue.disabled = false;
              btnVerifyQueue.textContent = t('add.verifyBrowser');
            }
          },
        });
        actionButtons.push(btnVerifyQueue);
      }
    }

    if (active.output_dir) {
      actionButtons.push(
        el('button', {
          type: 'button',
          className: 'btn btn-sm',
          text: t('queue.openFolder'),
          onClick: async () => {
            try {
              await api.openFolder(active.output_dir);
            } catch (err) {
              showToast({ type: 'err', message: err.message });
            }
          },
        })
      );
    }

    if (mangaId && chapterId && (active.done_images || 0) > 0) {
      actionButtons.push(
        el('a', {
          className: 'btn btn-sm',
          href: readerHref(mangaId, chapterId),
          text: t('queue.readOffline'),
        })
      );
    }

    const failedSection = failedImages.length > 0
      ? el('div', {}, [
          el('div', { className: 'detail-section-title' }, [
            el('span', { text: t('queue.failedImagesTitle', { count: failedImages.length }) }),
          ]),
          el('div', { className: 'failed-list' }, failedImages.map((img) =>
            el('div', { className: 'failed-item' }, [
              el('div', { className: 'mono', style: 'font-weight:600;', text: `#${img.idx ?? '?'} · ${img.error_code || 'ERROR'}` }),
              img.error_message ? el('div', { className: 'muted', text: img.error_message }) : null,
            ])
          )),
        ])
      : null;

    const logSection = el('div', {}, [
      el('div', { className: 'detail-section-title' }, [
        el('span', { text: t('queue.logsTitle') }),
        el('button', {
          type: 'button',
          className: 'btn btn-ghost btn-sm',
          text: 'Copy log',
          onClick: async () => {
            const box = detailRefs?.logWrap?.querySelector('.log-box');
            const txt = box ? Array.from(box.children).map((n) => n.textContent).join('\n') : '';
            if (txt && navigator.clipboard?.writeText) {
              await navigator.clipboard.writeText(txt).catch(() => {});
              showToast({ type: 'ok', message: 'Đã copy nhật ký.' });
            }
          },
        }),
      ]),
      el('div', { className: 'log-box' }, logs.length > 0
        ? logs.map((entry) => {
            const msg = typeof entry === 'string' ? entry : `[${entry.level || 'info'}] ${entry.message || ''}`;
            const cls = entry?.level === 'error' ? 'log-line-err' : entry?.level === 'warn' ? 'log-line-warn' : '';
            return el('div', { className: cls, text: msg });
          })
        : [el('div', { className: 'muted', text: t('queue.noLogs') })]
      ),
    ]);

    const thumbTitleEl = el('span', {
      text: t('queue.thumbsTitle', {
        done: active.done_images || 0,
        total: active.total_images || images.length || 0,
      }),
    });
    const thumbGridEl = createThumbGrid({ jobId: active.id, images });
    const chipsWrap = el('div', { className: 'toolbar-cluster', style: 'margin-top:6px;' }, [
      createStatusChip(active.status),
      createModeChip(active.mode),
    ]);
    const actionsWrap = el('div', { className: 'toolbar-cluster' }, actionButtons);
    const errorWrap = el('div', {});
    if (active.error_message) {
      errorWrap.appendChild(
        el('div', { className: 'alert-box err' }, [
          el('div', { className: 'mono text-sm', text: active.error_code || 'ERROR' }),
          el('div', { className: 'text-sm', text: active.error_message }),
        ])
      );
    }
    const failedWrap = el('div', {});
    if (failedSection) failedWrap.appendChild(failedSection);
    const logWrap = el('div', {});
    logWrap.appendChild(logSection);

    const panelEl = el('aside', { className: 'detail-panel', 'aria-label': t('queue.detailTitle') }, [
      el('div', { className: 'detail-header' }, [
        el('div', { style: 'min-width:0;' }, [
          seriesTitle ? el('div', { className: 'text-sm muted', text: seriesTitle }) : null,
          el('div', { style: 'font-weight:600;', text: chapTitle }),
          chipsWrap,
        ]),
        btnClose,
      ]),
      el('div', { className: 'detail-body' }, [
        actionsWrap,
        errorWrap,
        el('div', {}, [
          el('div', { className: 'detail-section-title' }, [thumbTitleEl]),
          thumbGridEl,
        ]),
        failedWrap,
        logWrap,
      ]),
    ]);

    renderedDetailJobId = String(active.id);
    detailRefs = {
      panelEl,
      chipsWrap,
      actionsWrap,
      errorWrap,
      thumbTitleEl,
      thumbGridEl,
      failedWrap,
      logWrap,
      lastActionSig: `${active.status}|${active.mode}|${active.error_code || ''}|${active.error_message || ''}|${(active.done_images || 0) > 0}|${active.failed_images || 0}`,
      lastLogCount: logs.length,
    };

    return panelEl;
  }

  function updateDetailPanelInPlace(job, detail) {
    const active = detail && String(detail.id) === String(job.id) ? detail : job;
    if (!detailRefs || renderedDetailJobId !== String(active.id)) {
      return renderDetailPanel(job, detail);
    }

    const images = active.images || [];
    const failedImages = images.filter((img) => img.status === 'failed');
    const logs = mergeJobLogs(active.logs, getState().jobLogs[String(job.id)]);

    detailRefs.thumbTitleEl.textContent = t('queue.thumbsTitle', {
      done: active.done_images || 0,
      total: active.total_images || images.length || 0,
    });
    patchThumbGrid(detailRefs.thumbGridEl, { jobId: active.id, images });

    const actionSig = `${active.status}|${active.mode}|${active.error_code || ''}|${active.error_message || ''}|${(active.done_images || 0) > 0}|${active.failed_images || 0}`;
    if (actionSig !== detailRefs.lastActionSig) {
      detailRefs.lastActionSig = actionSig;
      detailRefs.chipsWrap.innerHTML = '';
      detailRefs.chipsWrap.appendChild(createStatusChip(active.status));
      detailRefs.chipsWrap.appendChild(createModeChip(active.mode));

      const savedRefs = detailRefs;
      const fresh = renderDetailPanel(job, detail);
      // Restore refs to the currently mounted panel so thumbGridEl is preserved intact.
      detailRefs = savedRefs;
      detailRefs.actionsWrap.innerHTML = '';
      Array.from(fresh.querySelector('.detail-body > .toolbar-cluster')?.children || []).forEach((c) => {
        detailRefs.actionsWrap.appendChild(c);
      });
      detailRefs.errorWrap.innerHTML = '';
      if (active.error_message) {
        detailRefs.errorWrap.appendChild(
          el('div', { className: 'alert-box err' }, [
            el('div', { className: 'mono text-sm', text: active.error_code || 'ERROR' }),
            el('div', { className: 'text-sm', text: active.error_message }),
          ])
        );
      }
      detailRefs.failedWrap.innerHTML = '';
      if (failedImages.length > 0) {
        detailRefs.failedWrap.appendChild(
          el('div', {}, [
            el('div', { className: 'detail-section-title' }, [
              el('span', { text: t('queue.failedImagesTitle', { count: failedImages.length }) }),
            ]),
            el('div', { className: 'failed-list' }, failedImages.map((img) =>
              el('div', { className: 'failed-item' }, [
                el('div', { className: 'mono', style: 'font-weight:600;', text: `#${img.idx ?? '?'} · ${img.error_code || 'ERROR'}` }),
                img.error_message ? el('div', { className: 'muted', text: img.error_message }) : null,
              ])
            )),
          ])
        );
      }
      detailRefs.lastActionSig = actionSig;
      // Restore refs to this panel
      renderedDetailJobId = String(active.id);
    }

    if (logs.length !== detailRefs.lastLogCount) {
      detailRefs.lastLogCount = logs.length;
      const box = detailRefs.logWrap.querySelector('.log-box');
      if (box) {
        box.innerHTML = '';
        if (logs.length > 0) {
          logs.forEach((entry) => {
            const msg = typeof entry === 'string' ? entry : `[${entry.level || 'info'}] ${entry.message || ''}`;
            const cls = entry?.level === 'error' ? 'log-line-err' : entry?.level === 'warn' ? 'log-line-warn' : '';
            box.appendChild(el('div', { className: cls, text: msg }));
          });
        } else {
          box.appendChild(el('div', { className: 'muted', text: t('queue.noLogs') }));
        }
      }
    }

    return detailRefs.panelEl;
  }

  function render() {
    const state = getState();
    const queueJobs = getQueueJobs(state);

    if (!state.jobsLoaded || queueJobs.length === 0) {
      workspaceRefs = null;
      renderedDetailJobId = null;
      detailRefs = null;
      container.innerHTML = '';

      container.appendChild(
        el('div', { className: 'view-header' }, [
          el('div', {}, [
            el('h1', { className: 'view-title', text: t('queue.title') }),
            el('p', { className: 'view-subtitle', text: t('queue.subtitle') }),
          ]),
          el('button', {
            type: 'button',
            className: 'btn btn-sm',
            text: t('common.refresh'),
            onClick: syncJobs,
          }),
        ])
      );

      if (!state.jobsLoaded) {
        container.appendChild(
          el('div', { className: 'panel panel-body', style: 'display:flex; flex-direction:column; gap:10px;' }, [
            el('div', { className: 'skeleton', style: 'height:44px;' }),
            el('div', { className: 'skeleton', style: 'height:44px;' }),
          ])
        );
        return;
      }

      container.appendChild(
        el('div', { className: 'empty-state' }, [
          el('div', { style: 'font-weight:600; color:var(--text); margin-bottom:6px;', text: t('queue.emptyTitle') }),
          el('p', { className: 'text-sm', style: 'margin-bottom:12px;', text: t('queue.emptyDesc') }),
          el('button', {
            type: 'button',
            className: 'btn btn-primary btn-sm',
            text: t('queue.goToAdd'),
            onClick: () => onNavigate && onNavigate('add'),
          }),
        ])
      );
      return;
    }

    if (!workspaceRefs) {
      container.innerHTML = '';
      container.appendChild(
        el('div', { className: 'view-header' }, [
          el('div', {}, [
            el('h1', { className: 'view-title', text: t('queue.title') }),
            el('p', { className: 'view-subtitle', text: t('queue.subtitle') }),
          ]),
          el('button', {
            type: 'button',
            className: 'btn btn-sm',
            text: t('common.refresh'),
            onClick: syncJobs,
          }),
        ])
      );
      const rowsWrap = el('div', { className: 'queue-rows' });
      const summaryEl = el('span', { className: 'mono' });
      const bottomBar = el('div', { className: 'queue-bottom-bar' }, [
        summaryEl,
        el('button', {
          type: 'button',
          className: 'btn btn-sm',
          text: t('queue.pauseAll'),
          onClick: async () => {
            try {
              await api.pauseAllJobs();
              await syncJobs();
            } catch (err) {
              showToast({ type: 'err', message: err.message });
            }
          },
        }),
      ]);
      const listPane = el('div', { className: 'queue-list-pane' }, [rowsWrap, bottomBar]);
      const workspaceEl = el('div', { className: 'queue-workspace' }, [listPane]);
      container.appendChild(workspaceEl);
      workspaceRefs = { workspaceEl, listPane, rowsWrap, summaryEl };
    }

    const { workspaceEl, rowsWrap, summaryEl } = workspaceRefs;
    const queueSig =
      queueJobs
        .map((j) => `${j.id}:${j.status}:${j.done_images}:${j.failed_images}:${j.total_images}:${j.error_code || ''}`)
        .join('|') +
      '|' +
      String(state.selectedJobId ?? '');

    if (workspaceRefs.lastQueueSig !== queueSig) {
      workspaceRefs.lastQueueSig = queueSig;
      rowsWrap.innerHTML = '';

      queueJobs.forEach((job, idx) => {
      const isSelected = String(state.selectedJobId) === String(job.id);
      const seriesName = job.series_title || job.manga_title || 'Truyện';
      const chapName = formatChapterLabel(job);

      const isPaused = job.status === 'paused';
      const canPause = ['queued', 'resolving', 'downloading', 'exporting'].includes(job.status);

      const btnPauseResume = el('button', {
        type: 'button',
        className: 'btn btn-sm',
        text: isPaused ? t('queue.resume') : t('queue.pause'),
        disabled: !isPaused && !canPause,
        onClick: async (e) => {
          e.stopPropagation();
          try {
            if (isPaused) await api.resumeJob(job.id);
            else await api.pauseJob(job.id);
            await syncJobs();
          } catch (err) {
            showToast({ type: 'err', message: err.message });
          }
        },
      });

      const btnCancel = el('button', {
        type: 'button',
        className: 'btn btn-ghost btn-sm',
        text: t('queue.cancel'),
        onClick: async (e) => {
          e.stopPropagation();
          try {
            await api.cancelJob(job.id);
            await syncJobs();
          } catch (err) {
            showToast({ type: 'err', message: err.message });
          }
        },
      });

      const btnUp = el('button', {
        type: 'button',
        className: 'btn btn-ghost btn-icon',
        title: t('queue.moveUp'),
        'aria-label': t('queue.moveUp'),
        disabled: idx === 0,
        text: '↑',
        onClick: (e) => {
          e.stopPropagation();
          moveJob(job.id, -1);
        },
      });

      const btnDown = el('button', {
        type: 'button',
        className: 'btn btn-ghost btn-icon',
        title: t('queue.moveDown'),
        'aria-label': t('queue.moveDown'),
        disabled: idx === queueJobs.length - 1,
        text: '↓',
        onClick: (e) => {
          e.stopPropagation();
          moveJob(job.id, 1);
        },
      });

      const row = el('div', {
        className: `queue-row ${isSelected ? 'active' : ''}`.trim(),
        draggable: 'true',
        tabIndex: '0',
      }, [
        el('div', { className: 'queue-row-main' }, [
          el('div', { className: 'queue-row-title', text: `${seriesName} › ${chapName}` }),
          el('div', { className: 'queue-row-sub' }, [
            createModeChip(job.mode),
            job.reading_mode ? createReadingModeChip(job.reading_mode) : null,
          ]),
          job.error_message ? el('div', { className: 'queue-row-err', text: `${job.error_code || ''}: ${job.error_message}` }) : null,
        ]),
        createStatusChip(job.status),
        createProgressBar({
          total: job.total_images,
          done: job.done_images,
          failed: job.failed_images,
          status: job.status,
        }),
        el('div', { className: 'queue-row-actions' }, [btnUp, btnDown, btnPauseResume, btnCancel]),
      ]);

      row.addEventListener('click', () => selectJob(job.id));
      row.addEventListener('keydown', (e) => {
        if (e.key === 'Enter' || e.key === ' ') {
          e.preventDefault();
          selectJob(job.id);
        }
      });

      row.addEventListener('dragstart', () => {
        draggingJobId = job.id;
        row.classList.add('dragging');
      });
      row.addEventListener('dragend', () => {
        draggingJobId = null;
        row.classList.remove('dragging');
      });
      row.addEventListener('dragover', (e) => {
        e.preventDefault();
      });
      row.addEventListener('drop', (e) => {
        e.preventDefault();
        handleReorderDrop(job.id);
      });

      rowsWrap.appendChild(row);
      });
    }

    const settings = state.settings || {};
    const runningCount = queueJobs.filter((j) => RUNNING_JOB_STATUSES.has(j.status)).length;
    summaryEl.textContent = t('queue.concurrencySummary', {
      chapters: settings.max_parallel_chapters ?? 2,
      images: settings.max_parallel_images ?? 4,
      running: runningCount,
    });

    const selectedJob = queueJobs.find((j) => String(j.id) === String(state.selectedJobId));
    const currentDetailEl = workspaceEl.querySelector('.detail-panel');
    if (selectedJob) {
      const nextDetailEl = updateDetailPanelInPlace(selectedJob, state.selectedJobDetail);
      if (currentDetailEl && currentDetailEl !== nextDetailEl) {
        currentDetailEl.replaceWith(nextDetailEl);
      } else if (!currentDetailEl) {
        workspaceEl.appendChild(nextDetailEl);
      }
    } else if (currentDetailEl) {
      currentDetailEl.remove();
      renderedDetailJobId = null;
      detailRefs = null;
    }
  }

  render();
  return { update: render };
}
