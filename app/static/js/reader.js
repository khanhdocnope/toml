/**
 * Offline Webtoon & Manga Reader
 * Supports Webtoon (vertical scroll) & Manga (page-by-page) modes
 */

import { t } from './i18n.js';
import { applyTheme, getSavedTheme } from './store.js';

let currentMangaId = '';
let currentChapterId = '';
let mangaTitle = '';
let chapterTitle = '';
let chaptersList = [];
let pages = [];
let currentPageIndex = 0;
let currentMode = 'webtoon'; // 'webtoon' | 'manga'
let zoomLevel = 100;

const elMangaTitle = document.getElementById('readerMangaTitle');
const elChapterTitle = document.getElementById('readerChapterTitle');
const elChapterSelect = document.getElementById('chapterSelect');
const elBtnPrevChap = document.getElementById('btnPrevChapter');
const elBtnNextChap = document.getElementById('btnNextChapter');
const elBtnWebtoon = document.getElementById('btnWebtoonMode');
const elBtnManga = document.getElementById('btnMangaMode');
const elBtnZoomIn = document.getElementById('btnZoomIn');
const elBtnZoomOut = document.getElementById('btnZoomOut');
const elBtnZoomReset = document.getElementById('btnZoomReset');
const elBtnFullscreen = document.getElementById('btnFullscreen');

const elProgressBarFill = document.getElementById('progressBarFill');
const elCurrentPageNum = document.getElementById('currentPageNum');
const elTotalPagesNum = document.getElementById('totalPagesNum');

const elLoading = document.getElementById('readerLoading');
const elError = document.getElementById('readerError');
const elErrorMsg = document.getElementById('readerErrorMsg');
const elWebtoonView = document.getElementById('webtoonView');
const elMangaView = document.getElementById('mangaView');
const elMangaCurrentImg = document.getElementById('mangaCurrentImg');
const elZonePrev = document.getElementById('zonePrev');
const elZoneNext = document.getElementById('zoneNext');

const PROGRESS_KEY = 'mangadl_progress';
let progressSaveTimer = null;

function saveReadingProgress(mangaId, chapterId, pageIdx) {
  if (!mangaId || !chapterId) return;
  try {
    const raw = localStorage.getItem(PROGRESS_KEY);
    const map = raw ? JSON.parse(raw) : {};
    const safeMap = map && typeof map === 'object' ? map : {};
    safeMap[mangaId] = {
      chapterId,
      page: Number(pageIdx) || 0,
      ts: Date.now(),
    };
    localStorage.setItem(PROGRESS_KEY, JSON.stringify(safeMap));
  } catch {
    // ignore storage errors
  }
}

function scheduleProgressSave(mangaId, chapterId, pageIdx) {
  if (progressSaveTimer) clearTimeout(progressSaveTimer);
  progressSaveTimer = setTimeout(() => {
    saveReadingProgress(mangaId, chapterId, pageIdx);
  }, 500);
}

function init() {
  applyTheme(getSavedTheme());

  const params = new URLSearchParams(window.location.search);
  currentMangaId = params.get('manga_id') || '';
  currentChapterId = params.get('chapter_id') || '';
  const fromView = params.get('from') || '';

  if (fromView === 'library') {
    const backLink = document.getElementById('readerBackLink');
    const backLabel = document.getElementById('readerBackLabel');
    const errBackLink = document.getElementById('readerErrorBackLink');
    if (backLink) {
      backLink.href = '/#library';
      backLink.title = t('reader.backToLibrary');
    }
    if (backLabel) backLabel.textContent = t('reader.backToLibrary');
    if (errBackLink) {
      errBackLink.href = '/#library';
      errBackLink.textContent = t('reader.backToLibrary');
    }
  }

  const savedMode = localStorage.getItem('reader_mode');
  if (savedMode === 'manga' || savedMode === 'webtoon') {
    currentMode = savedMode;
  }

  if (!currentMangaId) {
    showError(t('reader.noMangaId'));
    return;
  }

  setupEventListeners();
  updateModeUI();
  loadChapterData(currentMangaId, currentChapterId);
}

async function loadChapterData(mangaId, chapterId) {
  elLoading.classList.remove('hidden');
  elError.classList.add('hidden');
  elWebtoonView.classList.add('hidden');
  elMangaView.classList.add('hidden');

  try {
    const endpoint = chapterId
      ? `/api/read/${encodeURIComponent(mangaId)}/${encodeURIComponent(chapterId)}`
      : `/api/read/${encodeURIComponent(mangaId)}/latest`;

    const res = await fetch(endpoint);
    if (!res.ok) {
      throw new Error(t('reader.loadFailed', { status: `${res.status} ${res.statusText}` }));
    }
    const data = await res.json();

    mangaTitle = data.manga_title || data.title || mangaId;
    chapterTitle = data.chapter_title || (data.chapter_id ? `Chapter ${data.chapter_id}` : 'Chapter');
    currentChapterId = data.chapter_id || chapterId;
    chaptersList = data.chapters || [];
    pages = (data.pages || []).map((p) => (typeof p === 'string' ? p : (p.url || p.path)));

    elMangaTitle.textContent = mangaTitle;
    elChapterTitle.textContent = chapterTitle;
    document.title = `${chapterTitle} — ${mangaTitle} | mangadl`;

    renderChapterSelector();

    if (!pages || pages.length === 0) {
      throw new Error(t('reader.noPages'));
    }

    elTotalPagesNum.textContent = String(pages.length);
    currentPageIndex = 0;
    saveReadingProgress(currentMangaId, currentChapterId, 0);

    elLoading.classList.add('hidden');
    if (currentMode === 'webtoon') {
      renderWebtoonMode();
    } else {
      renderMangaMode();
    }
  } catch (err) {
    console.error('Reader error:', err);
    showError(err.message);
  }
}

function showError(msg) {
  elLoading.classList.add('hidden');
  elWebtoonView.classList.add('hidden');
  elMangaView.classList.add('hidden');
  elError.classList.remove('hidden');
  elErrorMsg.textContent = msg;
}

function renderChapterSelector() {
  elChapterSelect.innerHTML = '';

  if (chaptersList.length === 0) {
    const opt = document.createElement('option');
    opt.value = currentChapterId;
    opt.textContent = chapterTitle || currentChapterId;
    elChapterSelect.appendChild(opt);
    elBtnPrevChap.disabled = true;
    elBtnNextChap.disabled = true;
    return;
  }

  let currentIndexInList = -1;
  chaptersList.forEach((c, idx) => {
    const opt = document.createElement('option');
    const num = c.chapter_number ?? c.number ?? '';
    const cid = c.id !== undefined ? String(c.id) : (num !== '' ? String(num) : String(idx));
    opt.value = cid;
    opt.textContent = c.title
      ? (num !== '' ? `Ch. ${num}: ${c.title}` : c.title)
      : `Chapter ${num !== '' ? num : cid}`;
    if (cid === String(currentChapterId)) {
      opt.selected = true;
      currentIndexInList = idx;
    }
    elChapterSelect.appendChild(opt);
  });

  elBtnPrevChap.disabled = currentIndexInList <= 0;
  elBtnNextChap.disabled = currentIndexInList < 0 || currentIndexInList >= chaptersList.length - 1;
}

function navigateChapter(chapterId) {
  const url = new URL(window.location.href);
  url.searchParams.set('manga_id', currentMangaId);
  url.searchParams.set('chapter_id', chapterId);
  window.location.href = url.toString();
}

function renderWebtoonMode() {
  elMangaView.classList.add('hidden');
  elWebtoonView.classList.remove('hidden');
  elWebtoonView.innerHTML = '';

  pages.forEach((src, idx) => {
    const wrap = document.createElement('div');
    wrap.className = 'webtoon-image-wrap';
    wrap.setAttribute('data-page-index', String(idx));

    const img = document.createElement('img');
    img.className = 'webtoon-img';
    img.loading = idx > 3 ? 'lazy' : 'eager';
    img.src = src;
    img.alt = `Trang ${idx + 1}`;

    img.onload = () => {
      wrap.classList.add('loaded');
    };

    img.onerror = () => {
      wrap.classList.add('loaded');
      wrap.innerHTML = `<div style="padding:36px; text-align:center; color:var(--muted);">${t('reader.pageFailed', { num: idx + 1 })}</div>`;
    };

    wrap.appendChild(img);
    elWebtoonView.appendChild(wrap);
  });

  applyZoom();
  updateScrollProgress();
}

function renderMangaMode() {
  elWebtoonView.classList.add('hidden');
  elMangaView.classList.remove('hidden');
  showMangaPage(currentPageIndex);
}

function showMangaPage(index) {
  let idx = index;
  if (idx < 0) idx = 0;
  if (idx >= pages.length) idx = pages.length - 1;

  currentPageIndex = idx;
  elMangaCurrentImg.src = pages[currentPageIndex];
  elCurrentPageNum.textContent = String(currentPageIndex + 1);
  scheduleProgressSave(currentMangaId, currentChapterId, currentPageIndex);

  const pct = ((currentPageIndex + 1) / pages.length) * 100;
  elProgressBarFill.style.width = `${pct}%`;

  if (currentPageIndex + 1 < pages.length) {
    const nextImg = new Image();
    nextImg.src = pages[currentPageIndex + 1];
  }
}

function prevPage() {
  if (currentPageIndex > 0) {
    showMangaPage(currentPageIndex - 1);
  } else {
    const prevOption = elChapterSelect.selectedIndex > 0
      ? elChapterSelect.options[elChapterSelect.selectedIndex - 1]
      : null;
    if (prevOption && window.confirm(t('reader.prevChapterConfirm'))) {
      navigateChapter(prevOption.value);
    }
  }
}

function nextPage() {
  if (currentPageIndex < pages.length - 1) {
    showMangaPage(currentPageIndex + 1);
  } else {
    const nextOption = elChapterSelect.selectedIndex < elChapterSelect.options.length - 1
      ? elChapterSelect.options[elChapterSelect.selectedIndex + 1]
      : null;
    if (nextOption && window.confirm(t('reader.nextChapterConfirm'))) {
      navigateChapter(nextOption.value);
    }
  }
}

function applyZoom() {
  if (currentMode === 'webtoon') {
    if (window.innerWidth <= 768) {
      elWebtoonView.style.maxWidth = 'none';
      elWebtoonView.style.width = `${zoomLevel}%`;
    } else {
      elWebtoonView.style.width = '100%';
      const baseWidth = 800;
      const targetWidth = Math.max(400, Math.min(1600, Math.round(baseWidth * (zoomLevel / 100))));
      elWebtoonView.style.maxWidth = `${targetWidth}px`;
    }
  } else {
    elMangaCurrentImg.style.transform = zoomLevel === 100 ? 'none' : `scale(${zoomLevel / 100})`;
  }
  elBtnZoomReset.textContent = `${zoomLevel}%`;
}

function updateScrollProgress() {
  if (currentMode !== 'webtoon' || pages.length === 0) return;

  const scrollTop = window.scrollY || document.documentElement.scrollTop;
  const scrollHeight = document.documentElement.scrollHeight - window.innerHeight;
  const pct = scrollHeight > 0 ? Math.min(100, Math.max(0, (scrollTop / scrollHeight) * 100)) : 0;

  elProgressBarFill.style.width = `${pct}%`;

  const pageWraps = elWebtoonView.querySelectorAll('.webtoon-image-wrap');
  let visiblePage = 0;
  const viewportMiddle = scrollTop + (window.innerHeight / 2);

  pageWraps.forEach((wrap, i) => {
    const top = wrap.offsetTop;
    const bottom = top + wrap.offsetHeight;
    if (viewportMiddle >= top && viewportMiddle <= bottom) {
      visiblePage = i;
    }
  });

  elCurrentPageNum.textContent = String(visiblePage + 1);
  scheduleProgressSave(currentMangaId, currentChapterId, visiblePage);
}

function setMode(mode) {
  currentMode = mode;
  localStorage.setItem('reader_mode', mode);
  updateModeUI();

  if (currentMode === 'webtoon') {
    renderWebtoonMode();
  } else {
    renderMangaMode();
  }
}

function updateModeUI() {
  const isWebtoon = currentMode === 'webtoon';
  elBtnWebtoon.classList.toggle('active', isWebtoon);
  elBtnManga.classList.toggle('active', !isWebtoon);
  elBtnWebtoon.setAttribute('aria-pressed', String(isWebtoon));
  elBtnManga.setAttribute('aria-pressed', String(!isWebtoon));
}

function setupEventListeners() {
  elBtnWebtoon.addEventListener('click', () => setMode('webtoon'));
  elBtnManga.addEventListener('click', () => setMode('manga'));

  elChapterSelect.addEventListener('change', (e) => {
    if (e.target.value) navigateChapter(e.target.value);
  });

  elBtnPrevChap.addEventListener('click', () => {
    const idx = elChapterSelect.selectedIndex;
    if (idx > 0) navigateChapter(elChapterSelect.options[idx - 1].value);
  });
  elBtnNextChap.addEventListener('click', () => {
    const idx = elChapterSelect.selectedIndex;
    if (idx < elChapterSelect.options.length - 1) {
      navigateChapter(elChapterSelect.options[idx + 1].value);
    }
  });

  elBtnZoomIn.addEventListener('click', () => {
    zoomLevel = Math.min(200, zoomLevel + 15);
    applyZoom();
  });
  elBtnZoomOut.addEventListener('click', () => {
    zoomLevel = Math.max(50, zoomLevel - 15);
    applyZoom();
  });
  elBtnZoomReset.addEventListener('click', () => {
    zoomLevel = 100;
    applyZoom();
  });

  elBtnFullscreen.addEventListener('click', () => {
    if (!document.fullscreenElement) {
      document.documentElement.requestFullscreen().catch(() => {});
    } else {
      document.exitFullscreen().catch(() => {});
    }
  });

  elZonePrev.addEventListener('click', prevPage);
  elZoneNext.addEventListener('click', nextPage);

  // Tap center reading area to toggle top/bottom reader controls on mobile & desktop
  elWebtoonView.addEventListener('click', (e) => {
    if (e.target.closest('a, button, input, select')) return;
    document.body.classList.toggle('reader-ui-hidden');
  });
  const elMangaStage = document.getElementById('mangaStage');
  if (elMangaStage) {
    elMangaStage.addEventListener('click', () => {
      document.body.classList.toggle('reader-ui-hidden');
    });
  }

  window.addEventListener('scroll', updateScrollProgress, { passive: true });

  window.addEventListener('keydown', (e) => {
    if (['INPUT', 'SELECT', 'TEXTAREA'].includes(e.target.tagName)) return;

    switch (e.key) {
      case 'ArrowLeft':
        prevPage();
        break;
      case 'ArrowRight':
      case ' ':
        e.preventDefault();
        nextPage();
        break;
      case 'f':
      case 'F':
        elBtnFullscreen.click();
        break;
      case 'm':
      case 'M':
        setMode(currentMode === 'webtoon' ? 'manga' : 'webtoon');
        break;
      case '+':
      case '=':
        elBtnZoomIn.click();
        break;
      case '-':
        elBtnZoomOut.click();
        break;
      case '0':
        elBtnZoomReset.click();
        break;
    }
  });
}

if (document.readyState === 'loading') {
  document.addEventListener('DOMContentLoaded', init);
} else {
  init();
}
