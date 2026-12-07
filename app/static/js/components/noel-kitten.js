/**
 * mangadl — Bé Mèo Con Giáng Sinh + Bối cảnh hộp quà & cành thông + AI di chuyển tương tác
 * Chiết xuất & tối ưu từ mẫu mèo con Giáng Sinh, tuân thủ APP_CSP (script-src 'self')
 */

const clamp = (v, min, max) => Math.max(min, Math.min(max, v));
const lerp = (a, b, t) => a + (b - a) * t;
const rnd = (a, b) => a + Math.random() * (b - a);

const HATS = ['santaHat', 'goldenStar', 'redBow'];
const SCENE_SCALE = 0.44;
const BOX_W = 190;
const BOX_H = 128;

function drawHeart(c, x, y, size, rot = 0) {
  c.save();
  c.translate(x, y);
  c.rotate(rot);
  c.beginPath();
  c.moveTo(0, size * 0.35);
  c.bezierCurveTo(-size * 0.9, -size * 0.45, -size * 1.15, size * 0.65, 0, size * 1.18);
  c.bezierCurveTo(size * 1.15, size * 0.65, size * 0.9, -size * 0.45, 0, size * 0.35);
  c.closePath();
  c.fill();
  c.restore();
}

function drawSparkle(c, x, y, r, rot = 0) {
  c.save();
  c.translate(x, y);
  c.rotate(rot);
  c.beginPath();
  for (let i = 0; i < 8; i += 1) {
    const rad = i % 2 === 0 ? r : r * 0.32;
    const a = (i * Math.PI) / 4;
    if (i === 0) c.moveTo(Math.cos(a) * rad, Math.sin(a) * rad);
    else c.lineTo(Math.cos(a) * rad, Math.sin(a) * rad);
  }
  c.closePath();
  c.fill();
  c.restore();
}

function drawHat(c, type, t) {
  if (type === 'navyBauble') {
    const r = 22;
    const hg = c.createRadialGradient(-6, -6, 2, 0, 0, r);
    hg.addColorStop(0, '#60a5fa');
    hg.addColorStop(0.4, '#1d4ed8');
    hg.addColorStop(1, '#0f172a');
    c.fillStyle = hg;
    c.beginPath();
    c.arc(0, 0, r, 0, Math.PI * 2);
    c.fill();
    c.fillStyle = 'rgba(255,255,255,0.65)';
    c.beginPath();
    c.ellipse(-7, -7, 5.5, 3, -0.55, 0, Math.PI * 2);
    c.fill();
  } else if (type === 'santaHat') {
    c.fillStyle = '#dc2626';
    c.beginPath();
    c.moveTo(-28, 12);
    c.quadraticCurveTo(-8, -36, 26, -24);
    c.quadraticCurveTo(18, -6, 26, 12);
    c.closePath();
    c.fill();
    c.fillStyle = '#f8fafc';
    c.beginPath();
    c.roundRect(-32, 6, 64, 13, 7);
    c.fill();
    c.beginPath();
    c.arc(28, -22, 8, 0, Math.PI * 2);
    c.fill();
  } else if (type === 'goldenStar') {
    c.fillStyle = '#fde047';
    c.shadowColor = '#f59e0b';
    c.shadowBlur = 12;
    drawSparkle(c, 0, -4, 26, Math.sin(t * 3) * 0.12);
    c.shadowBlur = 0;
  } else if (type === 'redBow') {
    c.fillStyle = '#e11d48';
    c.beginPath();
    c.ellipse(-20, 2, 22, 12, -0.22, 0, Math.PI * 2);
    c.ellipse(20, 2, 22, 12, 0.22, 0, Math.PI * 2);
    c.fill();
    c.fillStyle = '#f43f5e';
    c.beginPath();
    c.roundRect(-9, -6, 18, 15, 6);
    c.fill();
  } else if (type === 'snowmanCap') {
    c.fillStyle = '#1e293b';
    c.beginPath();
    c.roundRect(-30, 8, 60, 8, 4);
    c.fill();
    c.beginPath();
    c.roundRect(-20, -24, 40, 34, 5);
    c.fill();
    c.fillStyle = '#e11d48';
    c.fillRect(-20, 1, 40, 7);
  }
}

export function createNoelKittenController() {
  let toyMode = 'hand'; // 'hand' | 'laser' | 'feather'
  let hatIdx = 0;

  // Toy dock UI (góc dưới bên phải)
  let dock = document.getElementById('xmasToyDock');
  if (!dock) {
    dock = document.createElement('div');
    dock.id = 'xmasToyDock';
    dock.className = 'xmas-toy-dock';
    dock.innerHTML = `
      <button type="button" class="xmas-toy-btn is-active" data-toy="hand" title="Vuốt ve bé mèo">🖐️ Vuốt ve</button>
      <button type="button" class="xmas-toy-btn" data-toy="laser" title="Chiếu đèn laser cho mèo đuổi">🔴 Laser</button>
      <button type="button" class="xmas-toy-btn" data-toy="feather" title="Đùa mèo với lông vũ">🪶 Lông vũ</button>
      <button type="button" class="xmas-toy-btn" data-toy-replay title="Xem lại hoạt cảnh mở đầu">↺ Intro</button>
      <button type="button" class="xmas-toy-btn" data-toy-collapse title="Thu gọn / Mở rộng">–</button>
    `;
    document.body.appendChild(dock);

    dock.querySelectorAll('[data-toy]').forEach((btn) => {
      btn.addEventListener('click', () => {
        toyMode = btn.dataset.toy;
        dock.querySelectorAll('[data-toy]').forEach((b) => b.classList.toggle('is-active', b === btn));
        if (toyMode === 'laser' || toyMode === 'feather') {
          if (ai.act === 'intro') ai.act = 'playtime';
          ai.until = 0; // Đánh thức mèo đuổi theo đồ chơi ngay lập tức
          if (ai.plat === 'box' && ai.mode !== 'jump') {
            ai.forceHopOut = true;
          } else if (ai.mode !== 'jump') {
            ai.mode = 'chase';
          }
        } else if (ai.mode === 'chase') {
          ai.mode = 'sit';
          ai.until = performance.now() + 1800;
        }
      });
    });

    dock.querySelector('[data-toy-replay]').addEventListener('click', () => {
      ai.act = 'intro';
      ai.introTime = 0;
      ai.introFired.clear();
      ai.plat = 'box';
      ai.jump = null;
      ai.mode = 'inBox';
      ai.hasHat = false;
      ai.dir = 1;
      ai.inited = false;
    });

    const collapseBtn = dock.querySelector('[data-toy-collapse]');
    collapseBtn.addEventListener('click', () => {
      const next = !dock.classList.contains('is-collapsed');
      dock.classList.toggle('is-collapsed', next);
      collapseBtn.textContent = next ? '🐱' : '–';
    });
  }

  // Feather Verlet chain
  const FEATHER_N = 7;
  const FEATHER_LEN = 14;
  const feather = Array.from({ length: FEATHER_N }, () => ({ x: 0, y: 0, ox: 0, oy: 0 }));
  const laserTrail = [];
  const fxParts = [];

  // Swinging ornament on pine branch
  const bauble = { angle: 0.15, vel: 0 };

  // Kitten AI state
  const ai = {
    act: 'intro', // 'intro' | 'playtime'
    introTime: 0,
    introFired: new Set(),
    hasHat: false,
    boxWobble: 0,
    boxSqX: 1,
    boxSqY: 1,
    flapOpen: 0,
    bowLoose: 0,
    kittenVisible: false,
    kittenRise: 0,
    introExpr: 'normal',
    merryAlpha: 0,
    mode: 'inBox', // 'inBox' | 'walk' | 'chase' | 'jump' | 'sit' | 'sleep'
    x: 0,
    y: 0,
    tx: 0,
    dir: -1,
    plat: 'box',
    jump: null,
    until: performance.now() + 1800,
    idleSince: performance.now(),
    walkPhase: 0,
    blinkTimer: 2.2,
    blinkProg: 0,
    happyUntil: 0,
    blush: 0,
    lookX: 0,
    lookY: 0,
    sayText: '',
    sayUntil: 0,
    swatProg: 0,
    swatTx: 0,
    swatTy: 0,
    swatCooldown: 0,
    forceHopOut: false,
    inited: false,
  };

  let pointerX = -999;
  let pointerY = -999;

  const getBoxGeom = (W, H) => {
    const mobile = W < 760;
    const bottom = H - (mobile ? 114 : 60);
    const cx = W - 110;
    return { cx, bottom, rimY: bottom - BOX_H * SCENE_SCALE };
  };

  const spawnBurst = (x, y, kind = 'heart') => {
    for (let i = 0; i < (kind === 'heart' ? 6 : 12); i += 1) {
      fxParts.push({
        x: x + rnd(-16, 16),
        y: y + rnd(-12, 8),
        vx: rnd(-48, 48),
        vy: rnd(-95, -35),
        life: 1,
        size: rnd(5, 9),
        kind: i % 2 === 0 ? 'heart' : 'sparkle',
        color: i % 2 === 0 ? '#f472b6' : '#fde047',
      });
    }
  };

  const talk = (msg, dur = 1800) => {
    ai.sayText = msg;
    ai.sayUntil = performance.now() + dur;
  };

  const cheer = (msg = 'Xong rồi, meo!') => {
    ai.happyUntil = performance.now() + 1800;
    ai.blush = 1;
    talk(msg, 1800);
    spawnBurst(ai.x, ai.y - 42, 'heart');
  };

  const getSurface = (p, W, H, drift) => {
    const box = getBoxGeom(W, H);
    const floorY = Math.max(H - 118, H * 0.84);
    if (p === 'box') return { y: box.rimY + 8, x1: box.cx - 4, x2: box.cx + 4, depth: 1.0, ok: true };
    if (p === 'counter' && W > 760) {
      const kx = Math.max(250, W * 0.24);
      return { y: floorY - 128, x1: kx + 24, x2: W - 180, depth: 0.84, ok: true };
    }
    if (p === 'ground' || !p?.isConnected) {
      const col = clamp((ai.x / 8) | 0, 0, Math.max(0, drift.length - 1));
      return { y: H - Math.min(22, drift[col] || 8), x1: 42, x2: W - 42, depth: 1.04, ok: true };
    }
    const r = p.getBoundingClientRect();
    return {
      y: r.top + (p.matches('header') ? 54 : -2),
      x1: r.left + 32,
      x2: Math.max(r.left + 34, r.right - 32),
      depth: 0.9,
      ok: r.width > 90 && r.top > 54 && r.top < H - 56,
    };
  };

  const pickNextPerch = (W, H, drift) => {
    const list = [
      'ground',
      'counter',
      'box',
      ...document.querySelectorAll('.panel, .manga-card, .queue-item'),
    ].filter((p) => getSurface(p, W, H, drift).ok !== false);
    const others = list.filter((p) => p !== ai.plat);
    return others[(Math.random() * others.length) | 0] || 'ground';
  };

  const startJumpTo = (targetPlat, targetX, W, H, drift) => {
    const s = getSurface(targetPlat, W, H, drift);
    if (!s.ok) return;
    // Giới hạn khoảng nhảy ngang gần tự nhiên hơn (tối đa ~220px trừ khi về hộp)
    const clampedTarget = targetPlat === 'box'
      ? s.x1
      : clamp(targetX, ai.x - 220, ai.x + 220);
    const ex = clamp(clampedTarget, s.x1, s.x2);
    const fromS = getSurface(ai.plat, W, H, drift);
    ai.jump = {
      plat: targetPlat,
      sx: ai.x,
      sy: ai.y,
      ex,
      ey: s.y,
      sDepth: fromS.depth || 1,
      eDepth: s.depth || 1,
      t: 0,
      d: Math.max(0.42, Math.hypot(ex - ai.x, s.y - ai.y) / 480),
    };
    ai.mode = 'jump';
    ai.dir = ex >= ai.x ? 1 : -1;
  };

  const think = (W, H, drift) => {
    const now = performance.now();
    const s = getSurface(ai.plat, W, H, drift);

    // Đuổi theo đèn laser hoặc lông vũ!
    if ((toyMode === 'laser' || toyMode === 'feather') && pointerX > 0) {
      if (ai.plat === 'box') {
        startJumpTo('ground', Math.min(W - 210, Math.max(80, pointerX)), W, H, drift);
        return;
      }
      ai.mode = 'chase';
      ai.until = now + 800;
      return;
    }

    if (now - ai.idleSince > 18000 && Math.random() < 0.35) {
      ai.mode = ai.plat === 'box' ? 'inBox' : 'sleep';
      ai.until = now + rnd(6000, 9500);
      return;
    }

    const r = Math.random();
    if (ai.plat === 'box') {
      // Nhảy ra gần hộp quà rồi đi dạo quanh khu bếp
      startJumpTo('ground', W - rnd(175, 260), W, H, drift);
      return;
    }

    if (r < 0.16) {
      ai.mode = 'sit';
      ai.until = now + rnd(900, 1700);
    } else if (r < 0.56) {
      ai.tx = clamp(ai.x + rnd(-210, 210), s.x1, s.x2);
      ai.mode = 'walk';
      ai.until = now + 3800;
    } else {
      // Ưu tiên nhảy lên mặt quầy bếp để chơi cùng cốc cacao
      const counterS = getSurface('counter', W, H, drift);
      if (ai.plat === 'ground' && counterS.ok && Math.random() < 0.5) {
        startJumpTo('counter', clamp(ai.x, counterS.x1, counterS.x2), W, H, drift);
        return;
      }
      const next = pickNextPerch(W, H, drift);
      const ns = getSurface(next, W, H, drift);
      startJumpTo(next, next === 'box' ? ns.x1 : rnd(ns.x1, ns.x2), W, H, drift);
    }
  };

  const updatePointer = (x, y) => {
    pointerX = x;
    pointerY = y;
    ai.idleSince = performance.now();
    if (ai.mode === 'sleep') {
      ai.mode = 'sit';
      talk('...meo?', 1200);
    }
    if (toyMode === 'laser') {
      laserTrail.push({ x, y });
      if (laserTrail.length > 14) laserTrail.shift();
    }
    // Vuốt ve bất cứ lúc nào khi rê chuột qua bé mèo (không dịch chuyển về hộp)
    if (Math.hypot(x - ai.x, y - (ai.y - 24)) < 52) {
      ai.blush = Math.min(1, ai.blush + 0.1);
      ai.happyUntil = performance.now() + 850;
      if (toyMode === 'hand' && ai.mode !== 'jump') {
        if (ai.plat !== 'box') ai.mode = 'sit';
        ai.until = Math.max(ai.until, performance.now() + 2400);
      }
      if (Math.random() < 0.12) {
        fxParts.push({
          x: ai.x + rnd(-18, 18),
          y: ai.y - 46,
          vx: rnd(-20, 20),
          vy: rnd(-65, -35),
          life: 1,
          size: rnd(5, 8),
          kind: 'heart',
          color: '#f472b6',
        });
      }
    }
  };

  const handleClick = (x, y, W, H) => {
    const box = getBoxGeom(W, H);
    // Bấm vào bé mèo -> đổi mũ + cưng nựng
    if (Math.hypot(x - ai.x, y - (ai.y - 26)) < 46) {
      hatIdx = (hatIdx + 1) % HATS.length;
      cheer('Gừ gừ~ ♥');
      return true;
    }
    // Bấm vào quả châu trên cành thông -> lắc quả châu
    const bauX = W - 46 + Math.sin(bauble.angle) * 32;
    const bauY = box.bottom - 135 + Math.cos(bauble.angle) * 32;
    if (Math.hypot(x - bauX, y - bauY) < 26) {
      bauble.vel += (x < bauX ? 1 : -1) * 4.5;
      ai.swatProg = 0.01;
      ai.swatTx = bauX;
      ai.swatTy = bauY;
      return true;
    }
    // Bấm vào hộp quà -> gọi mèo nhảy ra hoặc nhảy vào hộp
    if (Math.hypot(x - box.cx, y - (box.bottom - 28)) < 52) {
      if (ai.plat === 'box') ai.forceHopOut = true;
      else startJumpTo('box', box.cx, W, H, []);
      return true;
    }
    // Bấm vào mặt quầy bếp -> gọi mèo nhảy lên quầy bếp
    const counterS = getSurface('counter', W, H, []);
    if (counterS.ok && Math.abs(y - counterS.y) < 38 && x >= counterS.x1 && x <= counterS.x2) {
      startJumpTo('counter', x, W, H, []);
      return true;
    }
    return false;
  };

  const drawSceneBack = (ctx, W, H, t) => {
    const box = getBoxGeom(W, H);
    ctx.save();
    // Hào quang ấm sau hộp quà
    const aura = ctx.createRadialGradient(box.cx, box.bottom - 44, 6, box.cx, box.bottom - 44, 92);
    aura.addColorStop(0, 'rgba(251, 191, 36, 0.22)');
    aura.addColorStop(1, 'rgba(251, 191, 36, 0)');
    ctx.fillStyle = aura;
    ctx.beginPath();
    ctx.arc(box.cx, box.bottom - 44, 92, 0, Math.PI * 2);
    ctx.fill();

    // Cành thông góc phải + đèn vàng + quả châu lắc lư
    ctx.save();
    ctx.strokeStyle = '#0f3d2e';
    ctx.lineWidth = 5;
    ctx.lineCap = 'round';
    ctx.beginPath();
    ctx.moveTo(W + 6, box.bottom - 156);
    ctx.quadraticCurveTo(W - 48, box.bottom - 136, W - 92, box.bottom - 144);
    ctx.stroke();

    for (let i = 0; i < 12; i += 1) {
      const f = i / 11;
      const bx = lerp(W + 2, W - 90, f);
      const by = box.bottom - 152 + Math.sin(f * Math.PI) * 10;
      const ang = -2.4 + Math.sin(t * 1.4 + i) * 0.05;
      ctx.strokeStyle = i % 2 === 0 ? '#1b6b4e' : '#268764';
      ctx.lineWidth = 2.4;
      ctx.beginPath();
      ctx.moveTo(bx, by);
      ctx.lineTo(bx + Math.cos(ang) * 18, by + Math.sin(ang) * 18);
      ctx.moveTo(bx, by);
      ctx.lineTo(bx + Math.cos(-ang + 0.4) * 16, by + Math.sin(-ang + 0.4) * 16);
      ctx.stroke();
      if (i % 3 === 1) {
        ctx.fillStyle = i % 2 ? '#fde047' : '#ff6b8b';
        ctx.beginPath();
        ctx.arc(bx - 4, by + 6, 2.5, 0, Math.PI * 2);
        ctx.fill();
      }
    }

    // Quả châu đỏ đung đưa
    const pivotX = W - 46;
    const pivotY = box.bottom - 136;
    ctx.save();
    ctx.translate(pivotX, pivotY);
    ctx.rotate(bauble.angle);
    ctx.strokeStyle = '#fde047';
    ctx.lineWidth = 1.2;
    ctx.beginPath();
    ctx.moveTo(0, 0);
    ctx.lineTo(0, 26);
    ctx.stroke();
    const bg = ctx.createRadialGradient(-3, 27, 2, 0, 31, 11);
    bg.addColorStop(0, '#fda4af');
    bg.addColorStop(0.45, '#e11d48');
    bg.addColorStop(1, '#881337');
    ctx.fillStyle = bg;
    ctx.beginPath();
    ctx.arc(0, 31, 11, 0, Math.PI * 2);
    ctx.fill();
    ctx.restore();
    ctx.restore();

    // Mặt trong hộp quà Kraft
    ctx.save();
    ctx.translate(box.cx, box.bottom);
    ctx.scale(SCENE_SCALE, SCENE_SCALE);
    const x = -BOX_W / 2;
    const y = -BOX_H;
    ctx.fillStyle = '#2a1810';
    ctx.beginPath();
    ctx.roundRect(x + 4, y - 10, BOX_W - 8, 36, 4);
    ctx.fill();
    ctx.fillStyle = '#7c4d2f';
    ctx.fillRect(x + 6, y - 8, BOX_W - 12, 12);
    ctx.restore();
    ctx.restore();
  };

  const drawBoxFront = (ctx, W, H) => {
    const box = getBoxGeom(W, H);
    ctx.save();
    ctx.translate(box.cx, box.bottom);
    ctx.rotate(ai.act === 'intro' ? ai.boxWobble : 0);
    ctx.scale(SCENE_SCALE * (ai.act === 'intro' ? ai.boxSqX : 1), SCENE_SCALE * (ai.act === 'intro' ? ai.boxSqY : 1));
    const x = -BOX_W / 2;
    const y = -BOX_H;
    const flapLen = BOX_W * 0.5;
    const flapAngle = (ai.act === 'intro' ? ai.flapOpen : 1.05) * 2.1;

    // Nắp mở hai bên
    for (const side of [-1, 1]) {
      ctx.save();
      ctx.translate(side < 0 ? x : x + BOX_W, y);
      ctx.rotate(side * flapAngle);
      ctx.fillStyle = '#ba8352';
      ctx.beginPath();
      ctx.roundRect(side < 0 ? 0 : -flapLen, -14, flapLen, 14, 3);
      ctx.fill();
      ctx.strokeStyle = '#7c4c26';
      ctx.lineWidth = 1.5;
      ctx.stroke();
      ctx.restore();
    }

    // Thân hộp bìa Kraft
    const boxGrad = ctx.createLinearGradient(x, y, x, 0);
    boxGrad.addColorStop(0, '#c78f5c');
    boxGrad.addColorStop(0.55, '#a87041');
    boxGrad.addColorStop(1, '#84522a');
    ctx.fillStyle = boxGrad;
    ctx.beginPath();
    ctx.roundRect(x, y, BOX_W, BOX_H, [3, 3, 10, 10]);
    ctx.fill();

    // Ruy-băng đỏ
    ctx.fillStyle = '#e11d48';
    ctx.fillRect(-18, y, 36, BOX_H);
    ctx.fillStyle = '#f43f5e';
    ctx.fillRect(x, y + 54, BOX_W, 24);

    // Nơ đỏ trên nắp (bung ra khi mở hộp ở Intro)
    const bowLoose = ai.act === 'intro' ? ai.bowLoose : 1;
    if (bowLoose < 0.98) {
      ctx.save();
      ctx.translate(bowLoose * 120, y - 12 + Math.pow(bowLoose, 1.8) * 110);
      ctx.rotate(bowLoose * 1.1);
      ctx.globalAlpha = 1 - bowLoose * 0.85;
      ctx.fillStyle = '#e11d48';
      ctx.beginPath();
      ctx.ellipse(-22, -4, 24, 12, -0.25, 0, Math.PI * 2);
      ctx.ellipse(22, -4, 24, 12, 0.25, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = '#f43f5e';
      ctx.beginPath();
      ctx.roundRect(-9, -10, 18, 14, 5);
      ctx.fill();
      ctx.restore();
    }
    ctx.restore();
  };

  const drawKittenSprite = (ctx, t) => {
    if (ai.act === 'intro' && !ai.kittenVisible) return;
    const now = performance.now();
    const isHappy = now < ai.happyUntil || (ai.act === 'intro' && ai.introExpr === 'happy');
    const isSleeping = ai.mode === 'sleep';
    const isWalking = ai.mode === 'walk' || ai.mode === 'chase';
    const depth = ai.depth || 1;
    const scale = SCENE_SCALE * depth;

    // Bóng đổ tiếp xúc tạo chiều sâu 2.5D (thu nhỏ & mờ dần khi nhảy lên cao)
    if (ai.plat !== 'box' || ai.mode === 'jump') {
      const groundY = ai.groundY ?? ai.y;
      const lift = Math.max(0, groundY - ai.y);
      const shFactor = clamp(1 - lift / 140, 0.35, 1);
      ctx.save();
      ctx.fillStyle = `rgba(6, 3, 12, ${(0.42 * shFactor).toFixed(2)})`;
      ctx.beginPath();
      ctx.ellipse(ai.x, groundY + 6, 30 * depth * shFactor, 8 * depth * shFactor, 0, 0, Math.PI * 2);
      ctx.fill();
      ctx.restore();
    }

    ctx.save();
    ctx.translate(ai.x, ai.y - 24 * depth);
    const sqX = ai.sqX || 1;
    const sqY = ai.sqY || 1;
    ctx.scale(scale * sqX * (isWalking || ai.mode === 'jump' ? ai.dir : 1), scale * sqY);

    // Đuôi vẫy khi đi / ngồi ngoài hộp
    if (ai.plat !== 'box') {
      ctx.save();
      ctx.translate(-52, 22);
      ctx.rotate(Math.sin(t * (isWalking ? 8 : 2.6)) * 0.3);
      ctx.strokeStyle = '#efe7de';
      ctx.lineWidth = 18;
      ctx.lineCap = 'round';
      ctx.beginPath();
      ctx.moveTo(0, 0);
      ctx.quadraticCurveTo(-34, -18, -28, -46);
      ctx.stroke();
      ctx.restore();
    }

    // Thân tròn
    const bodyGrad = ctx.createRadialGradient(0, 10, 10, 0, 25, 82);
    bodyGrad.addColorStop(0, '#fffdf9');
    bodyGrad.addColorStop(0.75, '#f3ece4');
    bodyGrad.addColorStop(1, '#d8cdc2');
    ctx.fillStyle = bodyGrad;
    ctx.beginPath();
    ctx.ellipse(0, 26, 68, 54, 0, 0, Math.PI * 2);
    ctx.fill();

    // Chân nhỏ bước đi khi ra khỏi hộp
    if (ai.plat !== 'box') {
      const step = isWalking ? Math.sin(ai.walkPhase) * 14 : 0;
      ctx.fillStyle = '#fffdf9';
      ctx.beginPath();
      ctx.ellipse(-30 + step, 68, 16, 11, 0, 0, Math.PI * 2);
      ctx.ellipse(26 - step, 68, 16, 11, 0, 0, Math.PI * 2);
      ctx.fill();
    }

    // Đầu mèo
    ctx.save();
    const bobY = isWalking ? -Math.abs(Math.sin(ai.walkPhase)) * 6 : Math.sin(t * 2.3) * 2;
    ctx.translate(0, -32 + bobY);

    // Tai xám than & lòng tai hồng
    for (const side of [-1, 1]) {
      ctx.save();
      ctx.translate(side * 46, -42);
      ctx.rotate(side * (0.22 + Math.sin(t * 3 + side) * 0.04));
      ctx.fillStyle = '#333645';
      ctx.beginPath();
      ctx.moveTo(-22, 22);
      ctx.quadraticCurveTo(-4, -34, 4, -36);
      ctx.quadraticCurveTo(16, -24, 24, 24);
      ctx.closePath();
      ctx.fill();
      ctx.fillStyle = '#f9a8d4';
      ctx.beginPath();
      ctx.moveTo(-11, 14);
      ctx.quadraticCurveTo(-2, -18, 3, -20);
      ctx.quadraticCurveTo(10, -12, 13, 16);
      ctx.closePath();
      ctx.fill();
      ctx.restore();
    }

    // Mặt tròn phúng phính + mảng màu pastel
    const headGrad = ctx.createRadialGradient(-12, -16, 12, 0, 0, 82);
    headGrad.addColorStop(0, '#ffffff');
    headGrad.addColorStop(0.72, '#f8f2eb');
    headGrad.addColorStop(1, '#dfd4c9');
    ctx.fillStyle = headGrad;
    ctx.beginPath();
    ctx.ellipse(0, 4, 74, 62, 0, 0, Math.PI * 2);
    ctx.fill();
    ctx.beginPath();
    ctx.arc(-52, 18, 28, 0, Math.PI * 2);
    ctx.arc(52, 18, 28, 0, Math.PI * 2);
    ctx.fill();

    ctx.save();
    ctx.beginPath();
    ctx.ellipse(0, 4, 74, 62, 0, 0, Math.PI * 2);
    ctx.clip();
    ctx.fillStyle = 'rgba(165, 180, 252, 0.25)';
    ctx.beginPath();
    ctx.ellipse(-44, -32, 38, 28, -0.3, 0, Math.PI * 2);
    ctx.fill();
    ctx.fillStyle = 'rgba(253, 224, 71, 0.24)';
    ctx.beginPath();
    ctx.ellipse(44, -28, 34, 24, 0.3, 0, Math.PI * 2);
    ctx.fill();
    ctx.restore();

    // Má hồng
    const blushA = clamp(0.42 + ai.blush * 0.45, 0, 0.88);
    for (const side of [-1, 1]) {
      const blush = ctx.createRadialGradient(side * 44, 16, 2, side * 44, 16, 19);
      blush.addColorStop(0, `rgba(244, 114, 182, ${blushA})`);
      blush.addColorStop(1, 'rgba(244, 114, 182, 0)');
      ctx.fillStyle = blush;
      ctx.beginPath();
      ctx.arc(side * 44, 16, 19, 0, Math.PI * 2);
      ctx.fill();
    }

    // Đôi mắt to long lanh hoặc cười/ngủ
    const eyeY = -2;
    const eyeSep = 28;
    if (isHappy || isSleeping || ai.blinkProg > 0.45) {
      ctx.strokeStyle = '#232333';
      ctx.lineWidth = 4.2;
      ctx.lineCap = 'round';
      for (const side of [-1, 1]) {
        ctx.beginPath();
        if (isHappy) {
          ctx.arc(side * eyeSep, eyeY + 5, 13, Math.PI * 1.15, Math.PI * 1.85);
        } else {
          ctx.arc(side * eyeSep, eyeY - 2, 12, Math.PI * 0.15, Math.PI * 0.85);
        }
        ctx.stroke();
      }
    } else {
      const eyeR = toyMode === 'laser' ? 16.2 : 14.2;
      const px = ai.lookX * 5;
      const py = ai.lookY * 4.5;
      for (const side of [-1, 1]) {
        const ex = side * eyeSep;
        ctx.fillStyle = '#181824';
        ctx.beginPath();
        ctx.ellipse(ex, eyeY, eyeR, eyeR * 1.05, 0, 0, Math.PI * 2);
        ctx.fill();
        ctx.fillStyle = 'rgba(96, 165, 250, 0.22)';
        ctx.beginPath();
        ctx.arc(ex + px * 0.35, eyeY + 5, eyeR * 0.52, 0, Math.PI * 2);
        ctx.fill();
        ctx.fillStyle = '#ffffff';
        ctx.beginPath();
        ctx.arc(ex - 4.5 + px * 0.55, eyeY - 4.5 + py * 0.55, 5.2, 0, Math.PI * 2);
        ctx.fill();
        ctx.beginPath();
        ctx.arc(ex + 4.5 + px * 0.45, eyeY + 4 + py * 0.45, 2.3, 0, Math.PI * 2);
        ctx.fill();
      }
    }

    // Mũi hồng + miệng w + ria mép
    ctx.fillStyle = '#f472b6';
    ctx.beginPath();
    ctx.moveTo(-5, 11);
    ctx.lineTo(5, 11);
    ctx.lineTo(0, 17);
    ctx.closePath();
    ctx.fill();

    ctx.strokeStyle = '#332d3b';
    ctx.lineWidth = 2.6;
    ctx.lineCap = 'round';
    ctx.beginPath();
    ctx.moveTo(-11, 20);
    ctx.quadraticCurveTo(-5.5, 27, 0, 20);
    ctx.quadraticCurveTo(5.5, 27, 11, 20);
    ctx.stroke();

    ctx.strokeStyle = 'rgba(85, 78, 95, 0.45)';
    ctx.lineWidth = 1.5;
    for (const side of [-1, 1]) {
      ctx.beginPath();
      ctx.moveTo(side * 48, 12);
      ctx.lineTo(side * 82, 7);
      ctx.moveTo(side * 50, 20);
      ctx.lineTo(side * 84, 21);
      ctx.stroke();
    }

    // Mũ Giáng sinh (chỉ đội sau khi thụp xuống đổi mũ trong Intro hoặc ở Playtime)
    if (ai.act !== 'intro' || ai.hasHat) {
      ctx.save();
      ctx.translate(0, -75);
      drawHat(ctx, HATS[hatIdx], t);
      ctx.restore();
    }

    ctx.restore(); // end head
    ctx.restore(); // end kitten

    // Bàn chân trước khi ngồi trong hộp
    if (ai.plat === 'box') {
      const box = getBoxGeom(ctx.canvas.clientWidth || window.innerWidth, ctx.canvas.clientHeight || window.innerHeight);
      for (const side of [-1, 1]) {
        ctx.save();
        ctx.translate(box.cx + side * 24, box.rimY + 4);
        ctx.scale(SCENE_SCALE, SCENE_SCALE);
        ctx.fillStyle = '#fffdf9';
        ctx.beginPath();
        ctx.ellipse(0, 0, 22, 14, 0, 0, Math.PI * 2);
        ctx.fill();
        ctx.strokeStyle = '#d6ccc2';
        ctx.lineWidth = 1.6;
        ctx.beginPath();
        ctx.moveTo(-6, 2);
        ctx.lineTo(-6, 11);
        ctx.moveTo(6, 2);
        ctx.lineTo(6, 11);
        ctx.stroke();
        ctx.restore();
      }
    }
  };

  const drawToysAndBubble = (ctx, t) => {
    const now = performance.now();
    if (toyMode === 'laser' && pointerX > 0) {
      for (let i = 0; i < laserTrail.length; i += 1) {
        const pt = laserTrail[i];
        const a = (i / laserTrail.length) * 0.45;
        ctx.fillStyle = `rgba(255, 45, 85, ${a})`;
        ctx.beginPath();
        ctx.arc(pt.x, pt.y, 3.5 * (i / laserTrail.length), 0, Math.PI * 2);
        ctx.fill();
      }
      const pulse = 1 + Math.sin(t * 18) * 0.18;
      ctx.save();
      ctx.globalCompositeOperation = 'lighter';
      const rg = ctx.createRadialGradient(pointerX, pointerY, 0, pointerX, pointerY, 16 * pulse);
      rg.addColorStop(0, '#ffffff');
      rg.addColorStop(0.28, '#ff2d55');
      rg.addColorStop(1, 'rgba(255, 45, 85, 0)');
      ctx.fillStyle = rg;
      ctx.beginPath();
      ctx.arc(pointerX, pointerY, 16 * pulse, 0, Math.PI * 2);
      ctx.fill();
      ctx.restore();
    } else if (toyMode === 'feather' && pointerX > 0) {
      ctx.save();
      ctx.strokeStyle = '#f43f5e';
      ctx.lineWidth = 3.2;
      ctx.lineCap = 'round';
      ctx.beginPath();
      ctx.moveTo(feather[0].x, feather[0].y);
      for (let i = 1; i < FEATHER_N; i += 1) ctx.lineTo(feather[i].x, feather[i].y);
      ctx.stroke();
      const tip = feather[FEATHER_N - 1];
      const prev = feather[FEATHER_N - 2];
      ctx.translate(tip.x, tip.y);
      ctx.rotate(Math.atan2(tip.y - prev.y, tip.x - prev.x));
      ctx.fillStyle = '#fb7185';
      ctx.beginPath();
      ctx.ellipse(9, 0, 14, 6, 0, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = '#fde047';
      ctx.beginPath();
      ctx.ellipse(11, -3, 10, 3.5, -0.25, 0, Math.PI * 2);
      ctx.fill();
      ctx.restore();
    }

    // Hạt tim & lấp lánh
    for (const p of fxParts) {
      ctx.save();
      ctx.globalAlpha = clamp(p.life, 0, 1);
      ctx.fillStyle = p.color;
      if (p.kind === 'heart') drawHeart(ctx, p.x, p.y, p.size);
      else drawSparkle(ctx, p.x, p.y, p.size, p.life * 3);
      ctx.restore();
    }

    // Bong bóng thoại hoặc z z ngủ
    if (ai.mode === 'sleep') {
      ctx.fillStyle = '#8fd0ff';
      ctx.font = '700 12px sans-serif';
      ctx.fillText('z z', ai.x + 22, ai.y - 58 + Math.sin(t * 2) * 3);
    } else if (now < ai.sayUntil && ai.sayText) {
      ctx.save();
      ctx.font = '600 12px sans-serif';
      const w = ctx.measureText(ai.sayText).width + 16;
      const bx = ai.x - w / 2;
      const by = ai.y - 84;
      ctx.fillStyle = '#eef4ff';
      ctx.beginPath();
      ctx.roundRect(bx, by, w, 24, 10);
      ctx.fill();
      ctx.fillStyle = '#0b1230';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(ai.sayText, ai.x, by + 12);
      ctx.restore();
    }
  };

  const stepAndDraw = (ctx, dt, t, W, H, drift, reducedMotion) => {
    const box = getBoxGeom(W, H);
    if (!ai.inited) {
      ai.x = box.cx;
      ai.y = box.rimY + 8;
      ai.inited = true;
    }

    // Pendulum bauble physics
    bauble.vel += (-9.8 * Math.sin(bauble.angle) - bauble.vel * 0.9) * dt;
    bauble.angle += bauble.vel * dt;

    // Blink & blush decay
    ai.blush = Math.max(0, ai.blush - dt * 0.35);
    ai.blinkTimer -= dt;
    if (ai.blinkTimer <= 0) {
      ai.blinkProg += dt * 7;
      if (ai.blinkProg >= 1) {
        ai.blinkProg = 0;
        ai.blinkTimer = rnd(2.2, 4.8);
      }
    }

    // Update pointer look vector
    if (pointerX > 0) {
      const dx = pointerX - ai.x;
      const dy = pointerY - (ai.y - 34);
      const dist = Math.hypot(dx, dy) || 1;
      ai.lookX = lerp(ai.lookX, clamp(dx / 120, -1, 1), Math.min(1, dt * 8));
      ai.lookY = lerp(ai.lookY, clamp(dy / 120, -1, 1), Math.min(1, dt * 8));
      if (dist < 220 && ai.plat === 'box') {
        ai.dir = dx >= 0 ? 1 : -1;
      }
    }

    // Feather Verlet update
    if (toyMode === 'feather' && pointerX > 0) {
      feather[0].x = pointerX;
      feather[0].y = pointerY;
      for (let i = 1; i < FEATHER_N; i += 1) {
        const n = feather[i];
        const vx = (n.x - n.ox) * 0.9;
        const vy = (n.y - n.oy) * 0.9 + 0.45;
        n.ox = n.x;
        n.oy = n.y;
        n.x += vx;
        n.y += vy;
      }
      for (let it = 0; it < 3; it += 1) {
        for (let i = 1; i < FEATHER_N; i += 1) {
          const a = feather[i - 1];
          const b = feather[i];
          const dx = b.x - a.x;
          const dy = b.y - a.y;
          const d = Math.hypot(dx, dy) || 1;
          const diff = (d - FEATHER_LEN) / d;
          if (i === 1) {
            b.x -= dx * diff;
            b.y -= dy * diff;
          } else {
            a.x += dx * diff * 0.5;
            a.y += dy * diff * 0.5;
            b.x -= dx * diff * 0.5;
            b.y -= dy * diff * 0.5;
          }
        }
      }
    }

    // Particles update
    for (let i = fxParts.length - 1; i >= 0; i -= 1) {
      const p = fxParts[i];
      p.life -= dt * 1.1;
      if (p.life <= 0) {
        fxParts.splice(i, 1);
        continue;
      }
      p.x += p.vx * dt;
      p.y += p.vy * dt;
    }

    // Kitten AI & Act 1 Intro sequence
    const now = performance.now();
    ai.swatCooldown = Math.max(0, ai.swatCooldown - dt);
    ai.sqX = lerp(ai.sqX || 1, 1, Math.min(1, dt * 10));
    ai.sqY = lerp(ai.sqY || 1, 1, Math.min(1, dt * 10));

    if (ai.act === 'intro') {
      ai.introTime += dt;
      const it = ai.introTime;
      const fire = (id, time, fn) => {
        if (it >= time && it < time + 0.3 && !ai.introFired.has(id)) {
          ai.introFired.add(id);
          fn();
        }
      };

      // 0..1.6s: Hộp rung lắc -> bung nắp
      if (it < 1.6) {
        const w1 = Math.exp(-Math.pow((it - 0.45) / 0.14, 2));
        const w2 = Math.exp(-Math.pow((it - 1.0) / 0.16, 2));
        ai.boxWobble = Math.sin(it * 28) * (w1 * 0.06 + w2 * 0.085);
        const sq = w1 * 0.06 + w2 * 0.1;
        ai.boxSqX = 1 + sq;
        ai.boxSqY = 1 - sq;
        ai.flapOpen = it > 1.15 ? clamp((it - 1.15) / 0.4, 0, 1.05) : 0;
        ai.bowLoose = it > 1.15 ? clamp((it - 1.15) / 0.55, 0, 1) : 0;
        ai.kittenVisible = false;
        ai.y = box.rimY + 46;
      } else {
        ai.boxWobble = 0;
        ai.boxSqX = 1;
        ai.boxSqY = 1;
        ai.flapOpen = 1.05;
        ai.bowLoose = 1;
        ai.kittenVisible = true;
      }

      // 1.6..3.2s: Bật lên khỏi hộp
      if (it >= 1.6 && it < 3.2) {
        const p = clamp((it - 1.6) / 0.45, 0, 1);
        const rise = 1 - Math.pow(1 - p, 3);
        ai.y = lerp(box.rimY + 46, box.rimY + 8, rise);
        ai.introExpr = 'normal';
        fire('pop', 1.6, () => spawnBurst(box.cx, box.rimY, 'sparkle'));
      }
      // 3.2..5.4s: Ngước nhìn & vồ quả châu đỏ
      if (it >= 3.2 && it < 5.4) {
        ai.y = box.rimY + 8 + Math.sin(it * 3.5) * 1.5;
        ai.lookX = 0.45;
        ai.lookY = -0.65;
        fire('bat', 4.1, () => {
          bauble.vel += 3.6;
          ai.y = box.rimY - 6;
          ai.introExpr = 'happy';
          spawnBurst(box.cx + 26, box.rimY - 36, 'heart');
        });
      }
      // 5.4..6.6s: Thụp xuống hộp đổi mũ
      if (it >= 5.4 && it < 6.6) {
        const down = clamp((it - 5.4) / 0.35, 0, 1);
        ai.y = lerp(box.rimY + 8, box.rimY + 38, down);
        ai.introExpr = 'normal';
        ai.hasHat = false;
      }
      // 6.6..9.0s: Bật lên đội mũ Noel & hiện Merry Christmas
      if (it >= 6.6 && it < 9.0) {
        ai.hasHat = true;
        const p = clamp((it - 6.6) / 0.4, 0, 1);
        ai.y = lerp(box.rimY + 38, box.rimY + 8, 1 - Math.pow(1 - p, 3));
        ai.introExpr = 'happy';
        ai.blush = 0.7;
        ai.merryAlpha = clamp((it - 7.1) / 0.8, 0, 1);
        fire('hatPop', 6.65, () => {
          spawnBurst(box.cx, box.rimY - 24, 'heart');
          talk('Merry Christmas!', 2200);
        });
      }
      // >= 9.0s: Chuyển sang Playtime tự do di chuyển!
      if (it >= 9.0) {
        ai.act = 'playtime';
        ai.merryAlpha = 0;
        ai.introExpr = 'normal';
        ai.until = now + 700;
      }
      ai.x = box.cx;
      ai.groundY = box.rimY + 8;
      ai.depth = 1;
    } else if (ai.forceHopOut && ai.plat === 'box' && ai.mode !== 'jump') {
      ai.forceHopOut = false;
      const targetX = pointerX > 0 ? clamp(pointerX, W - 280, W - 165) : W - 210;
      startJumpTo('ground', targetX, W, H, drift);
    }

    if (ai.act === 'intro') {
      // Đang chạy hoạt cảnh mở đầu
    } else if (ai.mode === 'jump' && ai.jump) {
      ai.jump.t += dt;
      const k = Math.min(1, ai.jump.t / ai.jump.d);
      const baseY = lerp(ai.jump.sy, ai.jump.ey, k);
      ai.x = lerp(ai.jump.sx, ai.jump.ex, k);
      ai.y = baseY - Math.sin(k * Math.PI) * 54;
      ai.groundY = baseY;
      ai.depth = lerp(ai.jump.sDepth, ai.jump.eDepth, k);
      ai.sqX = 0.92;
      ai.sqY = 1.09;
      if (k >= 1) {
        ai.plat = ai.jump.plat;
        ai.depth = ai.jump.eDepth;
        ai.groundY = ai.jump.ey;
        ai.sqX = 1.15;
        ai.sqY = 0.85;
        ai.jump = null;
        if ((toyMode === 'laser' || toyMode === 'feather') && ai.plat !== 'box') {
          ai.mode = 'chase';
          ai.until = now + 800;
        } else {
          ai.mode = ai.plat === 'box' ? 'inBox' : 'sit';
          ai.until = now + rnd(1500, 3000);
        }
      }
    } else {
      const s = getSurface(ai.plat, W, H, drift);
      if (!s.ok) ai.plat = 'ground';
      const activeS = getSurface(ai.plat, W, H, drift);
      ai.y = lerp(ai.y, activeS.y, Math.min(1, dt * 10));
      ai.groundY = activeS.y;
      ai.depth = lerp(ai.depth || 1, activeS.depth || 1, Math.min(1, dt * 8));

      if (ai.mode === 'chase') {
        const targetPt = toyMode === 'feather' ? feather[FEATHER_N - 1] : { x: pointerX, y: pointerY };
        const txClamped = pointerX > 0 ? clamp(targetPt.x, activeS.x1, activeS.x2) : ai.x;
        const dx = txClamped - ai.x;
        const dist2d = pointerX > 0 ? Math.hypot(targetPt.x - ai.x, targetPt.y - (ai.y - 24)) : 999;

        if (Math.abs(dx) > 8) {
          ai.dir = dx > 0 ? 1 : -1;
          ai.walkPhase += dt * 16;
          const speed = toyMode === 'laser' ? 195 : 135;
          ai.x += ai.dir * speed * dt;
        }
        // Vồ / nhảy lên nếu laser hoặc lông vũ ở gần hoặc trên cao!
        if (dist2d < 56 && ai.swatCooldown <= 0) {
          ai.swatCooldown = 1.1;
          ai.happyUntil = now + 700;
          spawnBurst(targetPt.x, targetPt.y, 'sparkle');
          if (Math.random() < 0.35) talk(toyMode === 'laser' ? 'Bắt được rồi!' : 'Meo~!', 1100);
        } else if (pointerX > 0 && targetPt.y < ai.y - 90 && ai.swatCooldown <= 0 && Math.abs(dx) < 120) {
          // Nhảy lên quầy bếp hoặc card gần con trỏ để đuổi theo
          const counterS = getSurface('counter', W, H, drift);
          if (counterS.ok && targetPt.x >= counterS.x1 && targetPt.x <= counterS.x2 && Math.abs(targetPt.y - counterS.y) < 90 && ai.plat !== 'counter') {
            ai.swatCooldown = 1.4;
            startJumpTo('counter', targetPt.x, W, H, drift);
          } else {
            const highPerch = [...document.querySelectorAll('.panel, .manga-card, .queue-item')].find((el) => {
              const r = el.getBoundingClientRect();
              return r.width > 90 && pointerX >= r.left && pointerX <= r.right && Math.abs(r.top - targetPt.y) < 150;
            });
            if (highPerch) {
              ai.swatCooldown = 1.6;
              startJumpTo(highPerch, pointerX, W, H, drift);
            }
          }
        }
        if (toyMode !== 'laser' && toyMode !== 'feather') {
          ai.mode = 'sit';
          ai.until = now + 1500;
        }
      } else if (ai.mode === 'walk') {
        const d = ai.tx - ai.x;
        ai.walkPhase += dt * 12;
        if (Math.abs(d) < 4) {
          ai.mode = 'sit';
          ai.until = now + rnd(1200, 2200);
        } else {
          ai.dir = d > 0 ? 1 : -1;
          ai.x += ai.dir * 86 * dt;
        }
      }
      ai.x = clamp(ai.x, activeS.x1, activeS.x2);
      if (now > ai.until && ai.mode !== 'chase') think(W, H, drift);
    }

    // Draw back scene -> kitten -> front kraft box (only if inside box, draw front over lower body!) -> toys
    drawSceneBack(ctx, W, H, t);
    if (ai.plat === 'box') {
      drawKittenSprite(ctx, t);
      drawBoxFront(ctx, W, H);
    } else {
      drawBoxFront(ctx, W, H);
      drawKittenSprite(ctx, t);
    }
    drawToysAndBubble(ctx, t);
  };

  return {
    updatePointer,
    handleClick,
    cheer,
    stepAndDraw,
  };
}
