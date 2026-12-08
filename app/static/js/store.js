/**
 * Simple reactive state store with pub/sub and theme/preference helpers
 */

const THEME_STORAGE_KEY = 'mangadl_theme';
const FORMATS_STORAGE_KEY = 'mangadl_formats';
const KEEP_ADD_SCAN_FLAG_KEY = 'mangadl_keep_add_scan_state';
const ADD_SCAN_STATE_KEY = 'mangadl_add_scan_state';

export function isKeepAddScanEnabled() {
  try {
    return localStorage.getItem(KEEP_ADD_SCAN_FLAG_KEY) === '1';
  } catch {
    return false;
  }
}

export function setKeepAddScanStateFlag(enabled) {
  try {
    localStorage.setItem(KEEP_ADD_SCAN_FLAG_KEY, enabled ? '1' : '0');
    if (!enabled) {
      localStorage.removeItem(ADD_SCAN_STATE_KEY);
    }
  } catch {
    // ignore
  }
}

export function loadSavedAddScanState() {
  if (!isKeepAddScanEnabled()) return null;
  try {
    const raw = localStorage.getItem(ADD_SCAN_STATE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === 'object' ? parsed : null;
  } catch {
    return null;
  }
}

export function saveAddScanState(s = state) {
  if (!isKeepAddScanEnabled()) return;
  try {
    const payload = {
      urlInput: s.urlInput || '',
      resolveKindHint: s.resolveKindHint || 'auto',
      resolveResult: s.resolveResult || null,
      selectedChapterKeys: Array.isArray(s.selectedChapterKeys) ? s.selectedChapterKeys : [],
    };
    localStorage.setItem(ADD_SCAN_STATE_KEY, JSON.stringify(payload));
  } catch {
    // ignore storage quota errors
  }
}

export function clearAddScanState() {
  try {
    localStorage.removeItem(ADD_SCAN_STATE_KEY);
  } catch {
    // ignore
  }
}

export function resolveEffectiveTheme(mode) {
  if (mode === 'light' || mode === 'dark') return mode;
  if (typeof window !== 'undefined' && window.matchMedia) {
    return window.matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
  }
  return 'dark';
}

export function applyTheme(mode) {
  const effective = resolveEffectiveTheme(mode || 'system');
  document.documentElement.setAttribute('data-theme', effective);
  try {
    localStorage.setItem(THEME_STORAGE_KEY, mode || 'system');
  } catch {
    // ignore storage errors
  }
}

export function getSavedTheme() {
  try {
    return localStorage.getItem(THEME_STORAGE_KEY) || 'system';
  } catch {
    return 'system';
  }
}

export function getSavedFormats(fallback = ['cbz']) {
  try {
    const raw = localStorage.getItem(FORMATS_STORAGE_KEY);
    if (!raw) return [...fallback];
    const parsed = JSON.parse(raw);
    if (Array.isArray(parsed) && parsed.length > 0) return parsed;
  } catch {
    // ignore
  }
  return [...fallback];
}

export function saveFormats(formats) {
  try {
    localStorage.setItem(FORMATS_STORAGE_KEY, JSON.stringify(formats));
  } catch {
    // ignore
  }
}

const savedAddScan = loadSavedAddScanState();

const initialState = {
  view: 'add', // 'add' | 'queue' | 'history' | 'settings'
  theme: getSavedTheme(),
  sseStatus: 'connecting', // 'connecting' | 'connected' | 'reconnecting' | 'error'
  appUpdate: null,

  // Add / Resolve
  urlInput: savedAddScan?.urlInput || '',
  resolveKindHint: savedAddScan?.resolveKindHint || 'auto',
  resolving: false,
  resolveResult: savedAddScan?.resolveResult || null,
  resolveError: null,
  selectedChapterKeys: Array.isArray(savedAddScan?.selectedChapterKeys) ? savedAddScan.selectedChapterKeys : [],
  selectedFormats: getSavedFormats(['cbz']),

  // Queue & Jobs
  jobs: [],
  jobsLoaded: false,
  selectedJobId: null,
  selectedJobDetail: null,
  jobLogs: {}, // { [jobId]: [{ level, message, ts }] }

  // Library
  library: [],
  libraryLoaded: false,

  // Settings & Cookies & Health
  settings: null,
  cookies: [],
  health: null,
};

let state = { ...initialState };
const listeners = new Set();

export function getState() {
  return state;
}

export function setState(patch) {
  const next = typeof patch === 'function' ? patch(state) : patch;
  if (!next || next === state) return state;
  state = { ...state, ...next };
  listeners.forEach((fn) => {
    try {
      fn(state);
    } catch (err) {
      console.error('Store subscriber error:', err);
    }
  });
  return state;
}

export function subscribe(listener) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

// Helper selectors
export const ACTIVE_JOB_STATUSES = new Set(['queued', 'resolving', 'downloading', 'exporting', 'paused']);
export const RUNNING_JOB_STATUSES = new Set(['resolving', 'downloading', 'exporting']);
export const FINISHED_JOB_STATUSES = new Set(['completed', 'partial', 'failed', 'cancelled']);

export function getQueueJobs(s = state) {
  return s.jobs.filter((j) => ACTIVE_JOB_STATUSES.has(j.status));
}

export function getHistoryJobs(s = state) {
  return s.jobs.filter((j) => FINISHED_JOB_STATUSES.has(j.status));
}

export function upsertJobInStore(job) {
  if (!job || job.id == null) return;
  setState((prev) => {
    const idx = prev.jobs.findIndex((j) => String(j.id) === String(job.id));
    let nextJobs;
    if (idx >= 0) {
      nextJobs = prev.jobs.slice();
      nextJobs[idx] = { ...nextJobs[idx], ...job };
    } else {
      nextJobs = [job, ...prev.jobs];
    }

    let nextDetail = prev.selectedJobDetail;
    if (nextDetail && String(nextDetail.id) === String(job.id)) {
      nextDetail = { ...nextDetail, ...job };
    }
    return { jobs: nextJobs, selectedJobDetail: nextDetail };
  });
}
