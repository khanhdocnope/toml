/**
 * View: Thêm (Add / Analyze URL & Select Chapters)
 */

import { api } from '../api.js';
import { t } from '../i18n.js';
import { clearAddScanState, getState, saveAddScanState, saveFormats, setState } from '../store.js';
import { el, getChapterNum } from '../utils.js';
import { createChapterTable } from '../components/chapter-table.js';
import { createReadingModeChip } from '../components/chip.js';
import { openModal } from '../components/modal.js';
import { showToast } from '../components/toast.js';
import { syncJobs } from '../events.js';

const ALL_FORMATS = ['cbz', 'pdf', 'zip', 'folder'];

function renderFormatCheckboxes(selectedFormats, onChange) {
  const wrap = el('div', { className: 'format-group' }, [
    el('span', { className: 'text-sm muted', text: t('add.formatLabel') }),
  ]);

  ALL_FORMATS.forEach((fmt) => {
    const isChecked = selectedFormats.includes(fmt);
    const input = el('input', {
      type: 'checkbox',
      value: fmt,
      checked: isChecked,
    });
    const label = el('label', {
      className: `format-check ${isChecked ? 'checked' : ''}`.trim(),
    }, [input, el('span', { text: fmt.toUpperCase() })]);

    input.addEventListener('change', () => {
      const current = new Set(getState().selectedFormats);
      if (input.checked) current.add(fmt);
      else current.delete(fmt);
      const arr = ALL_FORMATS.filter((f) => current.has(f));
      saveFormats(arr);
      setState({ selectedFormats: arr });
      label.classList.toggle('checked', input.checked);
      if (onChange) onChange(arr);
    });

    wrap.appendChild(label);
  });

  return wrap;
}

export function mountAddView(container, { onNavigate } = {}) {
  const initialSelected = Array.isArray(getState().selectedChapterKeys) ? getState().selectedChapterKeys : [];
  const selectedKeys = new Set(initialSelected);
  let lastResultRef = getState().resolveResult || null;

  function finishCreateJobsAndNavigate() {
    const keepScan = Boolean(getState().settings?.keep_add_scan_state);
    if (keepScan) {
      setState({ selectedChapterKeys: Array.from(selectedKeys) });
      saveAddScanState();
    } else {
      selectedKeys.clear();
      setState({
        urlInput: '',
        resolveResult: null,
        resolveError: null,
        selectedChapterKeys: [],
      });
      clearAddScanState();
    }
    if (onNavigate) onNavigate('queue');
  }

  function render() {
    const state = getState();
    container.innerHTML = '';

    // 1. Loading skeleton
    if (state.resolving) {
      container.appendChild(
        el('div', { className: 'panel panel-body', style: 'display:flex; flex-direction:column; gap:12px;' }, [
          el('div', { className: 'skeleton', style: 'width:40%; height:22px;' }),
          el('div', { className: 'skeleton', style: 'width:70%; height:14px;' }),
          el('div', { className: 'skeleton', style: 'width:100%; height:120px;' }),
        ])
      );
      return;
    }

    // 2. Error state
    if (state.resolveError) {
      const err = state.resolveError;
      const hintText = err.hint || t('add.unknownDefaultHint');
      const canVerifyBrowser = Boolean(state.urlInput);
      const btnVerify = canVerifyBrowser
        ? el('button', {
            type: 'button',
            className: 'btn btn-sm',
            text: t('add.verifyBrowser'),
            onClick: async () => {
              btnVerify.disabled = true;
              btnVerify.textContent = t('add.verifyingBrowser');
              try {
                const res = await api.verifyBrowser(state.urlInput);
                showToast({
                  type: 'ok',
                  message: t('add.verifyBrowserDone', {
                    count: res?.count ?? 0,
                    domain: res?.domain || '',
                  }),
                });
                window.dispatchEvent(new CustomEvent('mangadl:resolve', { detail: { url: state.urlInput } }));
              } catch (vErr) {
                showToast({ type: 'err', message: vErr.message });
              } finally {
                btnVerify.disabled = false;
                btnVerify.textContent = t('add.verifyBrowser');
              }
            },
          })
        : null;

      container.appendChild(
        el('div', { className: 'alert-box err' }, [
          el('div', { className: 'alert-title', text: t('add.errorTitle') }),
          el('div', { text: err.message || 'Lỗi không xác định' }),
          err.code ? el('div', { className: 'mono text-sm muted', text: `Mã lỗi: ${err.code}` }) : null,
          el('div', { className: 'alert-hint', text: hintText }),
          el('div', { className: 'toolbar-cluster', style: 'margin-top:8px;' }, [
            el('button', {
              type: 'button',
              className: 'btn btn-primary btn-sm',
              text: t('add.retryAnalyze'),
              onClick: () => {
                if (state.urlInput) window.dispatchEvent(new CustomEvent('mangadl:resolve', { detail: { url: state.urlInput } }));
              },
            }),
            btnVerify,
            el('button', {
              type: 'button',
              className: 'btn btn-sm',
              text: t('add.openCookieSettings'),
              onClick: () => onNavigate && onNavigate('settings'),
            }),
          ]),
        ])
      );
      return;
    }

    const res = state.resolveResult;

    // 3. Empty state
    if (!res) {
      container.appendChild(
        el('div', { className: 'add-empty' }, [
          el('h2', { text: t('add.emptyTitle') }),
          el('p', { text: t('add.emptyDesc') }),
          el('p', { className: 'text-sm', style: 'margin-bottom:0;', text: t('add.emptyHint') }),
        ])
      );
      return;
    }

    if (res !== lastResultRef) {
      lastResultRef = res;
      selectedKeys.clear();
    }

    // 4. Listing or Unknown kind
    if (res.kind === 'listing') {
      container.appendChild(
        el('div', { className: 'alert-box warn' }, [
          el('div', { className: 'alert-title', text: t('add.listingTitle') }),
          el('div', { text: res.title ? `${res.title}` : (res.url || '') }),
          el('div', { className: 'alert-hint', text: t('add.listingHint') }),
        ])
      );
      return;
    }

    if (res.kind === 'unknown') {
      const unknownActions = [];
      if (state.urlInput) {
        unknownActions.push(
          el('button', {
            type: 'button',
            className: 'btn btn-primary btn-sm',
            text: t('add.tryAsSeries'),
            onClick: () =>
              window.dispatchEvent(
                new CustomEvent('mangadl:resolve', { detail: { url: state.urlInput, kindHint: 'series' } })
              ),
          }),
          el('button', {
            type: 'button',
            className: 'btn btn-sm',
            text: t('add.tryAsChapter'),
            onClick: () =>
              window.dispatchEvent(
                new CustomEvent('mangadl:resolve', { detail: { url: state.urlInput, kindHint: 'chapter' } })
              ),
          })
        );
        const btnVerifyUnknown = el('button', {
          type: 'button',
          className: 'btn btn-sm',
          text: t('add.verifyBrowser'),
          onClick: async () => {
            btnVerifyUnknown.disabled = true;
            btnVerifyUnknown.textContent = t('add.verifyingBrowser');
            try {
              const res = await api.verifyBrowser(state.urlInput);
              showToast({
                type: 'ok',
                message: t('add.verifyBrowserDone', {
                  count: res?.count ?? 0,
                  domain: res?.domain || '',
                }),
              });
              window.dispatchEvent(new CustomEvent('mangadl:resolve', { detail: { url: state.urlInput } }));
            } catch (err) {
              showToast({ type: 'err', message: err.message || t('common.error') });
              btnVerifyUnknown.disabled = false;
              btnVerifyUnknown.textContent = t('add.verifyBrowser');
            }
          },
        });
        unknownActions.push(btnVerifyUnknown);
      }
      unknownActions.push(
        el('button', {
          type: 'button',
          className: 'btn btn-sm',
          text: t('add.openCookieSettings'),
          onClick: () => onNavigate && onNavigate('settings'),
        })
      );
      container.appendChild(
        el('div', { className: 'alert-box warn' }, [
          el('div', { className: 'alert-title', text: t('add.unknownTitle') }),
          el('div', { text: res.message || res.error_message || t('add.unknownDefaultHint') }),
          el('div', { className: 'alert-hint', text: res.hint || t('add.unknownDefaultHint') }),
          el('div', { className: 'toolbar-cluster', style: 'margin-top:8px;' }, unknownActions),
        ])
      );
      return;
    }

    // Normalize metadata
    const seriesObj = res.series || {};
    const chapterObj = res.chapter || {};
    const initialTitle = res.title || seriesObj.title || chapterObj.title || res.url || 'Không rõ tiêu đề';
    const site = res.site || res.source || '';
    const author = res.author || seriesObj.author || '';
    const desc = res.description || seriesObj.description || '';
    const initialCoverUrl = res.cover_url || seriesObj.cover_url || '';
    const readingMode = res.reading_mode || 'unknown';
    const confidencePct = res.confidence != null ? Math.round(Number(res.confidence) * 100) : null;
    const chapters = res.chapters || seriesObj.chapters || [];

    let editedTitle = initialTitle;
    let editedCoverUrl = initialCoverUrl;
    let coverUpdated = false;

    const coverImg = el('img', {
      className: 'result-cover',
      src: editedCoverUrl || '/static/img/cover-placeholder.svg',
      alt: editedTitle,
    });
    coverImg.addEventListener('error', () => {
      coverImg.src = '/static/img/cover-placeholder.svg';
    });

    const btnChangeCover = el('button', {
      type: 'button',
      className: 'btn btn-xs result-cover-btn',
      text: t('add.changeCover'),
      onClick: () => {
        let nextUrl = editedCoverUrl.startsWith('data:') ? '' : editedCoverUrl;
        let selectedDataUrl = '';
        const urlInput = el('input', {
          type: 'url',
          className: 'input',
          value: nextUrl,
          placeholder: 'https://...',
        });
        urlInput.addEventListener('input', () => {
          nextUrl = urlInput.value.trim();
          selectedDataUrl = '';
        });

        const fileInput = el('input', {
          type: 'file',
          accept: 'image/*',
          className: 'input',
        });
        const previewImg = el('img', {
          className: 'edit-cover-preview',
          src: editedCoverUrl || '/static/img/cover-placeholder.svg',
          alt: 'Preview',
        });
        fileInput.addEventListener('change', () => {
          const f = fileInput.files && fileInput.files[0];
          if (!f) return;
          const reader = new FileReader();
          reader.onload = () => {
            if (typeof reader.result === 'string') {
              selectedDataUrl = reader.result;
              previewImg.src = selectedDataUrl;
            }
          };
          reader.readAsDataURL(f);
        });
        urlInput.addEventListener('change', () => {
          if (urlInput.value.trim()) {
            previewImg.src = urlInput.value.trim();
          }
        });

        openModal({
          title: t('add.changeCover'),
          content: el('div', { className: 'field-row' }, [
            el('div', { style: 'display:flex; gap:12px; align-items:flex-start;' }, [
              previewImg,
              el('div', { style: 'flex:1; display:flex; flex-direction:column; gap:8px;' }, [
                el('label', { className: 'field-label', text: 'URL ảnh bìa' }),
                urlInput,
                el('label', { className: 'field-label', text: t('add.chooseFile') }),
                fileInput,
              ]),
            ]),
          ]),
          confirmText: t('common.confirm'),
          onConfirm: () => {
            const finalCover = selectedDataUrl || nextUrl;
            if (finalCover) {
              editedCoverUrl = finalCover;
              coverUpdated = true;
              coverImg.src = finalCover;
            }
            return true;
          },
        });
      },
    });

    const titleInput = el('input', {
      type: 'text',
      className: 'result-title-input',
      value: editedTitle,
      placeholder: t('add.editTitlePlaceholder'),
    });
    titleInput.addEventListener('input', () => {
      editedTitle = titleInput.value.trim() || initialTitle;
    });

    const countChip =
      res.kind === 'chapter' && (res.image_count || chapterObj.image_count)
        ? el('span', { className: 'chip chip-mono', text: t('add.imagesCount', { count: res.image_count || chapterObj.image_count }) })
        : chapters.length > 0
          ? el('span', { className: 'chip chip-mono', text: t('add.chaptersCount', { count: chapters.length }) })
          : null;

    const targetSwitchKind = res.kind === 'chapter' ? 'series' : 'chapter';
    const switchBtn = state.urlInput
      ? el('button', {
          type: 'button',
          className: 'btn btn-sm',
          text: targetSwitchKind === 'series' ? t('add.switchToSeries') : t('add.switchToChapter'),
          onClick: () =>
            window.dispatchEvent(
              new CustomEvent('mangadl:resolve', {
                detail: { url: state.urlInput, kindHint: targetSwitchKind },
              })
            ),
        })
      : null;

    const resultCard = el('div', { className: 'result-card' }, [
      el('div', { className: 'result-cover-wrap' }, [
        coverImg,
        btnChangeCover,
      ]),
      el('div', { className: 'result-info' }, [
        el('div', { className: 'result-head' }, [
          titleInput,
          el('div', { className: 'result-badges' }, [
            site ? el('span', { className: 'chip chip-mono', text: site }) : null,
            createReadingModeChip(readingMode),
            countChip,
            confidencePct !== null
              ? el('span', {
                  className: `chip chip-mono ${confidencePct >= 70 ? 'chip-ok' : 'chip-warn'}`,
                  text: t('add.confidence', { pct: confidencePct }),
                })
              : null,
            switchBtn,
          ]),
        ]),
        el('div', { className: 'result-meta' }, [
          author ? el('span', { text: t('add.author', { author }) }) : null,
          res.status ? el('span', { text: res.status }) : null,
        ]),
        desc ? el('p', { className: 'result-desc', text: desc }) : null,
      ]),
    ]);

    container.appendChild(resultCard);

    // 5. kind === 'chapter'
    if (res.kind === 'chapter') {
      const btnDownload = el('button', {
        type: 'button',
        className: 'btn btn-primary',
        text: t('add.downloadChapter'),
        onClick: async () => {
          const formats = getState().selectedFormats;
          if (!formats.length) {
            showToast({ type: 'warn', message: t('add.noFormatSelected') });
            return;
          }
          btnDownload.disabled = true;
          try {
            const chUrl = chapterObj.url || res.url || state.urlInput;
            const chTitle = chapterObj.title || res.chapter_title || editedTitle;
            const chNum = getChapterNum(chapterObj) ?? getChapterNum(res);
            await api.createJobs({
              series: {
                url: res.series_url || seriesObj.url || chUrl,
                title: editedTitle || res.series_title || seriesObj.title || initialTitle,
                cover_url: editedCoverUrl,
                cover_updated: coverUpdated,
                author,
                description: desc,
              },
              chapters: [{ url: chUrl, title: chTitle, chapter_number: chNum, number: chNum }],
              export_formats: formats,
            });
            showToast({ type: 'ok', message: t('add.queuedToast', { count: 1 }) });
            await syncJobs();
            finishCreateJobsAndNavigate();
          } catch (err) {
            showToast({ type: 'err', title: 'Không thể tạo tác vụ', message: err.message });
          } finally {
            btnDownload.disabled = false;
          }
        },
      });

      container.appendChild(
        el('div', { className: 'sticky-action-bar' }, [
          renderFormatCheckboxes(state.selectedFormats),
          btnDownload,
        ])
      );
      return;
    }

    // 6. kind === 'series'
    const btnDownloadSelected = el('button', {
      type: 'button',
      className: 'btn btn-primary',
      disabled: selectedKeys.size === 0,
      text: t('add.downloadSelected', { count: selectedKeys.size }),
    });

    const updateSelectionBtn = () => {
      btnDownloadSelected.disabled = selectedKeys.size === 0;
      btnDownloadSelected.textContent = t('add.downloadSelected', { count: selectedKeys.size });
      if (getState().settings?.keep_add_scan_state) {
        setState({ selectedChapterKeys: Array.from(selectedKeys) });
        saveAddScanState();
      }
    };

    const tableEl = createChapterTable({
      chapters,
      selectedKeys,
      onSelectionChange: updateSelectionBtn,
    });

    btnDownloadSelected.addEventListener('click', async () => {
      const formats = getState().selectedFormats;
      if (!formats.length) {
        showToast({ type: 'warn', message: t('add.noFormatSelected') });
        return;
      }
      const chosen = chapters
        .filter((ch, idx) => selectedKeys.has(String(ch.url || ch.id || idx)))
        .map((ch) => {
          const num = getChapterNum(ch);
          return {
            id: ch.id,
            url: ch.url,
            title: ch.title,
            chapter_number: num,
            number: num,
          };
        });

      if (chosen.length === 0) return;
      btnDownloadSelected.disabled = true;
      try {
        await api.createJobs({
          series: {
            url: res.url || seriesObj.url || state.urlInput,
            title: editedTitle,
            cover_url: editedCoverUrl,
            cover_updated: coverUpdated,
            author,
            description: desc,
          },
          chapters: chosen,
          export_formats: formats,
        });
        showToast({ type: 'ok', message: t('add.queuedToast', { count: chosen.length }) });
        await syncJobs();
        finishCreateJobsAndNavigate();
      } catch (err) {
        showToast({ type: 'err', title: 'Không thể tạo tác vụ', message: err.message });
      } finally {
        updateSelectionBtn();
      }
    });

    container.appendChild(tableEl);
    container.appendChild(
      el('div', { className: 'sticky-action-bar' }, [
        renderFormatCheckboxes(state.selectedFormats),
        btnDownloadSelected,
      ])
    );
  }

  let lastAddSnap = null;
  function captureAddSnap(s) {
    return {
      resolving: s.resolving,
      resolveError: s.resolveError,
      resolveResult: s.resolveResult,
      urlInput: s.urlInput,
      health: s.health,
      selectedFormats: s.selectedFormats,
    };
  }
  function isAddChanged(prev, next) {
    if (!prev) return true;
    return (
      prev.resolving !== next.resolving ||
      prev.resolveError !== next.resolveError ||
      prev.resolveResult !== next.resolveResult ||
      prev.urlInput !== next.urlInput ||
      prev.health !== next.health ||
      prev.selectedFormats !== next.selectedFormats
    );
  }

  lastAddSnap = captureAddSnap(getState());
  render();
  return {
    update: (s) => {
      const nextSnap = captureAddSnap(s || getState());
      if (isAddChanged(lastAddSnap, nextSnap)) {
        lastAddSnap = nextSnap;
        render();
      }
    },
  };
}
