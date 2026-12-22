// The page does the app's job: a two-drive board, a move you can interrupt, the app tour and a download check.
const $ = (s, r = document) => r.querySelector(s), $$ = (s, r = document) => [...r.querySelectorAll(s)];
const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
const sleep = ms => new Promise(r => setTimeout(r, calm ? Math.min(ms, 60) : ms));
const icon = n => `<svg class="i" aria-hidden="true"><use href="#i-${n}"/></svg>`;

// ---------- themes, the same six as the app ----------
const root = document.documentElement, shot = id => `app/${id}${root.dataset.mode === 'light' ? '-light' : ''}.webp`;
{
  const picks = $$('.swatches button'), show = () => {
    picks.forEach(b => b.setAttribute('aria-pressed', b.dataset.pick === (root.dataset.colors || 'Teal')));
    const img = $('#shot img'), id = $('.tour__nav [aria-selected=true]').id.slice(2); if (!img.src.endsWith(shot(id))) img.src = shot(id);
  };
  const keep = () => { try { localStorage.charon = JSON.stringify({ mode: root.dataset.mode, colors: root.dataset.colors }); } catch { } show(); };
  picks.forEach(b => b.onclick = () => { root.dataset.colors = b.dataset.pick; keep(); });
  $('.mode').onclick = () => { root.dataset.mode = root.dataset.mode === 'light' ? 'dark' : 'light'; keep(); };
  show();
}

// ---------- the board ----------
{
  const board = $('#board'), wires = $('.wires', board), job = $('.job', board), say = t => $('.job__text', board).textContent = t;
  const items = [
    { name: 'Starfall Online', gb: 142, on: 'C' }, { name: 'Render Studio', gb: 64, on: 'C' }, { name: 'Photo Lab', gb: 38, on: 'C' },
    { name: 'Beat Machine', gb: 27, on: 'C' }, { name: 'City Architect', gb: 22, on: 'C' },
    { name: 'Your files', gb: 96, on: 'C', fixed: true }, { name: 'Windows', gb: 48, on: 'C', fixed: true }, { name: 'Photos', gb: 210, on: 'E', fixed: true },
  ];
  const drives = { C: { total: 465, el: $('#drive-c') }, E: { total: 931, el: $('#drive-e') } };
  let busy = false, touched = false;

  // Squarified treemap: rows of blocks kept as close to square as they go.
  function treemap(vals, x, y, w, h) {
    const out = [], sum = vals.reduce((a, b) => a + b, 0), k = w * h / sum;
    let rest = vals.map(v => v * k);
    while (rest.length) {
      const side = Math.min(w, h), worst = r => { const s = r.reduce((a, b) => a + b, 0); return Math.max(side * side * Math.max(...r) / (s * s), s * s / (side * side * Math.min(...r))); };
      let n = 1; while (n < rest.length && worst(rest.slice(0, n + 1)) <= worst(rest.slice(0, n))) n++;
      const row = rest.splice(0, n), t = row.reduce((a, b) => a + b, 0) / side; let o = 0;
      for (const a of row) { const l = a / t; out.push(w <= h ? [x + o, y, l, t] : [x, y + o, t, l]); o += l; }
      if (w <= h) { y += t; h -= t; } else { x += t; w -= t; }
    }
    return out;
  }

  function make(it, i) {
    const b = document.createElement(it.fixed || it.free ? 'div' : 'button');
    b.className = 'block' + (it.fixed ? ' block--fixed' : it.free ? ' block--free' : '');
    b.style.setProperty('--c', `var(--b${i % 5})`);
    b.innerHTML = `<span>${it.fixed ? icon('lock') : ''}<b>${it.name}</b><small></small></span>`;
    if (!it.fixed && !it.free) { b.type = 'button'; grab(b, it); }
    return b;
  }
  const free = { C: { name: 'Free', free: true }, E: { name: 'Free', free: true } };
  items.forEach((it, i) => it.el = make(it, i));
  for (const d in drives) free[d].el = make(free[d]);

  function layout() {
    for (const d in drives) {
      const { total, el } = drives[d], here = items.filter(i => i.on === d), used = here.reduce((a, i) => a + i.gb, 0), f = free[d];
      f.gb = total - used;
      const all = [...here, f].sort((a, b) => (a.free - b.free) || b.gb - a.gb), map = $('.map', el);
      all.sort((a, b) => a.free ? 1 : b.free ? -1 : b.gb - a.gb);
      treemap(all.map(i => i.gb), 0, 0, 100, 100 * map.clientHeight / map.clientWidth).forEach((r, i) => {
        const b = all[i].el, k = 100 * map.clientWidth / map.clientHeight / 100;
        if (b.parentNode !== map) map.append(b);
        Object.assign(b.style, { left: r[0] + '%', top: r[1] * k + '%', width: r[2] + '%', height: r[3] * k + '%' });
        const pw = r[2] / 100 * map.clientWidth, ph = r[3] / 100 * map.clientWidth;
        $('b', b).style.visibility = pw > 40 && ph > 26 ? '' : 'hidden';
        $('small', b).textContent = pw > 52 && ph > 46 ? all[i].gb + ' GB' : '';
        if (!all[i].fixed && !all[i].free) b.setAttribute('aria-label', `${all[i].name}, ${all[i].gb} GB. Move to ${d === 'C' ? 'E' : 'C'}`);
      });
      $('.meter i', el).style.setProperty('--v', used / total);
      $('.drive__free', el).textContent = `${f.gb} GB free of ${total}`;
    }
    const box = $('.links', board), moved = items.filter(i => i.on === 'E' && !i.fixed);
    for (const it of items) if (it.link && !moved.includes(it)) { it.link.remove(); it.link = null; }
    for (const it of moved) if (!it.link) {
      it.link = document.createElement('button'); it.link.type = 'button'; it.link.className = 'link';
      it.link.innerHTML = icon('arrow-right') + it.name; it.link.setAttribute('aria-label', `Open ${it.name} from C`);
      it.link.onclick = () => open(it); box.append(it.link);
    }
  }

  // The junction, drawn: from the link on C: to wherever the files are now.
  const rel = el => { const a = el.getBoundingClientRect(), b = board.getBoundingClientRect(); return { x: a.left - b.left, y: a.top - b.top, w: a.width, h: a.height }; };
  function wire() {
    wires.innerHTML = '';
    for (const it of items) if (it.link) {
      const a = rel(it.link), b = rel(it.el), x1 = a.x + a.w, y1 = a.y + a.h / 2, x2 = b.x + 1, y2 = b.y + b.h / 2, m = Math.max(40, (x2 - x1) / 2);
      wires.insertAdjacentHTML('beforeend', `<path d="M${x1} ${y1} C${x1 + m} ${y1} ${x2 - m} ${y2} ${x2} ${y2}"/><rect x="${x1 - 3.5}" y="${y1 - 3.5}" width="7" height="7"/><rect x="${x2 - 3.5}" y="${y2 - 3.5}" width="7" height="7"/>`);
      it.wire = wires.querySelectorAll('path')[wires.querySelectorAll('path').length - 1];
    }
  }

  async function open(it) {
    if (busy) return; busy = touched = true; say(`Opening ${it.name} from C:…`);
    const p = it.wire, len = p.getTotalLength(), dot = document.createElementNS('http://www.w3.org/2000/svg', 'circle'); dot.setAttribute('r', 5); wires.append(dot);
    await run(650, k => { const q = p.getPointAtLength(len * k); dot.setAttribute('cx', q.x); dot.setAttribute('cy', q.y); });
    dot.remove(); it.el.classList.remove('flash'); void it.el.offsetWidth; it.el.classList.add('flash');
    say(`${it.name} opened from its old place, running from E:.`); busy = false;
  }
  const run = (ms, f) => new Promise(done => { if (calm) { f(1); return done(); } const t0 = performance.now(); (function tick(t) { const k = Math.min(1, Math.max(0, (t - t0) / ms)); f(k); k < 1 ? requestAnimationFrame(tick) : done(); })(t0); });

  async function move(it, from) {
    if (busy) return; busy = true;
    const to = it.on === 'C' ? 'E' : 'C', a = from || rel(it.el);
    const ghost = it.el.cloneNode(true); ghost.className = 'block fly'; ghost.setAttribute('aria-hidden', 'true'); ghost.tabIndex = -1;
    it.el.classList.add('gone'); wires.innerHTML = ''; job.classList.add('on');
    const bar = $('.meter i', job), target = drives[to].el, m = rel($('.map', target));
    Object.assign(ghost.style, { left: a.x + 'px', top: a.y + 'px', width: a.w + 'px', height: a.h + 'px' }); board.append(ghost);
    const refocus = document.activeElement === it.el;
    // Land where the new layout puts it.
    it.on = to; layout();
    it.el.style.transition = 'none'; const st = it.el.style, mw = $('.map', target);
    const b = { x: m.x + parseFloat(st.left) / 100 * mw.clientWidth, y: m.y + parseFloat(st.top) / 100 * mw.clientHeight, w: parseFloat(st.width) / 100 * mw.clientWidth, h: parseFloat(st.height) / 100 * mw.clientHeight };
    await run(1500, k => {
      const e = k < .5 ? 4 * k ** 3 : 1 - (-2 * k + 2) ** 3 / 2, L = (p, q) => p + (q - p) * e;
      Object.assign(ghost.style, { left: L(a.x, b.x) + 'px', top: L(a.y, b.y) - Math.sin(Math.PI * e) * 24 + 'px', width: L(a.w, b.w) + 'px', height: L(a.h, b.h) + 'px' });
      bar.style.setProperty('--v', k);
      say(k < .6 ? `Copying ${it.name}: ${Math.round(it.gb * k / .6)} of ${it.gb} GB` : k < 1 ? 'Comparing the copy, byte for byte…' : '');
    });
    ghost.remove(); it.el.classList.remove('gone'); void it.el.offsetWidth; it.el.style.transition = ''; if (refocus) it.el.focus({ preventScroll: true });
    job.classList.remove('on'); bar.style.setProperty('--v', 0);
    say(to === 'E' ? `Freed ${it.gb} GB on C:. Press the ${it.name} link to open it from its old place.` : `${it.name} is back on C:, as if it never left.`);
    wire(); busy = false;
  }

  // Click, Enter, or drag across.
  function grab(b, it) {
    let start = null, ghost = null;
    b.addEventListener('pointerdown', e => { if (!busy && e.button === 0) { start = { x: e.clientX, y: e.clientY, r: rel(b) }; b.setPointerCapture(e.pointerId); } });
    b.addEventListener('pointermove', e => {
      if (!start) return; const dx = e.clientX - start.x, dy = e.clientY - start.y;
      if (!ghost && Math.hypot(dx, dy) > 6) { touched = true; ghost = b.cloneNode(true); ghost.className = 'block fly'; Object.assign(ghost.style, { width: start.r.w + 'px', height: start.r.h + 'px' }); board.append(ghost); b.style.opacity = .35; }
      if (ghost) { ghost.style.left = start.r.x + dx + 'px'; ghost.style.top = start.r.y + dy + 'px'; for (const d in drives) drives[d].el.classList.toggle('drop-here', d !== it.on && over(d, e)); }
    });
    const over = (d, e) => { const r = drives[d].el.getBoundingClientRect(); return e.clientX > r.left && e.clientX < r.right && e.clientY > r.top && e.clientY < r.bottom; };
    const end = e => {
      if (ghost) { const at = rel(ghost); ghost.remove(); b.style.opacity = ''; for (const d in drives) drives[d].el.classList.remove('drop-here'); b.dataset.dragged = 1; setTimeout(() => delete b.dataset.dragged); if (e.type === 'pointerup' && over(it.on === 'C' ? 'E' : 'C', e)) move(it, at); }
      start = ghost = null;
    };
    b.addEventListener('pointerup', end); b.addEventListener('pointercancel', end);
    b.addEventListener('click', () => { if (!b.dataset.dragged) { touched = true; move(it); } });
  }

  layout(); let w = innerWidth;
  addEventListener('resize', () => { if (innerWidth !== w) { w = innerWidth; layout(); setTimeout(() => busy || wire(), calm ? 0 : 720); } });
  document.fonts?.ready.then(() => busy || wire());
  if (!calm) setTimeout(() => { if (!touched && !busy) move(items[0]); }, 1400); // one move by itself, so the idea lands without a click
}

// ---------- a move, one file at a time ----------
{
  const N = 48, bench = $('#bench'), c = $('#cells-c'), e = $('#cells-e'), runB = $('#run'), cutB = $('#cut'), say = t => $('.bench__say').textContent = t;
  c.innerHTML = e.innerHTML = '<i></i>'.repeat(N); const C = [...c.children], E = [...e.children];
  const step = s => $$('.steps li').forEach(l => l.classList.toggle('on', l.dataset.s === s));
  let cut = false, phase = '';
  const reset = () => { C.forEach(i => i.className = 'has'); E.forEach(i => i.className = ''); c.classList.remove('linked', 'empty'); };
  const tick = async ms => { await sleep(ms); if (cut) throw 'cut'; };
  async function finish() { step('delete'); for (const i of C) { i.className = ''; await sleep(14); } c.classList.add('empty'); }
  async function go() {
    reset(); cut = false; runB.disabled = true; cutB.disabled = false;
    try {
      phase = 'copy'; step(phase); say('Copying. The original is only being read.');
      for (let i = 0; i < N; i++) { E[i].className = 'now'; await tick(50); E[i].className = 'has'; }
      phase = 'compare'; step(phase); say('Comparing. One different byte and the move is called off.');
      for (let i = 0; i < N; i++) { C[i].className = E[i].className = 'same'; await tick(40); }
      phase = 'link'; step(phase); c.classList.add('linked'); say('Linking. The old path now leads to E:.'); await tick(1300);
      phase = 'delete'; say('Deleting the original. Its proven copy is already in use.'); step(phase);
      for (const i of C) { i.className = ''; await tick(30); } c.classList.add('empty');
      say('Done. Photo Lab lives on E: and still opens from C:.');
    } catch {
      cutB.disabled = true; bench.classList.add('dark'); say('No power.'); await sleep(1200); bench.classList.remove('dark');
      say('Charon starts again and finds the unfinished move…'); await sleep(1100);
      if (phase === 'copy' || phase === 'compare') {
        c.classList.remove('linked'); C.forEach(i => i.className = 'has'); for (const i of E) if (i.className) { i.className = ''; await sleep(16); }
        say('The half-made copy is cleared away. Photo Lab never left C:, and every file is there.');
      } else { await finish(); say('The copy was already proven, so Charon finishes the job. Photo Lab runs from E:.'); }
    }
    step(''); cutB.disabled = true; runB.disabled = false; runB.textContent = 'Run it again';
  }
  reset(); runB.onclick = go; cutB.onclick = () => { cut = true; };
}

// ---------- the tour ----------
{
  const tabs = $$('.tour__nav [role=tab]'), fig = $('#shot'), img = $('img', fig);
  const pick = (t, focus) => {
    tabs.forEach(b => { b.setAttribute('aria-selected', b === t); b.tabIndex = b === t ? 0 : -1; });
    img.src = shot(t.id.slice(2)); img.alt = `Charon's ${t.textContent} page`; $('figcaption', fig).textContent = t.dataset.cap; fig.setAttribute('aria-labelledby', t.id); if (focus) t.focus();
  };
  tabs.forEach((t, i) => {
    t.onclick = () => pick(t); t.onpointerenter = () => { new Image().src = shot(t.id.slice(2)); };
    t.onkeydown = e => { const d = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[e.key]; if (d) { e.preventDefault(); pick(tabs[(i + d + tabs.length) % tabs.length], true); } };
  });
}

// ---------- check a download ----------
{
  const drop = $('#drop'), file = $('#file'), say = h => $('.drop__say', drop).innerHTML = h, code = $('.drop__hash', drop);
  const latest = fetch('https://api.github.com/repos/lleoparden/charon/releases/latest').then(r => r.ok ? r.json() : Promise.reject()).then(d => ({ tag: d.tag_name, shas: d.assets.map(a => a.digest?.replace('sha256:', '')).filter(Boolean) }));
  latest.then(l => $('#ver').textContent = ' ' + l.tag.replace(/^v/, ''), () => {});
  async function check(f) {
    if (!f) return; drop.classList.remove('good', 'bad'); code.textContent = '';
    if (f.size > 1 << 30) { say('That file is over 1 GB. The app itself has no limit.'); return; }
    say('Reading the file…');
    const sha = [...new Uint8Array(await crypto.subtle.digest('SHA-256', await f.arrayBuffer()))].map(b => b.toString(16).padStart(2, '0')).join('');
    code.textContent = sha;
    const l = await latest.catch(() => null);
    if (!l?.shas.length) return say("GitHub didn't answer. Compare this SHA-256 with the release page yourself:");
    const ok = l.shas.includes(sha); drop.classList.add(ok ? 'good' : 'bad');
    say(ok ? `It matches Charon ${l.tag.replace(/^v/, '')}. This is the real file.` : `This isn't Charon ${l.tag.replace(/^v/, '')}. An older version won't match either.`);
  }
  file.onchange = () => check(file.files[0]);
  for (const t of ['dragenter', 'dragover']) drop.addEventListener(t, e => { e.preventDefault(); drop.classList.add('over'); });
  for (const t of ['dragleave', 'drop']) drop.addEventListener(t, e => { e.preventDefault(); drop.classList.remove('over'); });
  drop.addEventListener('drop', e => check(e.dataTransfer.files[0]));
}
