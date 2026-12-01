/**
 * First-run Initial Setup Wizard Modal
 */

import { api } from '../api.js';
import { applyTheme, saveFormats, setState } from '../store.js';
import { el } from '../utils.js';
import { openModal } from './modal.js';
import { showToast } from './toast.js';

export const SETUP_DONE_STORAGE_KEY = 'mangadl_setup_done';

export function isSetupCompleted() {
  try {
    return localStorage.getItem(SETUP_DONE_STORAGE_KEY) === '1';
  } catch {
    return true;
  }
}

export function markSetupCompleted() {
  try {
    localStorage.setItem(SETUP_DONE_STORAGE_KEY, '1');
  } catch {
    // ignore storage errors
  }
}

const SPEED_PRESETS = [
  {
    id: 'safe',
    label: 'An toàn (tránh 429)',
    desc: '1 chapter · 2 ảnh song song',
    max_parallel_chapters: 1,
    max_parallel_images: 2,
    max_connections_per_domain: 3,
  },
  {
    id: 'balanced',
    label: 'Cân bằng (Khuyên dùng)',
    desc: '2 chapter · 4 ảnh song song',
    max_parallel_chapters: 2,
    max_parallel_images: 4,
    max_connections_per_domain: 6,
  },
  {
    id: 'fast',
    label: 'Tốc độ cao',
    desc: '3 chapter · 6 ảnh song song',
    max_parallel_chapters: 3,
    max_parallel_images: 6,
    max_connections_per_domain: 8,
  },
];

const FORMAT_OPTIONS = [
  { id: 'cbz', label: 'CBZ (Đọc truyện)' },
  { id: 'folder', label: 'Thư mục ảnh' },
  { id: 'pdf', label: 'PDF' },
  { id: 'zip', label: 'ZIP' },
];

const THEME_OPTIONS = [
  { id: 'system', label: 'Theo hệ thống' },
  { id: 'dark', label: 'Tối (Dark)' },
  { id: 'light', label: 'Sáng (Light)' },
];

export function openSetupWizard({ settings = null, health = null, onSaved = null } = {}) {
  const draft = {
    download_dir: settings?.download_dir || 'downloads',
    default_formats: Array.isArray(settings?.default_formats) && settings.default_formats.length > 0
      ? [...settings.default_formats]
      : ['cbz'],
    theme: settings?.theme || 'system',
    max_parallel_chapters: Number(settings?.max_parallel_chapters ?? 2),
    max_parallel_images: Number(settings?.max_parallel_images ?? 4),
    max_connections_per_domain: Number(settings?.max_connections_per_domain ?? 6),
  };

  let activePreset = 'balanced';
  if (draft.max_parallel_chapters <= 1 && draft.max_parallel_images <= 2) {
    activePreset = 'safe';
  } else if (draft.max_parallel_chapters >= 3 || draft.max_parallel_images >= 6) {
    activePreset = 'fast';
  }

  const dirInput = el('input', {
    type: 'text',
    className: 'input',
    value: draft.download_dir,
    placeholder: 'downloads',
    onInput: (e) => {
      draft.download_dir = e.target.value;
    },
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
          dirInput.value = res.path;
        }
      } catch (err) {
        console.error('pickFolder failed:', err);
      } finally {
        pickDirBtn.disabled = false;
      }
    },
  });
  pickDirBtn.innerHTML = `<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z"></path></svg>`;

  const dirRow = el('div', { className: 'path-row' }, [dirInput, pickDirBtn]);

  const formatButtonsWrap = el('div', { className: 'toolbar-cluster' });
  function renderFormatChips() {
    formatButtonsWrap.innerHTML = '';
    FORMAT_OPTIONS.forEach((opt) => {
      const selected = draft.default_formats.includes(opt.id);
      formatButtonsWrap.appendChild(
        el('button', {
          type: 'button',
          className: `btn btn-sm ${selected ? 'btn-primary' : ''}`.trim(),
          text: opt.label,
          onClick: () => {
            if (selected) {
              if (draft.default_formats.length > 1) {
                draft.default_formats = draft.default_formats.filter((f) => f !== opt.id);
              }
            } else {
              draft.default_formats.push(opt.id);
            }
            renderFormatChips();
          },
        })
      );
    });
  }
  renderFormatChips();

  const themeButtonsWrap = el('div', { className: 'toolbar-cluster' });
  function renderThemeChips() {
    themeButtonsWrap.innerHTML = '';
    THEME_OPTIONS.forEach((opt) => {
      const selected = draft.theme === opt.id;
      themeButtonsWrap.appendChild(
        el('button', {
          type: 'button',
          className: `btn btn-sm ${selected ? 'btn-primary' : ''}`.trim(),
          text: opt.label,
          onClick: () => {
            draft.theme = opt.id;
            applyTheme(opt.id);
            setState({ theme: opt.id });
            renderThemeChips();
          },
        })
      );
    });
  }
  renderThemeChips();

  const presetWrap = el('div', { className: 'toolbar-cluster' });
  function renderPresets() {
    presetWrap.innerHTML = '';
    SPEED_PRESETS.forEach((p) => {
      const selected = activePreset === p.id;
      presetWrap.appendChild(
        el('button', {
          type: 'button',
          className: `btn btn-sm ${selected ? 'btn-primary' : ''}`.trim(),
          title: p.desc,
          text: `${p.label} (${p.desc})`,
          onClick: () => {
            activePreset = p.id;
            draft.max_parallel_chapters = p.max_parallel_chapters;
            draft.max_parallel_images = p.max_parallel_images;
            draft.max_connections_per_domain = p.max_connections_per_domain;
            renderPresets();
          },
        })
      );
    });
  }
  renderPresets();

  const browserOk = Boolean(health?.playwright_installed);
  const browserBadge = el('div', {
    className: `alert-box ${browserOk ? '' : 'warn'}`.trim(),
    style: 'padding:10px 12px;',
  }, [
    el('div', {
      className: 'text-sm',
      style: 'font-weight:600;',
      text: browserOk
        ? 'Trình duyệt Chrome/Edge: Sẵn sàng (hỗ trợ JS & xác minh Cloudflare)'
        : 'Chưa phát hiện Chrome/Edge cục bộ (chỉ dùng tải HTTP cơ bản)',
    }),
  ]);

  const body = el('div', { style: 'display:flex; flex-direction:column; gap:14px;' }, [
    el('p', {
      className: 'text-sm muted',
      style: 'margin:0;',
      text: 'Cấu hình nhanh thư mục lưu, định dạng xuất và tốc độ tải cho lần đầu sử dụng. Bạn luôn có thể đổi lại trong Cài đặt.',
    }),
    el('div', { className: 'field-row' }, [
      el('label', { className: 'field-label', text: 'Thư mục lưu truyện mặc định' }),
      dirRow,
    ]),
    el('div', { className: 'field-row' }, [
      el('label', { className: 'field-label', text: 'Định dạng xuất mặc định' }),
      formatButtonsWrap,
    ]),
    el('div', { className: 'field-row' }, [
      el('label', { className: 'field-label', text: 'Tốc độ tải xuống' }),
      presetWrap,
    ]),
    el('div', { className: 'field-row' }, [
      el('label', { className: 'field-label', text: 'Giao diện' }),
      themeButtonsWrap,
    ]),
    browserBadge,
  ]);

  openModal({
    title: 'Thiết lập ban đầu — mangadl',
    content: body,
    confirmText: 'Lưu & Bắt đầu',
    cancelText: 'Bỏ qua',
    dialogClass: 'modal-wide',
    onConfirm: async () => {
      const payload = {
        download_dir: (draft.download_dir || '').trim() || 'downloads',
        default_formats: draft.default_formats,
        theme: draft.theme,
        max_parallel_chapters: draft.max_parallel_chapters,
        max_parallel_images: draft.max_parallel_images,
        max_connections_per_domain: draft.max_connections_per_domain,
      };
      try {
        const updated = await api.updateSettings(payload);
        saveFormats(payload.default_formats);
        applyTheme(payload.theme);
        setState({
          settings: updated,
          theme: payload.theme,
          selectedFormats: payload.default_formats,
        });
        markSetupCompleted();
        showToast({ type: 'ok', message: 'Đã lưu thiết lập ban đầu.' });
        if (onSaved) onSaved(updated);
      } catch (err) {
        showToast({ type: 'err', message: err.message || 'Không thể lưu thiết lập.' });
        return false;
      }
      return true;
    },
  });

  // Mark setup done if user clicks Cancel / Close so it doesn't nag every launch
  setTimeout(() => {
    const backdrop = document.querySelector('.modal-backdrop');
    if (!backdrop) return;
    backdrop.querySelectorAll('.btn-ghost, .modal-footer .btn:not(.btn-primary)').forEach((btn) => {
      btn.addEventListener('click', () => markSetupCompleted(), { once: true });
    });
  }, 0);
}
