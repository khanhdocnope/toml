/**
 * Fetch wrapper for mangadl backend
 */

import { runInAppVerifyModal } from './components/verify-modal.js';

let cachedEmbeddedWebView = null;

export class ApiError extends Error {
  constructor(message, { status = 0, code = 'UNKNOWN', hint = '' } = {}) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
    this.hint = hint;
  }
}

async function request(url, options = {}) {
  const isFormData = typeof FormData !== 'undefined' && options.body instanceof FormData;
  const opts = {
    headers: {
      Accept: 'application/json',
      ...(options.body && !isFormData ? { 'Content-Type': 'application/json' } : {}),
      ...(options.headers || {}),
    },
    ...options,
  };

  let res;
  try {
    res = await fetch(url, opts);
  } catch (err) {
    throw new ApiError('Không thể kết nối tới máy chủ cục bộ.', {
      status: 0,
      code: 'NETWORK',
      hint: 'Kiểm tra xem server mangadl đang chạy hay chưa.',
    });
  }

  let data = null;
  const text = await res.text();
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = { raw: text };
    }
  }

  if (!res.ok) {
    const errObj = data?.error || (typeof data?.detail === 'object' ? data.detail : null);
    const code = errObj?.code || `HTTP_${res.status}`;
    const message =
      errObj?.message ||
      (typeof data?.detail === 'string' ? data.detail : null) ||
      `Lỗi máy chủ (${res.status})`;
    const hint = errObj?.hint || '';
    throw new ApiError(message, { status: res.status, code, hint });
  }

  return data;
}

export const api = {
  // Resolve URL (chapter / series / unknown)
  resolve(url, kindHint = 'auto') {
    const payload = { url };
    if (kindHint === 'series' || kindHint === 'chapter') {
      payload.kind_hint = kindHint;
    }
    return request('/api/resolve', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  },

  // Jobs / Queue
  createJobs(payload) {
    return request('/api/jobs', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  },

  listJobs(params = {}) {
    const qs = new URLSearchParams();
    if (params.status) qs.set('status', params.status);
    if (params.limit != null) qs.set('limit', String(params.limit));
    if (params.offset != null) qs.set('offset', String(params.offset));
    const q = qs.toString();
    return request(`/api/jobs${q ? `?${q}` : ''}`);
  },

  getJob(jobId, limit = 200, offset = 0) {
    return request(`/api/jobs/${encodeURIComponent(jobId)}?limit=${limit}&offset=${offset}`);
  },

  pauseJob(jobId) {
    return request(`/api/jobs/${encodeURIComponent(jobId)}/pause`, { method: 'POST' });
  },

  resumeJob(jobId) {
    return request(`/api/jobs/${encodeURIComponent(jobId)}/resume`, { method: 'POST' });
  },

  cancelJob(jobId) {
    return request(`/api/jobs/${encodeURIComponent(jobId)}/cancel`, { method: 'POST' });
  },

  retryJob(jobId) {
    return request(`/api/jobs/${encodeURIComponent(jobId)}/retry`, { method: 'POST' });
  },

  retryFailedImages(jobId) {
    return request(`/api/jobs/${encodeURIComponent(jobId)}/retry-failed`, { method: 'POST' });
  },

  exportJob(jobId, formats, force = false) {
    return request(`/api/jobs/${encodeURIComponent(jobId)}/export`, {
      method: 'POST',
      body: JSON.stringify({ formats, force }),
    });
  },

  deleteJob(jobId, deleteFiles = false) {
    return request(`/api/jobs/${encodeURIComponent(jobId)}?delete_files=${deleteFiles ? 'true' : 'false'}`, {
      method: 'DELETE',
    });
  },

  reorderJobs(jobIds) {
    return request('/api/jobs/reorder', {
      method: 'POST',
      body: JSON.stringify({ job_ids: jobIds }),
    });
  },

  pauseAllJobs() {
    return request('/api/jobs/pause-all', { method: 'POST' });
  },

  exportMergedBatch(batchId, formats = ['cbz']) {
    return request(`/api/batches/${encodeURIComponent(batchId)}/export-merged`, {
      method: 'POST',
      body: JSON.stringify({ formats }),
    });
  },

  downloadJobUrl(jobId, format = 'cbz') {
    return `/api/jobs/${encodeURIComponent(jobId)}/download?format=${encodeURIComponent(format)}`;
  },

  thumbUrl(jobId, idx) {
    return `/api/thumbs/${encodeURIComponent(jobId)}/${encodeURIComponent(idx)}`;
  },

  // Library & Folder
  getLibrary() {
    return request('/api/library');
  },

  deleteManga(mangaId, deleteHistory = true) {
    const q = deleteHistory ? '?delete_history=true' : '?delete_history=false';
    return request(`/api/library/${encodeURIComponent(mangaId)}${q}`, {
      method: 'DELETE',
    });
  },

  updateMangaMetadata(mangaId, { title, cover_url } = {}) {
    const payload = {};
    if (title !== undefined) payload.title = title;
    if (cover_url !== undefined) payload.cover_url = cover_url;
    return request(`/api/library/${encodeURIComponent(mangaId)}`, {
      method: 'PATCH',
      body: JSON.stringify(payload),
    });
  },

  uploadMangaCover(mangaId, file) {
    const fd = new FormData();
    fd.append('file', file);
    return request(`/api/library/${encodeURIComponent(mangaId)}/cover`, {
      method: 'POST',
      body: fd,
    });
  },

  openFolder(path) {
    return request('/api/open-folder', {
      method: 'POST',
      body: JSON.stringify({ path }),
    });
  },
  pickFolder(path = '') {
    return request('/api/pick-folder', {
      method: 'POST',
      body: JSON.stringify({ path }),
    });
  },

  // Settings
  getSettings() {
    return request('/api/settings');
  },

  updateSettings(patch) {
    return request('/api/settings', {
      method: 'PUT',
      body: JSON.stringify(patch),
    });
  },

  // Cookies
  getCookies() {
    return request('/api/cookies');
  },

  saveCookies(domain, content, localStorage = '') {
    const body = { domain, content };
    if (localStorage) body.local_storage = localStorage;
    return request('/api/cookies', {
      method: 'POST',
      body: JSON.stringify(body),
    });
  },

  deleteCookies(domain) {
    return request(`/api/cookies/${encodeURIComponent(domain)}`, {
      method: 'DELETE',
    });
  },

  async verifyBrowser(url, timeoutSec = 180) {
    if (cachedEmbeddedWebView === null) {
      try {
        const health = await request('/api/health');
        cachedEmbeddedWebView = Boolean(health?.embedded_webview);
      } catch {
        cachedEmbeddedWebView = false;
      }
    }
    if (cachedEmbeddedWebView) {
      return runInAppVerifyModal(url, timeoutSec, request);
    }
    return request('/api/cookies/verify-browser', {
      method: 'POST',
      body: JSON.stringify({ url, timeout_sec: timeoutSec }),
    });
  },

  cancelVerifyBrowser() {
    return request('/api/cookies/verify-browser/cancel', { method: 'POST' });
  },

  // Health & Logs
  getHealth() {
    return request('/api/health');
  },

  getLogs() {
    return request('/api/logs');
  },

  clearLogs() {
    return request('/api/logs', { method: 'DELETE' });
  },

  // UI OTA Sync
  getUiUpdateStatus() {
    return request('/api/ui-update/status');
  },

  syncUiUpdate(manifestUrl) {
    const body = manifestUrl ? JSON.stringify({ manifest_url: manifestUrl }) : JSON.stringify({});
    return request('/api/ui-update/sync', { method: 'POST', body });
  },

  resetUiUpdate() {
    return request('/api/ui-update/reset', { method: 'POST' });
  },

  // App Binary Auto-Update (GitHub Releases)
  getAppUpdateStatus() {
    return request('/api/app-update/status');
  },

  checkAppUpdate(repo) {
    const body = repo ? JSON.stringify({ repo }) : JSON.stringify({});
    return request('/api/app-update/check', { method: 'POST', body });
  },

  restartAppForUpdate() {
    return request('/api/app-update/restart', { method: 'POST' });
  },

  clearPendingAppUpdate() {
    return request('/api/app-update/pending', { method: 'DELETE' });
  },
};
