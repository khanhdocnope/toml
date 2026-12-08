/**
 * Server-Sent Events (/api/events) client with auto-reconnect and job resync
 */

import { api } from './api.js';
import { applyTheme, getState, setState, upsertJobInStore } from './store.js';
import { showToast } from './components/toast.js';

let eventSource = null;
let reconnectTimer = null;
let hasConnectedOnce = false;
let backoffMs = 1000;
let fetchingDetailForJob = null;
let lastNotifiedAppUpdateVersion = null;

export function notifyAppUpdateReady(info) {
  const version = info?.version || info?.latest_version || '';
  if (!version || lastNotifiedAppUpdateVersion === version) return;
  lastNotifiedAppUpdateVersion = version;
  showToast({
    type: 'ok',
    title: `Đã tải bản cập nhật mới (v${version})`,
    message: 'Ứng dụng sẽ tự động cập nhật khi khởi động lại.',
    actionLabel: 'Khởi động lại ngay',
    onAction: async () => {
      try {
        await api.restartAppForUpdate();
      } catch (err) {
        showToast({ type: 'err', message: err.message || 'Không thể khởi động lại.' });
      }
    },
    duration: 0,
  });
}

export async function syncJobs() {
  try {
    const res = await api.listJobs({ limit: 200, offset: 0 });
    const jobs = Array.isArray(res) ? res : (res?.jobs || []);
    setState({ jobs, jobsLoaded: true });

    const { selectedJobId } = getState();
    if (selectedJobId != null) {
      try {
        const detail = await api.getJob(selectedJobId, 2000, 0);
        setState({ selectedJobDetail: detail });
      } catch {
        // ignore if deleted
      }
    }
  } catch (err) {
    console.warn('Failed to sync jobs:', err);
    setState({ jobsLoaded: true });
  }
}

export function connectEvents() {
  if (eventSource) {
    eventSource.close();
    eventSource = null;
  }
  if (reconnectTimer) {
    clearTimeout(reconnectTimer);
    reconnectTimer = null;
  }

  setState({ sseStatus: hasConnectedOnce ? 'reconnecting' : 'connecting' });

  const es = new EventSource('/api/events');
  eventSource = es;

  es.onopen = () => {
    const wasReconnect = hasConnectedOnce;
    hasConnectedOnce = true;
    backoffMs = 1000;
    setState({ sseStatus: 'connected' });
    if (wasReconnect) {
      syncJobs();
    }
  };

  es.onerror = () => {
    if (eventSource) {
      eventSource.close();
      eventSource = null;
    }
    setState({ sseStatus: 'reconnecting' });
    scheduleReconnect();
  };

  es.addEventListener('job.created', (ev) => {
    const payload = safeJson(ev.data);
    const job = payload?.job || payload;
    if (job) upsertJobInStore(job);
  });

  es.addEventListener('job.updated', (ev) => {
    const payload = safeJson(ev.data);
    if (!payload) return;
    upsertJobInStore(payload);
    const { selectedJobId, selectedJobDetail } = getState();
    if (
      selectedJobId != null &&
      String(selectedJobId) === String(payload.id) &&
      (payload.total_images || 0) > 0 &&
      (!selectedJobDetail || !Array.isArray(selectedJobDetail.images) || selectedJobDetail.images.length === 0) &&
      String(fetchingDetailForJob) !== String(payload.id)
    ) {
      fetchingDetailForJob = payload.id;
      api.getJob(payload.id, 2000, 0)
        .then((detail) => {
          if (String(getState().selectedJobId) === String(payload.id)) {
            setState({ selectedJobDetail: detail });
          }
        })
        .catch(() => {})
        .finally(() => {
          if (String(fetchingDetailForJob) === String(payload.id)) {
            fetchingDetailForJob = null;
          }
        });
    }
    if (payload.status === 'completed') {
      refreshLibraryQuietly();
    }
  });

  es.addEventListener('image.saved', (ev) => {
    const payload = safeJson(ev.data);
    if (!payload) return;
    updateSelectedJobImage(payload.job_id, payload.idx, {
      status: 'done',
      thumb_url: payload.thumb_url,
    });
  });

  es.addEventListener('image.failed', (ev) => {
    const payload = safeJson(ev.data);
    if (!payload) return;
    updateSelectedJobImage(payload.job_id, payload.idx, {
      status: 'failed',
      error_code: payload.error_code,
      error_message: payload.error_message,
    });
  });

  es.addEventListener('export.done', (ev) => {
    const payload = safeJson(ev.data);
    if (!payload) return;
    if (payload.format) {
      showToast({
        type: 'ok',
        message: `Đã xuất ${String(payload.format).toUpperCase()}`,
      });
    }
    syncJobs();
    refreshLibraryQuietly();
  });

  es.addEventListener('log', (ev) => {
    const payload = safeJson(ev.data);
    if (!payload || payload.job_id == null) return;
    const jid = String(payload.job_id);
    setState((prev) => {
      const existing = prev.jobLogs[jid] || [];
      const next = [...existing.slice(-99), payload];
      return {
        jobLogs: { ...prev.jobLogs, [jid]: next },
      };
    });
  });

  es.addEventListener('settings.updated', (ev) => {
    const payload = safeJson(ev.data);
    if (!payload) return;
    const settings = payload.settings || payload;
    setState({ settings });
    if (settings.theme) {
      applyTheme(settings.theme);
      setState({ theme: settings.theme });
    }
  });

  es.addEventListener('app_update.status', (ev) => {
    const payload = safeJson(ev.data);
    if (!payload) return;
    setState({ appUpdate: payload });
    if (payload.ready_to_restart) {
      notifyAppUpdateReady(payload);
    }
  });

  es.addEventListener('app_update.ready', (ev) => {
    const payload = safeJson(ev.data);
    if (!payload) return;
    setState((prev) => ({
      appUpdate: {
        ...(prev.appUpdate || {}),
        ...payload,
        status: 'ready_to_install',
        ready_to_restart: true,
        latest_version: payload.version || prev.appUpdate?.latest_version,
      },
    }));
    notifyAppUpdateReady(payload);
  });

  // Fallback for unnamed SSE messages
  es.onmessage = (ev) => {
    const payload = safeJson(ev.data);
    if (payload && payload.id != null && payload.status) {
      upsertJobInStore(payload);
    }
  };
}

function scheduleReconnect() {
  if (reconnectTimer) return;
  const delay = backoffMs;
  backoffMs = Math.min(10000, Math.round(backoffMs * 1.5));
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null;
    connectEvents();
  }, delay);
}

function updateSelectedJobImage(jobId, idx, patch) {
  const { selectedJobDetail } = getState();
  if (!selectedJobDetail || String(selectedJobDetail.id) !== String(jobId)) return;
  if (!Array.isArray(selectedJobDetail.images)) return;

  const images = selectedJobDetail.images.slice();
  const pos = images.findIndex((img) => Number(img.idx) === Number(idx));
  if (pos >= 0) {
    images[pos] = { ...images[pos], ...patch };
  } else {
    images.push({ idx, ...patch });
    images.sort((a, b) => Number(a.idx) - Number(b.idx));
  }
  setState({ selectedJobDetail: { ...selectedJobDetail, images } });
}

async function refreshLibraryQuietly() {
  try {
    const lib = await api.getLibrary();
    const mangas = Array.isArray(lib) ? lib : (lib?.mangas || []);
    setState({ library: mangas, libraryLoaded: true });
  } catch {
    // ignore
  }
}

function safeJson(raw) {
  try {
    return JSON.parse(raw);
  } catch {
    return null;
  }
}
