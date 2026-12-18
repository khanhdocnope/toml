/**
 * View: Cài đặt (Settings, Cookies & Playwright Status)
 */

import { api } from '../api.js';
import { t } from '../i18n.js';
import { applyTheme, getState, saveFormats, setKeepAddScanStateFlag, setState } from '../store.js';
import { el, formatDate } from '../utils.js';
import { showToast } from '../components/toast.js';
import { openSetupWizard } from '../components/setup-wizard.js';

const FALLBACK_SETTINGS = {
  download_dir: 'downloads',
  max_parallel_chapters: 2,
  max_parallel_images: 4,
  max_connections_per_domain: 6,
  request_delay_min_ms: 200,
  request_delay_max_ms: 600,
  max_retries: 3,
  default_formats: ['cbz'],
  keep_original_images: true,
  min_image_width: 300,
  min_image_bytes: 30720,
  min_image_area: 90000,
  dedupe_manga: true,
  allow_private_hosts: false,
  keep_add_scan_state: false,
  theme: 'system',
  app_auto_update: true,
  app_update_repo: 'khanhdocnope/toml',
};

function createSliderField({ label, min, max, step = 1, value, onChange }) {
  const range = el('input', {
    type: 'range',
    min: String(min),
    max: String(max),
    step: String(step),
    value: String(value),
  });
  const num = el('input', {
    type: 'number',
    className: 'input',
    min: String(min),
    max: String(max),
    step: String(step),
    value: String(value),
  });

  range.addEventListener('input', () => {
    num.value = range.value;
    onChange(Number(range.value));
  });
  num.addEventListener('change', () => {
    const raw = Number(num.value);
    const clamped = Number.isFinite(raw) ? Math.max(min, Math.min(max, raw)) : min;
    num.value = String(clamped);
    range.value = String(clamped);
    onChange(clamped);
  });

  return el('div', { className: 'field-row' }, [
    el('label', { className: 'field-label', text: label }),
    el('div', { className: 'slider-row' }, [range, num]),
  ]);
}

function normalizeForDiff(obj) {
  if (!obj) return '';
  const keys = Object.keys(FALLBACK_SETTINGS);
  const out = {};
  for (const k of keys) {
    out[k] = obj[k] !== undefined ? obj[k] : FALLBACK_SETTINGS[k];
  }
  return JSON.stringify(out);
}

export function mountSettingsView(container) {
  let savedSnapshot = null;
  let draft = null;
  let cookieDomain = '';
  let cookieContent = '';
  let cookieLocalStorage = '';
  let loading = false;
  let saveBarEl = null;

  function isDirty() {
    if (!draft || !savedSnapshot) return false;
    return normalizeForDiff(draft) !== normalizeForDiff(savedSnapshot);
  }

  function updateSaveBar() {
    if (!saveBarEl) return;
    saveBarEl.classList.toggle('hidden', !isDirty());
  }

  function markDraftChanged() {
    updateSaveBar();
  }

  async function loadAll() {
    if (loading) return;
    loading = true;
    try {
      const [settings, cookies, health, appUpdate] = await Promise.all([
        api.getSettings().catch(() => null),
        api.getCookies().catch(() => []),
        api.getHealth().catch(() => null),
        api.getAppUpdateStatus().catch(() => null),
      ]);
      const patch = {};
      if (settings) {
        patch.settings = settings;
        savedSnapshot = { ...FALLBACK_SETTINGS, ...settings };
        draft = { ...savedSnapshot, default_formats: [...(savedSnapshot.default_formats || ['cbz'])] };
      }
      patch.cookies = Array.isArray(cookies) ? cookies : (cookies?.cookies || []);
      if (health) patch.health = health;
      if (appUpdate) patch.appUpdate = appUpdate;
      setState(patch);
    } finally {
      loading = false;
      render();
    }
  }

  async function handleSave(btn) {
    if (!draft) return;
    if (btn) btn.disabled = true;
    try {
      const updated = await api.updateSettings(draft);
      const nextSaved = { ...FALLBACK_SETTINGS, ...(updated || draft) };
      savedSnapshot = nextSaved;
      draft = { ...nextSaved, default_formats: [...(nextSaved.default_formats || ['cbz'])] };
      setState({ settings: nextSaved, theme: nextSaved.theme || 'system' });
      applyTheme(nextSaved.theme || 'system');
      setKeepAddScanStateFlag(Boolean(nextSaved.keep_add_scan_state));
      if (Array.isArray(nextSaved.default_formats) && nextSaved.default_formats.length > 0) {
        saveFormats(nextSaved.default_formats);
      }
      showToast({ type: 'ok', message: t('settings.savedToast') });
      updateSaveBar();
    } catch (err) {
      showToast({ type: 'err', message: err.message });
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  function handleUndo() {
    if (!savedSnapshot) return;
    draft = { ...savedSnapshot, default_formats: [...(savedSnapshot.default_formats || ['cbz'])] };
    applyTheme(draft.theme || 'system');
    setState({ theme: draft.theme || 'system' });
    render();
  }

  function render() {
    const state = getState();
    if (!savedSnapshot) {
      savedSnapshot = {
        ...FALLBACK_SETTINGS,
        ...(state.settings || {}),
        theme: state.settings?.theme || state.theme || 'system',
      };
    }
    if (!draft) {
      draft = { ...savedSnapshot, default_formats: [...(savedSnapshot.default_formats || ['cbz'])] };
    }

    container.innerHTML = '';

    container.appendChild(
      el('div', { className: 'view-header' }, [
        el('div', {}, [
          el('h1', { className: 'view-title', text: t('settings.title') }),
          el('p', { className: 'view-subtitle', text: t('settings.subtitle') }),
        ]),
        el('button', {
          type: 'button',
          className: 'btn btn-sm',
          text: 'Thiết lập ban đầu',
          onClick: () => openSetupWizard({
            settings: state.settings || draft,
            health: state.health,
            onSaved: () => loadAll(),
          }),
        }),
      ])
    );

    // 1. Download & Concurrency
    const inputDir = el('input', {
      type: 'text',
      className: 'input',
      value: draft.download_dir || '',
    });
    inputDir.addEventListener('input', (e) => {
      draft.download_dir = e.target.value;
      markDraftChanged();
    });

    const inputDelayMin = el('input', {
      type: 'number',
      className: 'input',
      min: '0',
      max: '5000',
      value: String(draft.request_delay_min_ms ?? 200),
    });
    inputDelayMin.addEventListener('change', (e) => {
      const v = Math.max(0, Math.min(5000, Number(e.target.value) || 0));
      e.target.value = String(v);
      draft.request_delay_min_ms = v;
      markDraftChanged();
    });

    const inputDelayMax = el('input', {
      type: 'number',
      className: 'input',
      min: '0',
      max: '5000',
      value: String(draft.request_delay_max_ms ?? 600),
    });
    inputDelayMax.addEventListener('change', (e) => {
      const v = Math.max(0, Math.min(5000, Number(e.target.value) || 0));
      e.target.value = String(v);
      draft.request_delay_max_ms = v;
      markDraftChanged();
    });

    const inputRetries = el('input', {
      type: 'number',
      className: 'input',
      min: '0',
      max: '10',
      value: String(draft.max_retries ?? 3),
    });
    inputRetries.addEventListener('change', (e) => {
      const v = Math.max(0, Math.min(10, Number(e.target.value) || 0));
      e.target.value = String(v);
      draft.max_retries = v;
      markDraftChanged();
    });

    const pickDirBtn = el('button', {
      type: 'button',
      className: 'btn btn-sm btn-icon',
      title: 'Chọn thư mục',
      'aria-label': 'Chọn thư mục',
      onClick: async () => {
        pickDirBtn.disabled = true;
        try {
          const res = await api.pickFolder(draft.download_dir || '');
          if (res && !res.cancelled && res.path) {
            draft.download_dir = res.path;
            inputDir.value = res.path;
            markDraftChanged();
          }
        } catch (err) {
          showToast({ type: 'err', message: err.message });
        } finally {
          pickDirBtn.disabled = false;
        }
      },
    });
    pickDirBtn.innerHTML = `<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z"></path></svg>`;

    const secDownload = el('section', { className: 'settings-section' }, [
      el('h2', { className: 'settings-section-title', text: t('settings.sectionDownload') }),
      el('div', { className: 'field-row' }, [
        el('label', { className: 'field-label', text: t('settings.downloadDir') }),
        el('div', { className: 'path-row' }, [
          inputDir,
          pickDirBtn,
          el('button', {
            type: 'button',
            className: 'btn btn-sm',
            text: t('settings.openDownloadDir'),
            onClick: async () => {
              try {
                await api.openFolder(draft.download_dir || '');
              } catch (err) {
                showToast({ type: 'err', message: err.message });
              }
            },
          }),
        ]),
      ]),
      createSliderField({
        label: t('settings.maxParallelChapters'),
        min: 1,
        max: 6,
        value: draft.max_parallel_chapters ?? 2,
        onChange: (v) => {
          draft.max_parallel_chapters = v;
          markDraftChanged();
        },
      }),
      createSliderField({
        label: t('settings.maxParallelImages'),
        min: 1,
        max: 12,
        value: draft.max_parallel_images ?? 4,
        onChange: (v) => {
          draft.max_parallel_images = v;
          markDraftChanged();
        },
      }),
      createSliderField({
        label: t('settings.maxConnectionsDomain'),
        min: 1,
        max: 16,
        value: draft.max_connections_per_domain ?? 6,
        onChange: (v) => {
          draft.max_connections_per_domain = v;
          markDraftChanged();
        },
      }),
      el('div', { className: 'field-grid' }, [
        el('div', { className: 'field-row' }, [
          el('label', { className: 'field-label text-sm', text: t('settings.delayMin') }),
          inputDelayMin,
        ]),
        el('div', { className: 'field-row' }, [
          el('label', { className: 'field-label text-sm', text: t('settings.delayMax') }),
          inputDelayMax,
        ]),
        el('div', { className: 'field-row' }, [
          el('label', { className: 'field-label text-sm', text: t('settings.maxRetries') }),
          inputRetries,
        ]),
      ]),
    ]);

    // 2. Export & Image Filter & Theme
    const defaultFormats = new Set(draft.default_formats || ['cbz']);
    const fmtRow = el('div', { className: 'format-group' });
    ['cbz', 'pdf', 'zip', 'folder'].forEach((fmt) => {
      const cb = el('input', { type: 'checkbox', checked: defaultFormats.has(fmt) });
      const lbl = el('label', { className: `format-check ${defaultFormats.has(fmt) ? 'checked' : ''}`.trim() }, [
        cb,
        el('span', { text: fmt.toUpperCase() }),
      ]);
      cb.addEventListener('change', () => {
        if (cb.checked) defaultFormats.add(fmt);
        else defaultFormats.delete(fmt);
        draft.default_formats = ['cbz', 'pdf', 'zip', 'folder'].filter((f) => defaultFormats.has(f));
        lbl.classList.toggle('checked', cb.checked);
        markDraftChanged();
      });
      fmtRow.appendChild(lbl);
    });

    const cbKeepOrig = el('input', { type: 'checkbox', checked: draft.keep_original_images !== false });
    cbKeepOrig.addEventListener('change', () => {
      draft.keep_original_images = cbKeepOrig.checked;
      markDraftChanged();
    });

    const cbDedupe = el('input', { type: 'checkbox', checked: draft.dedupe_manga !== false });
    cbDedupe.addEventListener('change', () => {
      draft.dedupe_manga = cbDedupe.checked;
      markDraftChanged();
    });

    const cbPrivateHosts = el('input', { type: 'checkbox', checked: Boolean(draft.allow_private_hosts) });
    cbPrivateHosts.addEventListener('change', () => {
      draft.allow_private_hosts = cbPrivateHosts.checked;
      markDraftChanged();
    });

    const cbKeepAddScanState = el('input', { type: 'checkbox', checked: Boolean(draft.keep_add_scan_state) });
    cbKeepAddScanState.addEventListener('change', () => {
      draft.keep_add_scan_state = cbKeepAddScanState.checked;
      markDraftChanged();
    });

    const inputMinW = el('input', { type: 'number', className: 'input', min: '0', value: String(draft.min_image_width ?? 300) });
    inputMinW.addEventListener('change', (e) => {
      draft.min_image_width = Math.max(0, Number(e.target.value) || 0);
      markDraftChanged();
    });

    const inputMinB = el('input', { type: 'number', className: 'input', min: '0', value: String(draft.min_image_bytes ?? 30720) });
    inputMinB.addEventListener('change', (e) => {
      draft.min_image_bytes = Math.max(0, Number(e.target.value) || 0);
      markDraftChanged();
    });

    const inputMinA = el('input', { type: 'number', className: 'input', min: '0', value: String(draft.min_image_area ?? 90000) });
    inputMinA.addEventListener('change', (e) => {
      draft.min_image_area = Math.max(0, Number(e.target.value) || 0);
      markDraftChanged();
    });

    const themeSelect = el('select', { className: 'select' }, [
      el('option', { value: 'system', text: t('settings.themeSystem'), selected: (draft.theme || state.theme) === 'system' }),
      el('option', { value: 'dark', text: t('settings.themeDark'), selected: (draft.theme || state.theme) === 'dark' }),
      el('option', { value: 'light', text: t('settings.themeLight'), selected: (draft.theme || state.theme) === 'light' }),
    ]);
    themeSelect.addEventListener('change', (e) => {
      draft.theme = e.target.value;
      applyTheme(draft.theme);
      setState({ theme: draft.theme });
      markDraftChanged();
    });

    const pwInstalled = Boolean(state.health?.playwright_installed);

    const secExportAndFilter = el('section', { className: 'settings-section' }, [
      el('h2', { className: 'settings-section-title', text: t('settings.sectionExport') }),
      el('div', { className: 'field-row' }, [
        el('span', { className: 'field-label', text: t('settings.defaultFormats') }),
        fmtRow,
      ]),
      el('label', { className: 'toggle-row' }, [
        el('span', { text: t('settings.keepOriginals') }),
        cbKeepOrig,
      ]),
      el('h2', { className: 'settings-section-title settings-section-title-spaced', text: t('settings.sectionFilter') }),
      el('div', { className: 'field-grid' }, [
        el('div', { className: 'field-row' }, [
          el('label', { className: 'field-label text-sm', text: t('settings.minWidth') }),
          inputMinW,
        ]),
        el('div', { className: 'field-row' }, [
          el('label', { className: 'field-label text-sm', text: t('settings.minBytes') }),
          inputMinB,
        ]),
        el('div', { className: 'field-row' }, [
          el('label', { className: 'field-label text-sm', text: t('settings.minArea') }),
          inputMinA,
        ]),
      ]),
      el('p', { className: 'field-help', text: t('settings.filterHelp') }),
      el('label', { className: 'toggle-row' }, [
        el('span', { text: t('settings.dedupeManga') }),
        cbDedupe,
      ]),
      el('label', { className: 'toggle-row' }, [
        el('span', { text: t('settings.allowPrivateHosts') }),
        cbPrivateHosts,
      ]),
      el('label', { className: 'toggle-row' }, [
        el('span', { text: t('settings.keepAddScanState') }),
        cbKeepAddScanState,
      ]),
      el('p', { className: 'field-help', text: t('settings.keepAddScanStateHelp') }),
      el('h2', { className: 'settings-section-title settings-section-title-spaced', text: t('settings.sectionTheme') }),
      el('div', { className: 'field-row' }, [
        el('label', { className: 'field-label', text: t('settings.themeMode') }),
        themeSelect,
      ]),
      el('h2', { className: 'settings-section-title settings-section-title-spaced', text: t('settings.sectionBrowser') }),
      el('div', { className: 'pw-status-row' }, [
        el('span', {
          className: `chip ${pwInstalled ? 'chip-ok' : 'chip-warn'}`,
          text: pwInstalled ? t('settings.pwInstalled') : t('settings.pwMissing'),
        }),
        state.health?.version ? el('span', { className: 'mono text-sm muted', text: `v${state.health.version}` }) : null,
      ]),
      el('p', { className: 'field-help', text: t('settings.pwHint') }),
      el('div', { className: 'code-block', text: 'playwright install chromium' }),
      el('h2', { className: 'settings-section-title settings-section-title-spaced', text: 'Cập nhật ứng dụng (GitHub)' }),
      (() => {
        const up = state.appUpdate || {};
        const curVer = up.current_version || state.health?.version || '0.1.12';
        const isBusy = Boolean(up.checking || up.downloading);
        const isReady = Boolean(up.ready_to_restart);

        let chipClass = 'chip';
        let statusText = `Phiên bản hiện tại: v${curVer}`;
        if (up.checking) {
          statusText = 'Đang kiểm tra phiên bản mới trên GitHub…';
        } else if (up.downloading) {
          statusText = `Đang tải bản cập nhật v${up.latest_version || ''}…`;
        } else if (isReady) {
          chipClass = 'chip chip-ok';
          statusText = `Đã tải v${up.latest_version || ''} — tự động cập nhật khi khởi động lại`;
        } else if (up.status === 'up_to_date') {
          chipClass = 'chip chip-ok';
          statusText = `Đã là bản mới nhất (v${curVer})`;
        } else if (up.status === 'error' && up.last_error) {
          chipClass = 'chip chip-warn';
          statusText = up.last_error;
        }

        const cbAutoUpdate = el('input', { type: 'checkbox', checked: draft.app_auto_update !== false });
        cbAutoUpdate.addEventListener('change', () => {
          draft.app_auto_update = cbAutoUpdate.checked;
          markDraftChanged();
        });

        const btnCheckUpdate = el('button', {
          type: 'button',
          className: 'btn btn-sm',
          text: isBusy ? 'Đang kiểm tra…' : 'Kiểm tra cập nhật',
          disabled: isBusy,
          onClick: async () => {
            btnCheckUpdate.disabled = true;
            btnCheckUpdate.textContent = 'Đang kiểm tra…';
            try {
              const res = await api.checkAppUpdate();
              const latestSt = await api.getAppUpdateStatus().catch(() => null);
              if (latestSt) setState({ appUpdate: latestSt });
              if (res?.ready_to_restart) {
                showToast({
                  type: 'ok',
                  title: `Đã tải xong v${res.version}`,
                  message: 'Ứng dụng sẽ tự động cập nhật khi khởi động lại.',
                });
              } else if (res?.message) {
                showToast({ type: 'info', message: res.message });
              }
            } catch (err) {
              showToast({ type: 'err', message: err.message });
            } finally {
              render();
            }
          },
        });

        const btnRestartNow = isReady
          ? el('button', {
              type: 'button',
              className: 'btn btn-primary btn-sm',
              text: 'Khởi động lại để cập nhật',
              onClick: async () => {
                btnRestartNow.disabled = true;
                try {
                  await api.restartAppForUpdate();
                } catch (err) {
                  btnRestartNow.disabled = false;
                  showToast({ type: 'err', message: err.message });
                }
              },
            })
          : null;

        return el('div', { className: 'field-row' }, [
          el('div', { className: 'pw-status-row', style: 'margin-bottom:8px; flex-wrap:wrap;' }, [
            el('span', { className: chipClass, text: statusText }),
            el('span', { className: 'mono text-sm muted', text: `v${curVer}` }),
          ]),
          el('label', { className: 'toggle-row' }, [
            el('span', { text: 'Tự động tải bản mới trên GitHub và cập nhật khi khởi động lại' }),
            cbAutoUpdate,
          ]),
          el('div', { className: 'toolbar-cluster', style: 'margin-top:8px;' }, [
            btnCheckUpdate,
            btnRestartNow,
          ]),
        ]);
      })(),
    ]);

    // 3. Cookies Management
    const inputCookieDomain = el('input', {
      type: 'text',
      className: 'input',
      value: cookieDomain,
      placeholder: t('settings.cookieDomainPlaceholder'),
    });
    inputCookieDomain.addEventListener('input', (e) => { cookieDomain = e.target.value; });

    const textareaCookie = el('textarea', {
      className: 'textarea',
      placeholder: t('settings.cookieContentPlaceholder'),
      value: cookieContent,
    });
    textareaCookie.value = cookieContent;
    textareaCookie.addEventListener('input', (e) => { cookieContent = e.target.value; });

    const textareaLocalStorage = el('textarea', {
      className: 'textarea',
      placeholder: t('settings.localStoragePlaceholder'),
      value: cookieLocalStorage,
    });
    textareaLocalStorage.value = cookieLocalStorage;
    textareaLocalStorage.addEventListener('input', (e) => { cookieLocalStorage = e.target.value; });

    const fileInput = el('input', {
      type: 'file',
      accept: '.json,.txt',
      className: 'hidden',
    });
    fileInput.addEventListener('change', async () => {
      const f = fileInput.files?.[0];
      if (!f) return;
      cookieContent = await f.text();
      textareaCookie.value = cookieContent;
      if (!cookieDomain && f.name) {
        const guess = f.name.replace(/\.(json|txt)$/i, '');
        if (guess.includes('.')) {
          cookieDomain = guess;
          inputCookieDomain.value = guess;
        }
      }
    });

    const btnUploadFile = el('button', {
      type: 'button',
      className: 'btn btn-sm',
      text: t('settings.uploadCookieFile'),
      onClick: () => fileInput.click(),
    });

    const btnSaveCookies = el('button', {
      type: 'button',
      className: 'btn btn-primary btn-sm',
      text: t('settings.addCookiesBtn'),
      onClick: async () => {
        const domain = inputCookieDomain.value.trim();
        const content = textareaCookie.value.trim();
        const localStorageText = textareaLocalStorage.value.trim();
        if (!domain || (!content && !localStorageText)) {
          showToast({ type: 'warn', message: t('settings.needCookiesOrLocalStorage') });
          return;
        }
        try {
          await api.saveCookies(domain, content, localStorageText);
          cookieDomain = '';
          cookieContent = '';
          cookieLocalStorage = '';
          showToast({ type: 'ok', message: `Đã lưu cookies/localStorage cho ${domain}` });
          await loadAll();
        } catch (err) {
          showToast({ type: 'err', message: err.message });
        }
      },
    });

    const btnVerifyBrowser = el('button', {
      type: 'button',
      className: 'btn btn-sm',
      text: t('add.verifyBrowser'),
      onClick: async () => {
        const rawDomain = inputCookieDomain.value.trim();
        if (!rawDomain) {
          showToast({ type: 'warn', message: 'Nhập domain hoặc URL cần xác minh trước.' });
          inputCookieDomain.focus();
          return;
        }
        const targetUrl = /^https?:\/\//i.test(rawDomain) ? rawDomain : `https://${rawDomain}/`;
        btnVerifyBrowser.disabled = true;
        btnVerifyBrowser.textContent = t('add.verifyingBrowser');
        try {
          const res = await api.verifyBrowser(targetUrl);
          showToast({ type: 'ok', message: `Đã lưu ${res?.count ?? 0} cookies cho ${res?.domain || rawDomain}` });
          await loadAll();
        } catch (err) {
          showToast({ type: 'err', message: err.message });
        } finally {
          btnVerifyBrowser.disabled = false;
          btnVerifyBrowser.textContent = t('add.verifyBrowser');
        }
      },
    });

    const cookiesList = state.cookies || [];
    const cookiesTable = cookiesList.length > 0
      ? el('table', { className: 'data-table' }, [
          el('thead', {}, [
            el('tr', {}, [
              el('th', { text: t('settings.colDomain') }),
              el('th', { text: t('settings.colCookieCount') }),
              el('th', { text: t('settings.colLocalStorage') }),
              el('th', { text: t('settings.colExpires') }),
              el('th', { text: '' }),
            ]),
          ]),
          el('tbody', {}, cookiesList.map((c) =>
            el('tr', {}, [
              el('td', { className: 'mono', text: c.domain }),
              el('td', { className: 'mono', text: String(c.count ?? 0) }),
              el('td', { className: 'mono', text: String(c.local_storage_count ?? 0) }),
              el('td', { className: 'mono text-sm muted', text: c.expires ? formatDate(c.expires) : 'Session' }),
              el('td', { className: 'text-right' }, [
                el('button', {
                  type: 'button',
                  className: 'btn btn-ghost btn-sm btn-danger-text',
                  text: t('settings.deleteCookies'),
                  onClick: async () => {
                    try {
                      await api.deleteCookies(c.domain);
                      showToast({ type: 'ok', message: `Đã xoá cookies ${c.domain}` });
                      await loadAll();
                    } catch (err) {
                      showToast({ type: 'err', message: err.message });
                    }
                  },
                }),
              ]),
            ])
          )),
        ])
      : el('div', { className: 'muted text-sm', text: t('settings.noCookies') });

    const secCookies = el('section', { className: 'settings-section settings-section-full' }, [
      el('h2', { className: 'settings-section-title', text: t('settings.sectionCookies') }),
      el('p', { className: 'field-help', text: t('settings.cookiesGuide') }),
      el('div', { className: 'cookie-form-row' }, [
        inputCookieDomain,
        fileInput,
        btnUploadFile,
        btnSaveCookies,
        btnVerifyBrowser,
      ]),
      textareaCookie,
      el('p', { className: 'field-help', text: t('settings.localStorageGuide') }),
      textareaLocalStorage,
      el('div', { className: 'table-scroll-wrap' }, [cookiesTable]),
    ]);

    let appLogsData = { logs_dir: '', lines: [], text: '' };
    const logsBoxEl = el('div', { className: 'log-box', style: 'max-height: 260px;' }, [
      el('div', { className: 'muted', text: 'Đang tải nhật ký…' }),
    ]);

    const renderLogLines = (data) => {
      appLogsData = data || { logs_dir: '', lines: [], text: '' };
      logsBoxEl.innerHTML = '';
      const lines = Array.isArray(appLogsData.lines) ? appLogsData.lines : [];
      if (lines.length === 0) {
        logsBoxEl.appendChild(el('div', { className: 'muted', text: 'Chưa có nhật ký nào được ghi.' }));
        return;
      }
      lines.forEach((line) => {
        const cls = line.includes('[ERROR]') ? 'log-line-err' : line.includes('[WARN]') ? 'log-line-warn' : '';
        logsBoxEl.appendChild(el('div', { className: cls, text: line }));
      });
      logsBoxEl.scrollTop = logsBoxEl.scrollHeight;
    };

    const refreshLogs = async () => {
      try {
        const data = await api.getLogs();
        renderLogLines(data);
      } catch (err) {
        logsBoxEl.innerHTML = '';
        logsBoxEl.appendChild(el('div', { className: 'log-line-err', text: `Không tải được log: ${err.message}` }));
      }
    };

    const secLogs = el('section', { className: 'settings-section settings-section-full' }, [
      el('div', { className: 'toolbar-between', style: 'margin-bottom:8px;' }, [
        el('h2', { className: 'settings-section-title', style: 'margin:0;', text: 'Nhật ký lỗi & tải (data/logs/app.log)' }),
        el('div', { className: 'toolbar-cluster' }, [
          el('button', { type: 'button', className: 'btn btn-sm', text: 'Làm mới', onClick: refreshLogs }),
          el('button', {
            type: 'button',
            className: 'btn btn-sm',
            text: 'Copy log',
            onClick: async () => {
              if (appLogsData.text && navigator.clipboard?.writeText) {
                await navigator.clipboard.writeText(appLogsData.text).catch(() => {});
                showToast({ type: 'ok', message: 'Đã copy toàn bộ log.' });
              }
            },
          }),
          el('button', {
            type: 'button',
            className: 'btn btn-sm',
            text: 'Mở thư mục logs',
            onClick: async () => {
              if (appLogsData.logs_dir) {
                try {
                  await api.openFolder(appLogsData.logs_dir);
                } catch (err) {
                  showToast({ type: 'err', message: err.message });
                }
              }
            },
          }),
          el('button', {
            type: 'button',
            className: 'btn btn-ghost btn-sm btn-danger-text',
            text: 'Xoá log',
            onClick: async () => {
              await api.clearLogs();
              renderLogLines({ logs_dir: appLogsData.logs_dir, lines: [], text: '' });
              showToast({ type: 'ok', message: 'Đã xoá app.log.' });
            },
          }),
        ]),
      ]),
      logsBoxEl,
    ]);

    container.appendChild(el('div', { className: 'settings-grid' }, [secDownload, secExportAndFilter, secCookies, secLogs]));
    refreshLogs();

    // Sticky Save Bar (visible only when draft differs from saved)
    const btnStickySave = el('button', {
      type: 'button',
      className: 'btn btn-primary btn-sm',
      text: t('settings.saveBtn'),
      onClick: () => handleSave(btnStickySave),
    });
    const btnStickyUndo = el('button', {
      type: 'button',
      className: 'btn btn-sm',
      text: t('settings.undoBtn'),
      onClick: handleUndo,
    });

    saveBarEl = el('div', { className: `settings-save-bar ${isDirty() ? '' : 'hidden'}`.trim() }, [
      el('span', { className: 'text-sm', text: t('settings.unsavedHint') }),
      el('div', { className: 'settings-save-actions' }, [btnStickyUndo, btnStickySave]),
    ]);
    container.appendChild(saveBarEl);
  }

  let lastSettingsSig = null;
  function computeSettingsSig(s) {
    return JSON.stringify([s.settings || null, s.cookies || null, s.appUpdate || null]);
  }

  loadAll();
  return {
    update: (s) => {
      const nextSig = computeSettingsSig(s);
      if (nextSig !== lastSettingsSig) {
        lastSettingsSig = nextSig;
        render();
      }
    },
  };
}
