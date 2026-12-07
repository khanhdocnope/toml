/**
 * mangadl — Hiệu ứng Đêm Noel (tuân thủ APP_CSP: script-src 'self')
 * Mặt trăng + Đếm ngược Noel + Cây thông treo châu theo chapter + Tuyết đọng + Bé Mèo Con Giáng Sinh
 */

import { subscribe } from '../store.js';
import { createNoelKittenController } from './noel-kitten.js';

const STORAGE_KEY = 'mangadl.xmas';
const COLORS = ['#ffb42e', '#e8344e', '#8fd0ff', '#3fd08f'];
const BAUBLE_POS = [
  [60, 28], [51.5, 47], [60, 48.5], [68.5, 47],
  [43, 78], [54.5, 81], [65.5, 81], [77, 78],
  [35, 110], [51.5, 114], [68.5, 114], [85, 110],
];

const rnd = (a, b) => a + Math.random() * (b - a);
const lerp = (a, b, t) => a + (b - a) * t;

function isHolidayEnabled() {
  try {
    return localStorage.getItem(STORAGE_KEY) !== 'off';
  } catch {
    return true;
  }
}

function setHolidayEnabled(enabled) {
  document.documentElement.dataset.holiday = enabled ? 'xmas' : 'off';
  try {
    localStorage.setItem(STORAGE_KEY, enabled ? 'xmas' : 'off');
  } catch {
    // ignore
  }
}

function createRoomBackdrop() {
  let canvas = document.getElementById('xmasRoomCanvas');
  if (!canvas) {
    canvas = document.createElement('canvas');
    canvas.id = 'xmasRoomCanvas';
    canvas.className = 'xmas-room-canvas';
    canvas.setAttribute('aria-hidden', 'true');
    document.body.prepend(canvas);
  }
  const ctx = canvas.getContext('2d');
  const bokeh = Array.from({ length: 16 }, (_, i) => ({
    rx: 0.18 + ((i * 0.19) % 0.8),
    ry: 0.14 + ((i * 0.27) % 0.62),
    r: 22 + (i % 4) * 14,
    hue: [38, 44, 345, 165][i % 4],
    alpha: 0.14 + (i % 3) * 0.05,
    phase: i * 0.9,
  }));
  const winStars = Array.from({ length: 18 }, (_, i) => ({
    rx: ((i * 37) % 100) / 100,
    ry: ((i * 53) % 55) / 100,
    r: 0.9 + (i % 3) * 0.5,
    phase: i * 1.1,
  }));
  const winSnow = Array.from({ length: 24 }, (_, i) => ({
    rx: ((i * 43) % 100) / 100,
    ry: ((i * 29) % 100) / 100,
    r: 1.1 + (i % 3) * 0.6,
    speed: 18 + (i % 5) * 7,
    phase: i * 0.8,
  }));

  const draw = (W, H, t) => {
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const cw = Math.floor(W * dpr);
    const ch = Math.floor(H * dpr);
    if (canvas.width !== cw || canvas.height !== ch) {
      canvas.width = cw;
      canvas.height = ch;
    }
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    // 1. Tường gỗ ấm áp
    const bg = ctx.createRadialGradient(W * 0.55, H * 0.42, 40, W * 0.55, H * 0.42, Math.max(W, H) * 0.85);
    bg.addColorStop(0, '#1e162b');
    bg.addColorStop(0.55, '#120e1d');
    bg.addColorStop(1, '#08060e');
    ctx.fillStyle = bg;
    ctx.fillRect(0, 0, W, H);

    const floorY = Math.max(H - 118, H * 0.84);
    ctx.strokeStyle = 'rgba(0, 0, 0, 0.24)';
    ctx.lineWidth = 2;
    for (let px = 40; px < W; px += 92) {
      ctx.beginPath();
      ctx.moveTo(px, 0);
      ctx.lineTo(px, floorY);
      ctx.stroke();
    }

    // 2. Đèn bokeh ấm áp
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    for (const b of bokeh) {
      const pulse = 0.78 + 0.22 * Math.sin(t * 1.2 + b.phase);
      const bx = b.rx * W;
      const by = b.ry * floorY;
      const g = ctx.createRadialGradient(bx, by, 0, bx, by, b.r);
      g.addColorStop(0, `hsla(${b.hue}, 85%, 68%, ${b.alpha * pulse})`);
      g.addColorStop(0.6, `hsla(${b.hue}, 80%, 55%, ${b.alpha * 0.32 * pulse})`);
      g.addColorStop(1, 'rgba(0,0,0,0)');
      ctx.fillStyle = g;
      ctx.beginPath();
      ctx.arc(bx, by, b.r, 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.restore();

    // 3. Cửa sổ làng tuyết (góc trên bên phải khu bếp)
    const ww = Math.min(210, Math.max(150, W * 0.17));
    const wh = Math.round(ww * 1.08);
    const wx = W - ww - 46;
    const wy = 98;
    if (W > 760) {
      ctx.save();
      ctx.shadowColor = 'rgba(120, 160, 255, 0.14)';
      ctx.shadowBlur = 28;
      ctx.fillStyle = '#1b141c';
      ctx.beginPath();
      ctx.roundRect(wx - 9, wy - 9, ww + 18, wh + 18, 10);
      ctx.fill();
      ctx.shadowBlur = 0;

      ctx.save();
      ctx.beginPath();
      ctx.roundRect(wx, wy, ww, wh, 5);
      ctx.clip();

      const sky = ctx.createLinearGradient(wx, wy, wx, wy + wh);
      sky.addColorStop(0, '#091029');
      sky.addColorStop(0.65, '#182854');
      sky.addColorStop(1, '#2b3e72');
      ctx.fillStyle = sky;
      ctx.fillRect(wx, wy, ww, wh);

      for (const s of winStars) {
        const a = 0.4 + 0.6 * Math.abs(Math.sin(t * 2 + s.phase));
        ctx.fillStyle = `rgba(255, 250, 225, ${a})`;
        ctx.beginPath();
        ctx.arc(wx + s.rx * ww, wy + s.ry * wh, s.r, 0, Math.PI * 2);
        ctx.fill();
      }

      // Trăng lưỡi liềm ngoài cửa sổ
      ctx.fillStyle = '#fef3c7';
      ctx.beginPath();
      ctx.arc(wx + ww * 0.78, wy + wh * 0.2, 13, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = '#101a3b';
      ctx.beginPath();
      ctx.arc(wx + ww * 0.81, wy + wh * 0.18, 11.5, 0, Math.PI * 2);
      ctx.fill();

      // Đồi tuyết + mái nhà nhỏ sáng đèn
      ctx.fillStyle = '#cbd5e1';
      ctx.beginPath();
      ctx.moveTo(wx, wy + wh);
      ctx.quadraticCurveTo(wx + ww * 0.45, wy + wh - 46, wx + ww, wy + wh - 22);
      ctx.lineTo(wx + ww, wy + wh);
      ctx.closePath();
      ctx.fill();

      for (const [cxOff, cwBox] of [[0.14, 34], [0.68, 36]]) {
        const hx = wx + ww * cxOff;
        const hy = wy + wh - 46;
        ctx.fillStyle = '#1e293b';
        ctx.fillRect(hx, hy, cwBox, 26);
        ctx.fillStyle = '#e2e8f0';
        ctx.beginPath();
        ctx.moveTo(hx - 4, hy + 2);
        ctx.lineTo(hx + cwBox / 2, hy - 13);
        ctx.lineTo(hx + cwBox + 4, hy + 2);
        ctx.closePath();
        ctx.fill();
        ctx.fillStyle = '#fbbf24';
        ctx.fillRect(hx + cwBox * 0.35, hy + 8, 8, 9);
      }

      ctx.fillStyle = 'rgba(255, 255, 255, 0.85)';
      for (const f of winSnow) {
        const fy = wy + ((f.ry * wh + t * f.speed) % wh);
        const fx = wx + f.rx * ww + Math.sin(t * 1.3 + f.phase) * 4;
        ctx.beginPath();
        ctx.arc(fx, fy, f.r, 0, Math.PI * 2);
        ctx.fill();
      }
      ctx.restore();

      // Khung gỗ cửa sổ
      ctx.strokeStyle = '#4e2f20';
      ctx.lineWidth = 9;
      ctx.strokeRect(wx - 2, wy - 2, ww + 4, wh + 4);
      ctx.lineWidth = 6;
      ctx.beginPath();
      ctx.moveTo(wx + ww / 2, wy);
      ctx.lineTo(wx + ww / 2, wy + wh);
      ctx.moveTo(wx, wy + wh * 0.52);
      ctx.lineTo(wx + ww, wy + wh * 0.52);
      ctx.stroke();

      ctx.fillStyle = '#5a3625';
      ctx.beginPath();
      ctx.roundRect(wx - 14, wy + wh + 2, ww + 28, 12, 4);
      ctx.fill();
      ctx.restore();
    }

    // 4. Quầy bếp gỗ ấm bên dưới cửa sổ (từ giữa sang phải, chìm nhẹ sau UI)
    if (W > 760) {
      const kx = Math.max(250, W * 0.24);
      const kw = W - kx - 20;
      const ky = floorY - 122;
      ctx.save();
      ctx.globalAlpha = 0.72;
      // Thân tủ bếp gỗ
      const cabGrad = ctx.createLinearGradient(kx, ky, kx, floorY);
      cabGrad.addColorStop(0, '#362118');
      cabGrad.addColorStop(1, '#22130d');
      ctx.fillStyle = cabGrad;
      ctx.fillRect(kx, ky, kw, floorY - ky);
      // Mặt bàn đá/gỗ sáng nhẹ
      ctx.fillStyle = '#5c3c2b';
      ctx.beginPath();
      ctx.roundRect(kx - 6, ky - 10, kw + 12, 13, 3);
      ctx.fill();
      // Cánh tủ & tay nắm đồng
      ctx.strokeStyle = 'rgba(14, 7, 4, 0.5)';
      ctx.lineWidth = 2;
      for (let dx = kx + 18; dx < kx + kw - 90; dx += 110) {
        ctx.strokeRect(dx, ky + 14, 92, floorY - ky - 24);
        ctx.fillStyle = '#d4a359';
        ctx.fillRect(dx + 40, ky + 24, 12, 3);
      }
      // Dây đèn Giáng Sinh treo tường bếp phía trên
      ctx.save();
      ctx.strokeStyle = 'rgba(20, 45, 32, 0.85)';
      ctx.lineWidth = 2.5;
      ctx.beginPath();
      ctx.moveTo(kx - 20, 88);
      ctx.quadraticCurveTo(kx + kw * 0.38, 126, wx - 16, 94);
      ctx.stroke();
      const garColors = ['#ffb42e', '#e8344e', '#3fd08f', '#8fd0ff'];
      for (let i = 1; i <= 11; i += 1) {
        const u = i / 12;
        const gx = lerp(kx - 20, wx - 16, u);
        const gy = (1 - u) * (1 - u) * 88 + 2 * (1 - u) * u * 126 + u * u * 94;
        const glow = 0.65 + 0.35 * Math.sin(t * 2.4 + i * 0.7);
        const col = garColors[i % garColors.length];
        ctx.fillStyle = col;
        ctx.globalAlpha = 0.25 * glow;
        ctx.beginPath();
        ctx.arc(gx, gy + 6, 12, 0, Math.PI * 2);
        ctx.fill();
        ctx.globalAlpha = 0.9 * glow;
        ctx.beginPath();
        ctx.arc(gx, gy + 5, 3.6, 0, Math.PI * 2);
        ctx.fill();
      }
      ctx.restore();

      // Vòng nguyệt quế Giáng Sinh treo tường bên trái cửa sổ
      const wrX = wx - 72;
      const wrY = wy + 64;
      if (wrX > kx + 180) {
        ctx.save();
        ctx.strokeStyle = '#1d6b4d';
        ctx.lineWidth = 14;
        ctx.beginPath();
        ctx.arc(wrX, wrY, 26, 0, Math.PI * 2);
        ctx.stroke();
        ctx.strokeStyle = '#2d8a64';
        ctx.lineWidth = 7;
        ctx.setLineDash([4, 6]);
        ctx.beginPath();
        ctx.arc(wrX, wrY, 26, 0, Math.PI * 2);
        ctx.stroke();
        ctx.setLineDash([]);
        for (const [bx, by, col] of [[-18, -14, '#e8344e'], [18, -12, '#ffb42e'], [0, 25, '#e8344e'], [-16, 16, '#ffb42e'], [16, 16, '#8fd0ff']]) {
          ctx.fillStyle = col;
          ctx.beginPath();
          ctx.arc(wrX + bx, wrY + by, 3.6, 0, Math.PI * 2);
          ctx.fill();
        }
        // Nơ đỏ trên đỉnh vòng nguyệt quế
        ctx.fillStyle = '#e8344e';
        ctx.beginPath();
        ctx.ellipse(wrX - 10, wrY - 26, 11, 6, -0.3, 0, Math.PI * 2);
        ctx.ellipse(wrX + 10, wrY - 26, 11, 6, 0.3, 0, Math.PI * 2);
        ctx.fill();
        ctx.fillRect(wrX - 4, wrY - 30, 8, 8);
        ctx.restore();
      }

      // Đồ dùng ấm áp trên mặt quầy bếp: ấm đun, tách cacao nóng, hũ bánh quy & chồng đĩa
      const mx = kx + 66;
      ctx.fillStyle = '#e8344e';
      ctx.beginPath();
      ctx.roundRect(mx, ky - 28, 18, 18, 3);
      ctx.fill();
      ctx.fillStyle = '#eef4ff';
      ctx.fillRect(mx + 2, ky - 28, 14, 4);
      ctx.strokeStyle = 'rgba(255, 240, 220, 0.4)';
      ctx.lineWidth = 1.6;
      ctx.beginPath();
      ctx.moveTo(mx + 6, ky - 32);
      ctx.quadraticCurveTo(mx + 2 + Math.sin(t * 2) * 3, ky - 42, mx + 8, ky - 50);
      ctx.moveTo(mx + 12, ky - 32);
      ctx.quadraticCurveTo(mx + 15 + Math.cos(t * 2) * 3, ky - 41, mx + 11, ky - 48);
      ctx.stroke();

      // Ấm trà đồng trên quầy bếp
      const tx = kx + 132;
      ctx.fillStyle = '#c88a4b';
      ctx.beginPath();
      ctx.ellipse(tx, ky - 20, 18, 13, 0, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = '#8b5a2b';
      ctx.fillRect(tx - 8, ky - 35, 16, 5);
      ctx.strokeStyle = '#c88a4b';
      ctx.lineWidth = 3;
      ctx.beginPath();
      ctx.arc(tx - 16, ky - 22, 7, Math.PI * 0.5, Math.PI * 1.5);
      ctx.stroke();

      // Hũ bánh quy gừng + chồng đĩa sứ bên phải quầy bếp
      const jx = kx + 220;
      if (jx < W - 260) {
        ctx.fillStyle = 'rgba(238, 244, 255, 0.25)';
        ctx.beginPath();
        ctx.roundRect(jx, ky - 38, 26, 28, 5);
        ctx.fill();
        ctx.fillStyle = '#d98a3d';
        ctx.beginPath();
        ctx.arc(jx + 13, ky - 20, 7, 0, Math.PI * 2);
        ctx.arc(jx + 9, ky - 28, 5.5, 0, Math.PI * 2);
        ctx.fill();
        ctx.fillStyle = '#e8344e';
        ctx.fillRect(jx - 2, ky - 42, 30, 6);

        // Chồng đĩa sứ
        for (let p = 0; p < 3; p += 1) {
          ctx.fillStyle = p % 2 ? '#dbe4f0' : '#eef4ff';
          ctx.beginPath();
          ctx.roundRect(jx + 44, ky - 14 - p * 5, 34, 4, 2);
          ctx.fill();
        }
      }

      // Kệ gỗ treo tường + lọ gia vị & cây xanh nhỏ
      const sx = kx + 34;
      const sy = ky - 96;
      if (sy > 310) {
        ctx.fillStyle = '#4e2f20';
        ctx.beginPath();
        ctx.roundRect(sx, sy, 156, 9, 3);
        ctx.fill();
        for (const [ox, col] of [[16, '#fbbf24'], [46, '#3fd08f'], [76, '#f472b6'], [108, '#8fd0ff']]) {
          ctx.fillStyle = col;
          ctx.beginPath();
          ctx.roundRect(sx + ox, sy - 20, 16, 20, 3);
          ctx.fill();
          ctx.fillStyle = '#8b5a3c';
          ctx.fillRect(sx + ox + 2, sy - 23, 12, 4);
        }
      }
      ctx.restore();
    }

    // 5. Sàn gỗ ấm áp phía dưới + thảm dệt Giáng Sinh
    const floorGrad = ctx.createLinearGradient(0, floorY, 0, H);
    floorGrad.addColorStop(0, '#3a2216');
    floorGrad.addColorStop(0.35, '#2b1810');
    floorGrad.addColorStop(1, '#160b06');
    ctx.fillStyle = floorGrad;
    ctx.fillRect(0, floorY, W, H - floorY);

    ctx.strokeStyle = 'rgba(10, 5, 2, 0.55)';
    ctx.lineWidth = 2;
    for (const r of [floorY, floorY + 30, floorY + 66, floorY + 104]) {
      if (r < H) {
        ctx.beginPath();
        ctx.moveTo(0, r);
        ctx.lineTo(W, r);
        ctx.stroke();
      }
    }

    // Thảm len dệt nhỏ trước quầy bếp
    if (W > 760) {
      const rx = Math.max(300, W * 0.34);
      const rw = Math.min(340, W * 0.28);
      const ry = floorY + 16;
      ctx.save();
      ctx.fillStyle = '#6b1d2f';
      ctx.beginPath();
      ctx.roundRect(rx, ry, rw, 52, 8);
      ctx.fill();
      ctx.strokeStyle = '#d4a359';
      ctx.lineWidth = 2;
      ctx.strokeRect(rx + 8, ry + 6, rw - 16, 40);
      ctx.restore();
    }
  };

  return { draw };
}

function mountTopbarControls(onToggle) {
  const statusBar = document.querySelector('.topbar-status');
  if (!statusBar) return;

  if (!document.getElementById('xmasCountdown')) {
    const now = new Date();
    const xmas = new Date(now.getFullYear(), 11, 25);
    const days = Math.ceil((xmas - now) / 864e5);
    const cd = document.createElement('div');
    cd.id = 'xmasCountdown';
    cd.className = 'xmas-countdown';
    cd.title = 'Đếm ngược tới Giáng sinh';
    const label = days > 0 ? 'Noel' : 'Giáng sinh';
    const val = days > 0 ? `Còn ${days} ngày` : (days === 0 ? 'Hôm nay!' : 'Chúc mừng!');
    cd.innerHTML = `<span>${label}:</span><b>${val}</b>`;
    statusBar.prepend(cd);
  }

  if (!document.getElementById('btnXmasToggle')) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.id = 'btnXmasToggle';
    btn.className = 'xmas-toggle-btn';
    btn.innerHTML = '<span class="xmas-toggle-dot" aria-hidden="true"></span><span>❄ Lễ hội</span>';

    const syncLabel = () => {
      const on = isHolidayEnabled();
      btn.setAttribute('aria-pressed', on ? 'true' : 'false');
      btn.title = on ? 'Tắt giao diện Đêm Noel' : 'Bật giao diện Đêm Noel';
    };
    syncLabel();

    btn.addEventListener('click', () => {
      const next = !isHolidayEnabled();
      setHolidayEnabled(next);
      syncLabel();
      onToggle(next);
    });
    statusBar.prepend(btn);
  }
}

function mountSidebarTree() {
  const sidebar = document.querySelector('.sidebar');
  if (!sidebar || document.getElementById('xmasTreeWrap')) {
    return { hang: () => {} };
  }

  const wrap = document.createElement('div');
  wrap.id = 'xmasTreeWrap';
  wrap.className = 'xmas-tree-wrap';
  wrap.innerHTML = `
    <svg viewBox="0 -6 120 166" aria-hidden="true">
      <defs>
        <linearGradient id="xmasTreeGrad" x1="0" x2="1">
          <stop offset="0" stop-color="#103f31"/>
          <stop offset=".5" stop-color="#1d7556"/>
          <stop offset="1" stop-color="#34a77c"/>
        </linearGradient>
      </defs>
      <ellipse cx="60" cy="152" rx="56" ry="7" fill="#dfe8fb"/>
      <rect x="54" y="120" width="12" height="22" fill="#6b4226"/>
      <rect x="16" y="138" width="22" height="15" rx="2" fill="#e8344e"/>
      <rect x="25" y="138" width="4" height="15" fill="#ffb42e"/>
      <rect x="84" y="142" width="18" height="11" rx="2" fill="#8fd0ff"/>
      <rect x="91" y="142" width="4" height="11" fill="#e8344e"/>
      <g fill="url(#xmasTreeGrad)" stroke="#0d3b2c" stroke-width="1.2" stroke-linejoin="round">
        <path d="M60 62C46 86 28 100 14 122Q24 130 34 122Q47 132 60 124Q73 132 86 122Q96 130 106 122C92 100 74 86 60 62Z"/>
        <path d="M60 34C50 54 36 66 24 84Q32 90 40 84Q50 92 60 86Q70 92 80 84Q88 90 96 84C84 66 70 54 60 34Z"/>
        <path d="M60 14C54 28 44 38 36 52Q42 58 48 53Q54 60 60 54Q66 60 72 53Q78 58 84 52C76 38 66 28 60 14Z"/>
      </g>
      <g fill="none" stroke="#eef4ff" stroke-width="2.6" stroke-linecap="round">
        <path d="M36 52Q42 58 48 53Q54 60 60 54Q66 60 72 53Q78 58 84 52"/>
        <path d="M24 84Q32 90 40 84Q50 92 60 86Q70 92 80 84Q88 90 96 84"/>
        <path d="M14 122Q24 130 34 122Q47 132 60 124Q73 132 86 122Q96 130 106 122"/>
      </g>
      <g class="xmas-tree-lt" fill="none" stroke="#ffb42e" stroke-width="2.4" stroke-linecap="round" stroke-dasharray="0.1 5.5">
        <path d="M43 40Q60 50 77 40"/>
        <path d="M32 70Q60 86 88 70"/>
        <path d="M24 102Q60 122 96 102"/>
      </g>
      <path class="xmas-tree-star" d="M60 -2L62.5 4.6L69.5 4.9L64 9.3L65.9 16.1L60 12.2L54.1 16.1L56 9.3L50.5 4.9L57.5 4.6Z" fill="#ffb42e" stroke="#fff3c0" stroke-width=".8" stroke-linejoin="round"/>
      <g id="xmasBaus"></g>
    </svg>
    <div><b id="xmasTreeCount">0</b>/12 châu Giáng sinh</div>
  `;
  const footer = sidebar.querySelector('.sidebar-footer');
  if (footer) sidebar.insertBefore(wrap, footer);
  else sidebar.appendChild(wrap);

  const baus = wrap.querySelector('#xmasBaus');
  const countEl = wrap.querySelector('#xmasTreeCount');
  let hung = 0;

  BAUBLE_POS.forEach(([x, y], i) => {
    baus.insertAdjacentHTML(
      'beforeend',
      `<g class="xmas-bau" style="animation-delay:${(i * 0.3).toFixed(1)}s">
        <path d="M${x} ${y - 5}v2" stroke="#ffb42e" stroke-width=".8"/>
        <circle cx="${x}" cy="${y}" r="3.8" fill="${COLORS[i % 4]}" stroke="#0b1230" stroke-opacity=".35" stroke-width=".6"/>
        <circle cx="${x - 1.2}" cy="${y - 1.3}" r="1.1" fill="#fff" opacity=".75"/>
      </g>`
    );
  });

  const hang = () => {
    if (hung >= 12) return false;
    baus.children[hung].classList.add('on');
    hung += 1;
    countEl.textContent = String(hung);
    return true;
  };

  hang();
  hang();
  hang();

  return { hang };
}

function createNoelWorld(treeApi, roomBackdrop) {
  let canvas = document.getElementById('xmasSnowCanvas');
  if (!canvas) {
    canvas = document.createElement('canvas');
    canvas.id = 'xmasSnowCanvas';
    canvas.className = 'xmas-snow-canvas';
    canvas.setAttribute('aria-hidden', 'true');
    document.body.appendChild(canvas);
  }

  const ctx = canvas.getContext('2d');
  const kitten = createNoelKittenController();
  const reducedMotion = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
  const CW = 8;

  let W = window.innerWidth;
  let H = window.innerHeight;
  let dpr = 1;
  let flakes = [];
  let parts = [];
  let drift = [];
  let vx = 0;
  let pmx = 0;
  let rafId = 0;
  let running = false;
  let lastNow = performance.now();
  let T = 0;

  const resize = () => {
    dpr = Math.min(window.devicePixelRatio || 1, 2);
    W = window.innerWidth;
    H = window.innerHeight;
    canvas.width = Math.floor(W * dpr);
    canvas.height = Math.floor(H * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    const count = Math.round(Math.min(130, Math.max(36, W / 10)));
    flakes = Array.from({ length: count }, () => ({
      x: rnd(0, W),
      y: rnd(0, H),
      r: rnd(0.8, 3.0),
      ph: rnd(0, 7),
    }));
    drift = Array.from(
      { length: Math.ceil(W / CW) + 2 },
      (_, i) => 6 + 3 * Math.sin(i * 0.31) + 2 * Math.sin(i * 0.83 + 1)
    );
  };

  const drawSnowDrift = () => {
    ctx.beginPath();
    ctx.moveTo(0, H);
    ctx.lineTo(0, H - drift[0]);
    for (let i = 1; i < drift.length - 1; i += 1) {
      ctx.quadraticCurveTo(i * CW, H - drift[i], (i + 0.5) * CW, H - (drift[i] + drift[i + 1]) / 2);
    }
    ctx.lineTo(W + CW, H);
    ctx.closePath();
    const sg = ctx.createLinearGradient(0, H - 30, 0, H);
    sg.addColorStop(0, '#ffffff');
    sg.addColorStop(1, '#b9ccf0');
    ctx.fillStyle = sg;
    ctx.fill();
  };

  const drawStar = (x, y, s) => {
    ctx.beginPath();
    for (let i = 0; i < 8; i += 1) {
      const a = (i * Math.PI) / 4;
      const r = i % 2 ? s * 0.3 : s;
      ctx.lineTo(x + Math.cos(a) * r, y + Math.sin(a) * r);
    }
    ctx.closePath();
    ctx.fill();
  };

  const frame = (now) => {
    if (!running) return;
    const dt = Math.min(0.05, (now - lastNow) / 1000);
    lastNow = now;
    T += dt;

    roomBackdrop.draw(W, H, T);
    ctx.clearRect(0, 0, W, H);
    if (!reducedMotion) {
      vx *= 0.92;
      const wind = vx * 0.5 + Math.sin(T * 0.4) * 8;
      ctx.fillStyle = '#eef4ff';
      for (const f of flakes) {
        f.y += (f.r * 11 + 12) * dt;
        f.x += (Math.sin(T * 1.3 + f.ph) * 10 + wind * (0.4 + f.r * 0.25)) * dt;
        const col = Math.max(0, Math.min(drift.length - 1, (f.x / CW) | 0));
        if (f.y > H - drift[col]) {
          drift[col] = Math.min(26, drift[col] + 0.05);
          f.y = -6;
          f.x = rnd(0, W);
        }
        if (f.x > W + 6) f.x = -6;
        if (f.x < -6) f.x = W + 6;
        ctx.globalAlpha = 0.35 + f.r * 0.2;
        ctx.beginPath();
        ctx.arc(f.x, f.y, f.r, 0, Math.PI * 2);
        ctx.fill();
      }
      ctx.globalAlpha = 1;
      for (let i = 1; i < drift.length - 1; i += 1) {
        drift[i] = (drift[i - 1] + drift[i] * 2 + drift[i + 1]) / 4;
      }
    }

    drawSnowDrift();

    for (let i = parts.length - 1; i >= 0; i -= 1) {
      const p = parts[i];
      p.l -= dt * 1.6;
      if (p.l <= 0) {
        parts.splice(i, 1);
        continue;
      }
      p.x += p.vx * dt;
      p.y += p.vy * dt;
      ctx.globalAlpha = p.l;
      ctx.fillStyle = p.c;
      drawStar(p.x, p.y, p.s * p.l);
    }
    ctx.globalAlpha = 1;

    kitten.stepAndDraw(ctx, dt, T, W, H, drift, reducedMotion);
    rafId = window.requestAnimationFrame(frame);
  };

  window.addEventListener('resize', resize);
  window.addEventListener('mousemove', (e) => {
    vx = e.clientX - pmx;
    pmx = e.clientX;
    kitten.updatePointer(e.clientX, e.clientY);
    if (running && !reducedMotion && Math.random() < 0.38) {
      parts.push({
        x: e.clientX,
        y: e.clientY,
        vx: rnd(-12, 12),
        vy: rnd(6, 30),
        l: 1,
        s: rnd(3, 6),
        c: Math.random() < 0.6 ? '#ffb42e' : '#8fd0ff',
      });
    }
  });

  window.addEventListener('pointerdown', (e) => {
    if (!running || e.target?.closest?.('.xmas-toy-dock')) return;
    kitten.handleClick(e.clientX, e.clientY, W, H);
  });

  const knownDone = new Set();
  subscribe((st) => {
    const jobs = Array.isArray(st?.jobs) ? st.jobs : [];
    let newlyDone = false;
    for (const j of jobs) {
      if (j && j.status === 'done' && j.id && !knownDone.has(j.id)) {
        knownDone.add(j.id);
        newlyDone = true;
      }
    }
    if (newlyDone) {
      treeApi.hang();
      kitten.cheer('Xong rồi, meo!');
    }
  });

  const start = () => {
    if (running || !isHolidayEnabled() || document.hidden) return;
    running = true;
    resize();
    lastNow = performance.now();
    rafId = window.requestAnimationFrame(frame);
  };

  const stop = () => {
    running = false;
    if (rafId) {
      window.cancelAnimationFrame(rafId);
      rafId = 0;
    }
    roomBackdrop.draw(W, H, T);
    ctx.clearRect(0, 0, W, H);
  };

  document.addEventListener('visibilitychange', () => {
    if (document.hidden) stop();
    else start();
  });

  return { start, stop };
}

export function initChristmasTheme() {
  const enabled = isHolidayEnabled();
  setHolidayEnabled(enabled);

  const roomBackdrop = createRoomBackdrop();
  const treeApi = mountSidebarTree();
  const world = createNoelWorld(treeApi, roomBackdrop);
  mountTopbarControls((isOn) => {
    if (isOn) world.start();
    else world.stop();
  });

  if (enabled) world.start();
}
