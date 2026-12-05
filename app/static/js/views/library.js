/**
 * View: Đọc truyện (Cover Grid, Continue Reading & Series Detail Modal)
 */

import { api } from '../api.js';
import { t } from '../i18n.js';
import { getState, setState } from '../store.js';
import { el, readerHref } from '../utils.js';
import { openModal } from '../components/modal.js';
import { showToast } from '../components/toast.js';
import { syncJobs } from '../events.js';

const PLACEHOLDER_COVER = '/static/img/cover-placeholder.svg';
const PROGRESS_KEY = 'mangadl_progress';

function loadReadingProgress() {
  try {
    const raw = localStorage.getItem(PROGRESS_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === 'object' ? parsed : {};
  } catch {
    return {};
  }
}

function clearMangaReadingProgress(mangaId) {
  try {
    const map = loadReadingProgress();
    if (map && Object.prototype.hasOwnProperty.call(map, mangaId)) {
      delete map[mangaId];
      localStorage.setItem(PROGRESS_KEY, JSON.stringify(map));
    }
  } catch {
    // ignore storage quota errors
  }
}

function extractChapterNumForSort(ch) {
  const raw = ch?.number ?? ch?.chapter_number ?? '';
  if (raw !== '' && raw !== null && raw !== undefined) {
    const n = Number(raw);
    if (Number.isFinite(n)) return n;
  }
  const text = String(ch?.title || ch?.id || '');
  const m = text.match(/(\d+(?:\.\d+)?)/);
  return m ? Number(m[1]) : Number.MAX_SAFE_INTEGER;
}

function sortChaptersNatural(chapters) {
  return [...(chapters || [])].sort((a, b) => {
    const na = extractChapterNumForSort(a);
    const nb = extractChapterNumForSort(b);
    if (na !== nb) return na - nb;
    return String(a?.title || a?.id || '').localeCompare(String(b?.title || b?.id || ''), 'vi');
  });
}

function isReadableChapter(ch) {
  const formats = ch?.formats || [];
  return formats.some((f) => f === 'folder' || f === 'cbz' || f === 'zip') && (ch?.page_count || 0) > 0;
}

function statusBadgeLabel(status) {
  const s = String(status || '').toLowerCase();
  if (!s) return '';
  if (s.includes('complete') || s.includes('hoàn') || s.includes('full')) return t('library.statusCompleted');
  if (s.includes('ongoing') || s.includes('đang')) return t('library.statusOngoing');
  return status;
}

export function mountLibraryView(container, { onNavigate, getHashParams } = {}) {
  let searchQuery = '';
  let sortMode = 'recent'; // 'recent' | 'az' | 'chapters'
  let loading = false;
  let loadError = null;
  let lastOpenedHashManga = null;

  async function refreshLibrary(force = false) {
    const state = getState();
    if (!force && state.libraryLoaded && Array.isArray(state.library) && state.library.length > 0) {
      render();
      checkHashMangaOpen();
      return;
    }
    loading = true;
    loadError = null;
    render();
    try {
      const res = await api.getLibrary();
      const mangas = Array.isArray(res) ? res : (res?.mangas || []);
      setState({ library: mangas, libraryLoaded: true });
    } catch (err) {
      loadError = err?.message || t('library.loadError');
    } finally {
      loading = false;
      render();
      checkHashMangaOpen();
    }
  }

  function openEditModal(manga) {
    let nextTitle = manga.title || manga.id;
    let nextCoverUrl = '';
    let selectedFile = null;

    const titleInput = el('input', {
      type: 'text',
      className: 'input',
      value: nextTitle,
      placeholder: t('library.editTitleLabel'),
    });
    titleInput.addEventListener('input', () => {
      nextTitle = titleInput.value;
    });

    const previewImg = el('img', {
      className: 'edit-cover-preview',
      src: manga.cover_url || PLACEHOLDER_COVER,
      alt: manga.title || manga.id,
    });

    const coverUrlInput = el('input', {
      type: 'url',
      className: 'input',
      value: '',
      placeholder: t('library.editCoverUrlPlaceholder'),
    });
    coverUrlInput.addEventListener('input', () => {
      nextCoverUrl = coverUrlInput.value.trim();
      if (nextCoverUrl) {
        selectedFile = null;
        previewImg.src = nextCoverUrl;
      }
    });

    const fileInput = el('input', {
      type: 'file',
      accept: 'image/*',
      className: 'input',
    });
    fileInput.addEventListener('change', () => {
      const f = fileInput.files && fileInput.files[0];
      if (!f) return;
      selectedFile = f;
      nextCoverUrl = '';
      coverUrlInput.value = '';
      const reader = new FileReader();
      reader.onload = () => {
        if (typeof reader.result === 'string') {
          previewImg.src = reader.result;
        }
      };
      reader.readAsDataURL(f);
    });

    const content = el('div', { className: 'field-row' }, [
      el('label', { className: 'field-label', text: t('library.editTitleLabel') }),
      titleInput,
      el('label', { className: 'field-label', text: t('library.editCoverLabel') }),
      el('div', { style: 'display:flex; gap:12px; align-items:flex-start;' }, [
        previewImg,
        el('div', { style: 'flex:1; display:flex; flex-direction:column; gap:8px;' }, [
          coverUrlInput,
          el('label', { className: 'field-label', text: t('library.editCoverFileLabel') }),
          fileInput,
        ]),
      ]),
    ]);

    openModal({
      title: t('library.editModalTitle'),
      content,
      confirmText: t('library.editSaveBtn'),
      onConfirm: async () => {
        const cleanTitle = nextTitle.trim();
        if (!cleanTitle) {
          showToast({ type: 'warn', message: 'Tên truyện không được để trống.' });
          return false;
        }
        try {
          let updated = await api.updateMangaMetadata(manga.id, {
            title: cleanTitle,
            ...(nextCoverUrl ? { cover_url: nextCoverUrl } : {}),
          });
          if (selectedFile) {
            updated = await api.uploadMangaCover(manga.id, selectedFile);
          }
          if (updated && updated.cover_url && !updated.cover_url.includes('?')) {
            updated.cover_url = `${updated.cover_url}?t=${Date.now()}`;
          }
          const nextLib = (getState().library || []).map((m) => (m.id === manga.id ? updated : m));
          setState({ library: nextLib, libraryLoaded: true });
          render();
          showToast({ type: 'ok', message: t('library.editSuccess') });
          openDetailModal(updated);
          return true;
        } catch (err) {
          showToast({ type: 'err', message: err?.message || t('common.error') });
          return false;
        }
      },
    });
  }

  function openDeleteModal(manga) {
    let deleteHistory = true;
    const cb = el('input', { type: 'checkbox', checked: true });
    cb.addEventListener('change', () => {
      deleteHistory = cb.checked;
    });

    const content = el('div', { style: 'display:flex; flex-direction:column; gap:12px;' }, [
      el('p', { text: t('library.deleteModalMsg', { name: manga.title || manga.id }) }),
      el('label', { className: 'toggle-row', style: 'justify-content:flex-start; gap:8px; cursor:pointer;' }, [
        cb,
        el('span', { className: 'text-sm', text: t('library.deleteHistoryLabel') }),
      ]),
    ]);

    openModal({
      title: t('library.deleteModalTitle'),
      content,
      confirmText: t('library.deleteManga'),
      danger: true,
      onConfirm: async () => {
        try {
          await api.deleteManga(manga.id, deleteHistory);
          clearMangaReadingProgress(manga.id);
          const nextLib = (getState().library || []).filter((m) => m.id !== manga.id);
          setState({ library: nextLib, libraryLoaded: true });
          showToast({
            type: 'ok',
            message: t('library.deleteSuccess', { name: manga.title || manga.id }),
          });
          await Promise.all([refreshLibrary(true), syncJobs().catch(() => {})]);
        } catch (err) {
          showToast({ type: 'err', message: err?.message || t('common.error') });
          return false;
        }
      },
    });
  }

  function openDetailModal(manga) {
    const progressMap = loadReadingProgress();
    const prog = progressMap[manga.id] || null;
    const sortedChapters = sortChaptersNatural(manga.chapters || []);
    const readableChapters = sortedChapters.filter(isReadableChapter);

    const coverEl = el('img', {
      className: 'lib-detail-cover',
      src: manga.cover_url || PLACEHOLDER_COVER,
      alt: manga.title || manga.id,
    });
    coverEl.addEventListener('error', () => {
      if (coverEl.src !== location.origin + PLACEHOLDER_COVER) {
        coverEl.src = PLACEHOLDER_COVER;
      }
    });

    const badges = [];
    if (manga.source && manga.source !== 'Unknown') {
      badges.push(el('span', { className: 'chip chip-neutral', text: manga.source }));
    }
    const stLabel = statusBadgeLabel(manga.status);
    if (stLabel) {
      badges.push(el('span', { className: 'chip chip-accent', text: stLabel }));
    }
    badges.push(el('span', {
      className: 'chip chip-neutral mono',
      text: t('library.chaptersCount', { count: sortedChapters.length }),
    }));

    let descExpanded = false;
    const descEl = manga.description
      ? el('p', { className: 'lib-detail-desc lib-detail-desc-clamped', text: manga.description })
      : null;
    const btnDescToggle = manga.description && manga.description.length > 140
      ? el('button', {
          type: 'button',
          className: 'btn btn-ghost btn-sm',
          text: t('library.readMore'),
          onClick: () => {
            descExpanded = !descExpanded;
            descEl.classList.toggle('lib-detail-desc-clamped', !descExpanded);
            btnDescToggle.textContent = descExpanded ? t('library.readLess') : t('library.readMore');
          },
        })
      : null;

    // Primary CTA: Continue reading or Start from chapter 1
    let primaryHref = null;
    let primaryLabel = t('library.readFrom');
    if (prog && prog.chapterId && readableChapters.some((c) => c.id === prog.chapterId)) {
      primaryHref = readerHref(manga.id, prog.chapterId, 'library');
      primaryLabel = t('library.readContinue');
    } else if (readableChapters.length > 0) {
      primaryHref = readerHref(manga.id, readableChapters[0].id, 'library');
    }

    const primaryBtn = primaryHref
      ? el('a', {
          className: 'btn btn-primary btn-sm',
          href: primaryHref,
          text: primaryLabel,
        })
      : null;

    const btnEdit = el('button', {
      type: 'button',
      className: 'btn btn-sm',
      text: t('library.editInfo'),
      onClick: () => openEditModal(manga),
    });

    const btnDelete = el('button', {
      type: 'button',
      className: 'btn btn-danger btn-sm',
      text: t('library.deleteManga'),
      onClick: () => openDeleteModal(manga),
    });

    const currentProgIdx = prog && prog.chapterId
      ? sortedChapters.findIndex((c) => c.id === prog.chapterId)
      : -1;

    const chapterRows = sortedChapters.length > 0
      ? sortedChapters.map((ch, idx) => {
          const readable = isReadableChapter(ch);
          const isCurrent = currentProgIdx === idx;
          const isRead = currentProgIdx > idx;
          const statusChip = isCurrent
            ? el('span', { className: 'chip chip-accent', text: t('library.statusReading') })
            : isRead
              ? el('span', { className: 'chip chip-ok', text: t('library.statusDone') })
              : null;

          return el('div', { className: 'lib-chapter-row' }, [
            el('div', { className: 'lib-chapter-info' }, [
              el('span', { className: 'lib-chapter-name', text: ch.title || ch.id }),
              statusChip,
            ]),
            el('span', {
              className: 'mono text-sm muted',
              text: t('library.pagesCount', { count: ch.page_count || 0 }),
            }),
            readable
              ? el('a', {
                  className: 'btn btn-sm',
                  href: readerHref(manga.id, ch.id, 'library'),
                  text: t('library.read'),
                })
              : el('span', { className: 'text-sm muted', text: '—' }),
          ]);
        })
      : [el('div', { className: 'lib-chapter-row muted text-sm', text: t('library.noChapters') })];

    const body = el('div', { className: 'field-row' }, [
      el('div', { className: 'lib-detail-top' }, [
        coverEl,
        el('div', { className: 'lib-detail-meta' }, [
          el('div', { className: 'text-sm muted', text: manga.author && manga.author !== 'Unknown' ? manga.author : t('library.authorUnknown') }),
          el('div', { className: 'lib-detail-badges' }, badges),
          descEl,
          btnDescToggle ? el('div', {}, [btnDescToggle]) : null,
          el('div', { className: 'toolbar-cluster' }, [primaryBtn, btnEdit, btnDelete]),
        ]),
      ]),
      el('div', { className: 'field-label', text: t('library.chapterList') }),
      el('div', { className: 'lib-detail-chapters' }, chapterRows),
    ]);

    openModal({
      title: manga.title || manga.id,
      content: body,
      hideCancel: true,
      confirmText: t('common.close'),
      dialogClass: 'modal-dialog-wide',
      onConfirm: () => true,
    });
  }

  function checkHashMangaOpen() {
    if (typeof getHashParams !== 'function') return;
    const params = getHashParams();
    const targetManga = params?.get('manga');
    if (!targetManga || targetManga === lastOpenedHashManga) return;
    const mangas = getState().library || [];
    const found = mangas.find((m) => m.id === targetManga);
    if (found) {
      lastOpenedHashManga = targetManga;
      openDetailModal(found);
    }
  }

  function createCoverCard(manga) {
    const img = el('img', {
      className: 'lib-card-cover',
      src: manga.cover_url || PLACEHOLDER_COVER,
      alt: manga.title || manga.id,
      loading: 'lazy',
      decoding: 'async',
    });
    img.addEventListener('error', () => {
      if (img.src !== location.origin + PLACEHOLDER_COVER) {
        img.src = PLACEHOLDER_COVER;
      }
    });

    const stLabel = statusBadgeLabel(manga.status);

    const card = el('div', {
      className: 'lib-card',
      role: 'button',
      tabIndex: '0',
      'aria-label': manga.title || manga.id,
      onClick: () => openDetailModal(manga),
    }, [
      el('div', { className: 'lib-card-cover-wrap' }, [
        img,
        stLabel ? el('span', { className: 'lib-card-status', text: stLabel }) : null,
        el('div', { className: 'lib-card-hover' }, [
          el('span', { className: 'btn btn-primary btn-sm', text: t('library.read') }),
        ]),
        el('button', {
          type: 'button',
          className: 'btn btn-danger btn-sm lib-card-delete',
          title: t('library.deleteManga'),
          'aria-label': t('library.deleteManga'),
          text: '×',
          onClick: (e) => {
            e.stopPropagation();
            openDeleteModal(manga);
          },
        }),
      ]),
      el('div', { className: 'lib-card-title', text: manga.title || manga.id }),
      el('div', {
        className: 'lib-card-sub mono',
        text: t('library.chaptersCount', { count: manga.chapter_count ?? (manga.chapters?.length || 0) }),
      }),
    ]);

    card.addEventListener('keydown', (e) => {
      if (e.target === card && (e.key === 'Enter' || e.key === ' ')) {
        e.preventDefault();
        openDetailModal(manga);
      }
    });

    return card;
  }

  let lastLibrarySig = null;

  function computeLibrarySig(state) {
    const list = Array.isArray(state.library) ? state.library : [];
    const items = list
      .map((m) => `${m.id}:${m.title || ''}:${m.cover_url || ''}:${m.chapter_count || 0}`)
      .join('|');
    return `${state.libraryLoaded ? 1 : 0}|${items}`;
  }

  function render() {
    const state = getState();
    lastLibrarySig = computeLibrarySig(state);
    const allMangas = Array.isArray(state.library) ? state.library : [];
    const progressMap = loadReadingProgress();

    container.innerHTML = '';
    container.appendChild(
      el('div', { className: 'view-header' }, [
        el('div', {}, [
          el('h1', { className: 'view-title', text: t('library.title') }),
          el('p', { className: 'view-subtitle', text: t('library.subtitle') }),
        ]),
      ])
    );

    // Continue reading horizontal strip (max 6 sorted by ts desc)
    const continueEntries = Object.entries(progressMap)
      .map(([mangaId, p]) => {
        const manga = allMangas.find((m) => m.id === mangaId);
        if (!manga || !p?.chapterId) return null;
        return { manga, prog: p };
      })
      .filter(Boolean)
      .sort((a, b) => (b.prog.ts || 0) - (a.prog.ts || 0))
      .slice(0, 6);

    if (continueEntries.length > 0) {
      const strip = el('div', { className: 'lib-continue-strip' }, continueEntries.map(({ manga, prog }) => {
        const img = el('img', {
          className: 'lib-continue-cover',
          src: manga.cover_url || PLACEHOLDER_COVER,
          alt: manga.title || manga.id,
          loading: 'lazy',
          decoding: 'async',
        });
        img.addEventListener('error', () => {
          if (img.src !== location.origin + PLACEHOLDER_COVER) {
            img.src = PLACEHOLDER_COVER;
          }
        });
        return el('a', {
          className: 'lib-continue-card',
          href: readerHref(manga.id, prog.chapterId, 'library'),
        }, [
          img,
          el('div', { className: 'lib-continue-title', text: manga.title || manga.id }),
          el('div', { className: 'lib-continue-sub', text: t('library.readContinue') }),
        ]);
      }));

      container.appendChild(
        el('section', { className: 'lib-continue-section' }, [
          el('h2', { className: 'lib-section-heading', text: t('library.continueReading') }),
          strip,
        ])
      );
    }

    // Filter + Sort
    const q = searchQuery.trim().toLowerCase();
    let filtered = allMangas.filter((m) => {
      if (!q) return true;
      const title = String(m.title || '').toLowerCase();
      const author = String(m.author || '').toLowerCase();
      return title.includes(q) || author.includes(q);
    });

    if (sortMode === 'az') {
      filtered = [...filtered].sort((a, b) => String(a.title || '').localeCompare(String(b.title || ''), 'vi'));
    } else if (sortMode === 'chapters') {
      filtered = [...filtered].sort((a, b) => (b.chapter_count || 0) - (a.chapter_count || 0));
    }

    // Toolbar
    const inputSearch = el('input', {
      type: 'search',
      className: 'input lib-search',
      placeholder: t('library.searchPlaceholder'),
      value: searchQuery,
    });
    inputSearch.addEventListener('input', (e) => {
      searchQuery = e.target.value;
      renderGrid();
    });

    const selectSort = el('select', { className: 'select' }, [
      el('option', { value: 'recent', text: t('library.sortRecent'), selected: sortMode === 'recent' }),
      el('option', { value: 'az', text: t('library.sortAz'), selected: sortMode === 'az' }),
      el('option', { value: 'chapters', text: t('library.sortChapters'), selected: sortMode === 'chapters' }),
    ]);
    selectSort.addEventListener('change', (e) => {
      sortMode = e.target.value;
      render();
    });

    const btnRefresh = el('button', {
      type: 'button',
      className: 'btn btn-sm',
      text: t('library.refresh'),
      onClick: () => refreshLibrary(true),
    });

    const countEl = el('span', {
      className: 'mono text-sm muted',
      text: t('library.countSeries', { count: filtered.length }),
    });

    container.appendChild(
      el('div', { className: 'lib-toolbar' }, [
        el('div', { className: 'lib-toolbar-left' }, [inputSearch, selectSort]),
        el('div', { className: 'lib-toolbar-right' }, [countEl, btnRefresh]),
      ])
    );

    const gridWrap = el('div');
    container.appendChild(gridWrap);

    function renderGrid() {
      const qInner = searchQuery.trim().toLowerCase();
      let list = allMangas.filter((m) => {
        if (!qInner) return true;
        return String(m.title || '').toLowerCase().includes(qInner)
          || String(m.author || '').toLowerCase().includes(qInner);
      });
      if (sortMode === 'az') {
        list = [...list].sort((a, b) => String(a.title || '').localeCompare(String(b.title || ''), 'vi'));
      } else if (sortMode === 'chapters') {
        list = [...list].sort((a, b) => (b.chapter_count || 0) - (a.chapter_count || 0));
      }
      countEl.textContent = t('library.countSeries', { count: list.length });
      gridWrap.innerHTML = '';

      if (loading && !state.libraryLoaded) {
        const skelGrid = el('div', { className: 'lib-grid' });
        for (let i = 0; i < 6; i += 1) {
          skelGrid.appendChild(el('div', { className: 'skeleton lib-skeleton-card' }));
        }
        gridWrap.appendChild(skelGrid);
        return;
      }

      if (loadError) {
        gridWrap.appendChild(
          el('div', { className: 'empty-state' }, [
            el('p', { text: loadError }),
            el('button', {
              type: 'button',
              className: 'btn btn-primary btn-sm',
              text: t('common.retry'),
              onClick: () => refreshLibrary(true),
            }),
          ])
        );
        return;
      }

      if (list.length === 0) {
        gridWrap.appendChild(
          el('div', { className: 'empty-state' }, [
            el('h2', { text: t('library.emptyTitle') }),
            el('p', { text: t('library.emptyDesc') }),
            el('button', {
              type: 'button',
              className: 'btn btn-primary btn-sm',
              text: t('library.goAdd'),
              onClick: () => onNavigate?.('add'),
            }),
          ])
        );
        return;
      }

      const grid = el('div', { className: 'lib-grid' }, list.map(createCoverCard));
      gridWrap.appendChild(grid);
    }

    renderGrid();
  }

  refreshLibrary(false);
  return {
    update: (state) => {
      if (computeLibrarySig(state) !== lastLibrarySig) {
        render();
      }
      checkHashMangaOpen();
    },
  };
}
