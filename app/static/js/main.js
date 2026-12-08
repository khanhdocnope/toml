/**
 * mangadl — Main SPA Entrypoint ("Công cụ yên tĩnh")
 */

import { api } from './api.js';
import { t } from './i18n.js';
import {
  applyTheme,
  clearAddScanState,
  getQueueJobs,
  getSavedFormats,
  getState,
  RUNNING_JOB_STATUSES,
  saveAddScanState,
  saveFormats,
  setKeepAddScanStateFlag,
  setState,
  subscribe,
} from './store.js';
import { connectEvents, notifyAppUpdateReady, syncJobs } from './events.js';
import { mountAddView } from './views/add.js';
import { mountQueueView } from './views/queue.js';
import { mountLibraryView } from './views/library.js';
import { mountHistoryView } from './views/history.js';
import { mountSettingsView } from './views/settings.js';
import { showToast } from './components/toast.js';
import { isSetupCompleted, openSetupWizard } from './components/setup-wizard.js';
import { initChristmasTheme } from './components/christmas-fx.js';

const VALID_VIEWS = new Set(['add', 'queue', 'library', 'history', 'settings']);

function parseHashRoute() {
  const raw = (window.location.hash || '').replace(/^#\/?/, '').trim();
  const qIdx = raw.indexOf('?');
  const viewPart = (qIdx >= 0 ? raw.slice(0, qIdx) : raw).trim();
  const queryPart = qIdx >= 0 ? raw.slice(qIdx + 1) : '';
  return {
    view: VALID_VIEWS.has(viewPart) ? viewPart : 'add',
    params: new URLSearchParams(queryPart),
  };
}

function viewFromHash() {
  return parseHashRoute().view;
}

function isValidHttpUrl(str) {
  try {
    const u = new URL(str.trim());
    return u.protocol === 'http:' || u.protocol === 'https:';
  } catch {
    return false;
  }
}

function init() {
  // Apply saved / OS theme immediately
  applyTheme(getState().theme);
  initChristmasTheme();

  // Listen to OS theme changes when mode === 'system'
  if (window.matchMedia) {
    const mq = window.matchMedia('(prefers-color-scheme: light)');
    mq.addEventListener?.('change', () => {
      if (getState().theme === 'system') {
        applyTheme('system');
      }
    });
  }

  const elForm = document.getElementById('resolveForm');
  const elUrlInput = document.getElementById('urlInput');
  const elKindHint = document.getElementById('resolveKindHint');
  const elBtnResolve = document.getElementById('btnResolve');
  const elSseDot = document.getElementById('sseDot');
  const elSseText = document.getElementById('sseText');
  const elActiveStatus = document.getElementById('activeStatus');
  const elReconnectBanner = document.getElementById('reconnectBanner');
  const elQueueBadge = document.getElementById('queueBadge');
  const elViewRoot = document.getElementById('viewRoot');
  const navButtons = Array.from(document.querySelectorAll('.nav-item[data-view]'));

  const elBtnResolveText = elBtnResolve.querySelector('.btn-resolve-text');

  let activeMount = null;
  let mountedViewName = null;

  function navigate(viewName, queryObj = null) {
    const target = VALID_VIEWS.has(viewName) ? viewName : 'add';
    let nextHash = `#${target}`;
    if (queryObj && typeof queryObj === 'object') {
      const qs = new URLSearchParams(queryObj).toString();
      if (qs) nextHash += `?${qs}`;
    }
    if (window.location.hash !== nextHash) {
      history.replaceState(null, '', nextHash);
    }
    setState({ view: target });
    if (mountedViewName === target && activeMount?.update) {
      activeMount.update(getState());
    }
  }

  async function runResolve(urlRaw, kindHintRaw) {
    const url = (urlRaw || elUrlInput.value || '').trim();
    if (!isValidHttpUrl(url)) {
      showToast({ type: 'warn', message: t('add.invalidUrl') });
      elUrlInput.focus();
      return;
    }

    const kindHint = (kindHintRaw || elKindHint?.value || getState().resolveKindHint || 'auto').trim();
    if (elKindHint && elKindHint.value !== kindHint) {
      elKindHint.value = kindHint;
    }

    elUrlInput.value = url;
    setState({
      view: 'add',
      urlInput: url,
      resolveKindHint: kindHint,
      resolving: true,
      resolveError: null,
    });
    if (window.location.hash !== '#add') {
      history.replaceState(null, '', '#add');
    }

    try {
      const result = await api.resolve(url, kindHint);
      setState({
        resolving: false,
        resolveResult: result,
        resolveError: null,
        selectedChapterKeys: [],
      });
      saveAddScanState();
    } catch (err) {
      setState({
        resolving: false,
        resolveResult: null,
        resolveError: {
          code: err.code || 'ERROR',
          message: err.message || 'Lỗi phân tích URL',
          hint: err.hint || '',
        },
      });
    }
  }

  if (elKindHint) {
    elKindHint.value = getState().resolveKindHint || 'auto';
    elKindHint.addEventListener('change', () => {
      const nextHint = elKindHint.value || 'auto';
      setState({ resolveKindHint: nextHint });
      saveAddScanState();
      if (isValidHttpUrl(elUrlInput.value)) {
        runResolve(elUrlInput.value, nextHint);
      }
    });
  }
  if (elUrlInput && getState().urlInput) {
    elUrlInput.value = getState().urlInput;
  }

  elForm.addEventListener('submit', (e) => {
    e.preventDefault();
    runResolve(elUrlInput.value);
  });

  // Auto-detect pasted URL in URL input
  elUrlInput.addEventListener('paste', (e) => {
    const text = e.clipboardData?.getData('text')?.trim();
    if (text && isValidHttpUrl(text)) {
      setTimeout(() => runResolve(text), 0);
    }
  });

  // Global Ctrl+V anywhere focuses URL input and pastes URL
  document.addEventListener('paste', (e) => {
    const active = document.activeElement;
    if (active && active !== elUrlInput) {
      const tag = active.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA' || active.isContentEditable) {
        return;
      }
    }
    if (active === elUrlInput) return;

    const text = e.clipboardData?.getData('text')?.trim();
    if (text) {
      e.preventDefault();
      elUrlInput.focus();
      elUrlInput.value = text;
      setState({ urlInput: text });
      if (isValidHttpUrl(text)) {
        runResolve(text);
      }
    }
  });

  // Allow Ctrl+V keydown fallback to focus URL bar even before paste event if needed
  window.addEventListener('mangadl:resolve', (e) => {
    const targetUrl = e.detail?.url || elUrlInput.value;
    if (targetUrl) runResolve(targetUrl, e.detail?.kindHint);
  });

  // Sidebar navigation
  navButtons.forEach((btn) => {
    btn.addEventListener('click', () => {
      navigate(btn.getAttribute('data-view'));
    });
  });

  window.addEventListener('hashchange', () => {
    const next = viewFromHash();
    if (next !== getState().view) {
      setState({ view: next });
    } else if (activeMount?.update) {
      activeMount.update(getState());
    }
  });

  // Mount view & update chrome on state change
  function renderApp(state) {
    // Topbar resolve button state
    if (elUrlInput && document.activeElement !== elUrlInput && !state.urlInput && elUrlInput.value) {
      elUrlInput.value = '';
    }
    elBtnResolve.disabled = state.resolving;
    if (elBtnResolveText) {
      elBtnResolveText.textContent = state.resolving ? t('topbar.analyzing') : t('topbar.analyze');
    } else {
      elBtnResolve.textContent = state.resolving ? t('topbar.analyzing') : t('topbar.analyze');
    }

    // SSE dot & banner
    elSseDot.className = `sse-dot ${state.sseStatus === 'connected' ? 'connected' : state.sseStatus === 'reconnecting' ? 'reconnecting' : ''}`;
    elSseText.textContent =
      state.sseStatus === 'connected'
        ? t('topbar.sseConnected')
        : state.sseStatus === 'reconnecting'
          ? t('topbar.sseReconnecting')
          : t('topbar.sseConnecting');
    elReconnectBanner.classList.toggle('hidden', state.sseStatus !== 'reconnecting');

    // Queue badge & active download status
    const queueJobs = getQueueJobs(state);
    const runningCount = queueJobs.filter((j) => RUNNING_JOB_STATUSES.has(j.status)).length;
    elQueueBadge.textContent = String(queueJobs.length);
    elQueueBadge.classList.toggle('hidden', queueJobs.length === 0);
    elActiveStatus.textContent =
      runningCount > 0
        ? t('topbar.activeDownloading', { count: runningCount })
        : t('topbar.activeIdle');

    // Sidebar active item
    navButtons.forEach((btn) => {
      const isCurrent = btn.getAttribute('data-view') === state.view;
      btn.classList.toggle('active', isCurrent);
      btn.setAttribute('aria-current', isCurrent ? 'page' : 'false');
    });

    // View mounting / updating
    if (mountedViewName !== state.view) {
      mountedViewName = state.view;
      elViewRoot.innerHTML = '';
      elViewRoot.classList.remove('view-enter');
      void elViewRoot.offsetWidth;
      elViewRoot.classList.add('view-enter');
      if (state.view === 'add') {
        activeMount = mountAddView(elViewRoot, { onNavigate: navigate });
      } else if (state.view === 'queue') {
        activeMount = mountQueueView(elViewRoot, { onNavigate: navigate });
      } else if (state.view === 'library') {
        activeMount = mountLibraryView(elViewRoot, {
          onNavigate: navigate,
          getHashParams: () => parseHashRoute().params,
        });
      } else if (state.view === 'history') {
        activeMount = mountHistoryView(elViewRoot, { onNavigate: navigate });
      } else if (state.view === 'settings') {
        activeMount = mountSettingsView(elViewRoot);
      }
    } else if (activeMount?.update) {
      activeMount.update(state);
    }
  }

  subscribe(renderApp);

  // Initial route
  const initialView = viewFromHash();
  setState({ view: initialView });

  // Bootstrap API data & SSE
  connectEvents();
  syncJobs();

  Promise.all([
    api.getSettings().catch(() => null),
    api.getHealth().catch(() => null),
  ])
    .then(([settings, health]) => {
      const patch = {};
      if (settings) {
        patch.settings = settings;
        const keepScan = Boolean(settings.keep_add_scan_state);
        setKeepAddScanStateFlag(keepScan);
        if (!keepScan) {
          clearAddScanState();
        }
        if (settings.theme) {
          applyTheme(settings.theme);
          patch.theme = settings.theme;
        }
        if (Array.isArray(settings.default_formats) && settings.default_formats.length > 0) {
          const saved = getSavedFormats([]);
          if (saved.length === 0) {
            saveFormats(settings.default_formats);
            patch.selectedFormats = settings.default_formats;
          }
        }
      }
      if (health) patch.health = health;
      if (Object.keys(patch).length > 0) {
        setState(patch);
      }
      if (!isSetupCompleted()) {
        openSetupWizard({ settings, health });
      }
      if (!settings || settings.ui_auto_sync !== false) {
        api.syncUiUpdate()
          .then((res) => {
            if (res && res.updated) {
              showToast({
                type: 'ok',
                title: `Đã tải giao diện mới (${res.version || 'OTA'})`,
                message: 'Tải lại ứng dụng để áp dụng ngay.',
                actionLabel: 'Tải lại',
                onAction: () => window.location.reload(),
                duration: 12000,
              });
            }
          })
          .catch(() => {});
      }
    })
    .catch(() => {});

  api.getLibrary()
    .then((lib) => {
      const mangas = Array.isArray(lib) ? lib : (lib?.mangas || []);
      setState({ library: mangas, libraryLoaded: true });
    })
    .catch(() => {});

  api.getAppUpdateStatus()
    .then((st) => {
      if (st) {
        setState({ appUpdate: st });
        if (st.ready_to_restart) {
          notifyAppUpdateReady(st);
        }
      }
    })
    .catch(() => {});
}

if (document.readyState === 'loading') {
  document.addEventListener('DOMContentLoaded', init);
} else {
  init();
}
