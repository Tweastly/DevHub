// DevHub panel behaviour. Everything degrades to plain links and forms without JS.
(() => {
  const $ = (s, r = document) => r.querySelector(s);
  const $$ = (s, r = document) => [...r.querySelectorAll(s)];

  // ---------- Theme: system by default, forced light/dark remembered in a cookie ----------
  function applyTheme(t) {
    if (t) document.documentElement.dataset.theme = t; else delete document.documentElement.dataset.theme;
  }
  document.addEventListener('click', e => {
    const b = e.target.closest('[data-theme-toggle]');
    if (!b) return;
    const dark = document.documentElement.dataset.theme
      ? document.documentElement.dataset.theme === 'dark'
      : matchMedia('(prefers-color-scheme: dark)').matches;
    const next = dark ? 'light' : 'dark';
    document.cookie = `theme=${next}; Path=/; Max-Age=31536000; SameSite=Lax`;
    applyTheme(next);
  });

  // ---------- Copy buttons ----------
  document.addEventListener('click', async e => {
    const b = e.target.closest('[data-copy]');
    if (!b) return;
    e.preventDefault();
    try { await navigator.clipboard.writeText(b.dataset.copy); } catch { return; }
    const label = b.querySelector('.lbl') || b;
    const old = label.textContent;
    label.textContent = 'Copié';
    setTimeout(() => { label.textContent = old; }, 1400);
  });

  // ---------- "/" focuses the project search ----------
  document.addEventListener('keydown', e => {
    if (e.key !== '/' || /INPUT|TEXTAREA|SELECT/.test(document.activeElement.tagName)) return;
    const s = $('.search input');
    if (s) { e.preventDefault(); s.focus(); }
  });

  // ---------- Selects that submit their form on change ----------
  document.addEventListener('change', e => {
    if (e.target.matches('[data-autosubmit]')) e.target.form.requestSubmit();
  });

  // ---------- Forms in a window: a button names the <dialog class="fdlg"> it opens ----------
  // Annuler ([data-close]), Échap or a click outside closes it. Sent, the form's answer
  // replaces the page (below), window included.
  let pressed = null;
  document.addEventListener('mousedown', e => { pressed = e.target; });
  document.addEventListener('click', e => {
    const o = e.target.closest('[data-dialog]');
    if (o) {
      const d = document.getElementById(o.dataset.dialog);
      if (d && !d.open) { d.showModal(); (d.querySelector('input:not([type=hidden]):not([type=checkbox]), select') || d).focus(); }
      return;
    }
    const c = e.target.closest('.fdlg [data-close]');
    if (c) c.closest('dialog').close();
    // Outside: the press and the release both on the backdrop (not a selection dragged out).
    else if (e.target.matches('dialog.fdlg') && pressed === e.target) e.target.close();
  });

  // A field named "action", "method" or "target" shadows the form's property (form.action
  // is then that element, e.g. the bulk bar's buttons): always read the attributes.
  const fAttr = (f, k) => f.getAttribute(k) || '';
  const fAction = f => new URL(fAttr(f, 'action') || location.href, location.href).href;
  const fMethod = f => (fAttr(f, 'method') || 'get').toLowerCase();

  // ---------- Client-side navigation with skeleton + view transitions ----------
  const SK = '<div class="sk-line h"></div><div class="sk-line" style="width:55%"></div>' +
    '<div class="grid3" style="margin-top:26px">' + '<div class="card card-b"><div class="sk-line h"></div><div class="sk-line"></div><div class="sk-line" style="width:60%"></div></div>'.repeat(3) + '</div>' +
    '<div class="card card-b" style="margin-top:18px"><div class="sk-line"></div><div class="sk-line"></div><div class="sk-line"></div><div class="sk-line" style="width:80%"></div></div>';
  const skip = a => {
    const u = new URL(a.href, location.href);
    return u.origin !== location.origin || a.target || a.hasAttribute('download') ||
      a.getAttribute('href').startsWith('#') || 'reload' in a.dataset ||
      /\/download$|\.csv$|^\/login|^\/assets\/|^\/lang\//.test(u.pathname);
  };
  let ctrl;
  // Inline scripts inserted via the DOM don't run: recreate them in order (an external
  // one is waited for, the next may use it), block-scoped so top-level consts don't
  // clash when a page is visited twice.
  async function runScripts(root) {
    for (const o of $$('script', root)) {
      const s = document.createElement('script');
      [...o.attributes].forEach(a => s.setAttribute(a.name, a.value));
      if (o.src) {
        const done = new Promise(r => { s.onload = s.onerror = r; });
        o.replaceWith(s);
        await done;
      } else {
        s.textContent = '{' + o.textContent + '\n}';
        o.replaceWith(s);
      }
    }
  }
  // Within a project, going from one tab to another only swaps what is under its header.
  // A project's tabs swap only their body: /projects/<name>/… or /stacks/<name>/… ("stacks/<name>").
  const projectOf = path => { const m = path.match(/^\/(projects|stacks)\/([^/?#]+)/); return m ? (m[1] === 'stacks' ? 'stacks/' : '') + m[2] : undefined; };
  // Icons are symbols of the page's sprite (web::icon_c): a page put in place of another
  // brings the ones it uses.
  function adoptIcons(doc) {
    let mine = $('body > svg.icons');
    $$('svg.icons symbol', doc).forEach(s => {
      if (document.getElementById(s.id)) return;
      if (!mine) { mine = document.importNode($('svg.icons', doc), false); document.body.prepend(mine); }
      mine.append(document.importNode(s, true));
    });
    // The icons a container can wear (web::ctxmenu::icon_grid), for the menus of this page.
    const grid = $('template#icon-grid', doc);
    if (grid && !$('template#icon-grid')) document.body.append(document.importNode(grid, true));
  }
  async function go(url, push) {
    ctrl?.abort();
    ctrl = new AbortController();
    // The address changes right away: a reload while the page loads opens the new one.
    if (push) history.pushState({}, '', url);
    const mine = ctrl;
    const here = $('.ptint[data-project]'), dest = new URL(url, location.href);
    const partial = here && $('#pbody') && projectOf(dest.pathname) === here.dataset.project && !['new', 'bulk', 'stacks/new'].includes(here.dataset.project);
    const area = partial ? $('#pbody') : $('.content');
    const t = setTimeout(() => { if (area) { area.innerHTML = SK; if (!partial) scrollTo(0, 0); } }, 120);
    let res;
    try { res = await fetch(url, { signal: ctrl.signal }); }
    // DevHub doesn't answer (restarting): the waiting page, then this page once it is back.
    catch (e) { if (e.name !== 'AbortError') { if (waiting) return; health().then(h => { if (h) location.href = url; else waitBack('lost', () => { location.href = url; }); }); } return; }
    clearTimeout(t);
    if (!res.ok || !(res.headers.get('content-type') || '').includes('text/html')) { location.href = url; return; }
    const doc = new DOMParser().parseFromString(await res.text(), 'text/html');
    const app = $('.app', doc);
    if (!app || $('meta[http-equiv=refresh]', doc)) { location.href = res.url; return; }
    if (ctrl !== mine) return;
    adoptIcons(doc);
    // Where the server redirected to, keeping the #fragment of the link.
    const final = new URL(res.url), hash = dest.hash;
    final.hash = hash;
    const next = $('.ptint[data-project]', doc);
    if (partial && next && next.dataset.project === here.dataset.project && $('#pbody', doc)) {
      document.title = doc.title;
      $('.ptabs').replaceWith($('.ptabs', doc));
      $('.phero-top').replaceWith($('.phero-top', doc));
      const body = $('#pbody', doc);
      $('#pbody').replaceWith(body);
      history.replaceState({}, '', final.href);
      // Keep the header in view: back to it only when the page was scrolled past it.
      const top = $('.phero-wrap').getBoundingClientRect().top + scrollY;
      if (hash && $(hash)) $(hash).scrollIntoView(); else if (scrollY > top) scrollTo(0, top - 80);
      document.dispatchEvent(new Event('devhub:load'));
      runScripts(body);
      return;
    }
    // Between pages: the menu and the top bar stay, only the content (and what the menu
    // and the bars show as current) changes.
    const shell = ['.content', '.rail-in', '.topbar', '.mobile-head', '.bottom-nav'];
    const keep = shell.every(s => !!$(s) === !!$(s, doc));
    const swap = () => {
      document.title = doc.title;
      let root = app;
      if (keep && $('.content')) {
        root = $('.content', doc);
        $('.content').replaceWith(root);
        const rail = $('.rail-in'), nrail = $('.rail-in', doc);
        if (rail && nrail) rail.replaceChildren(...nrail.childNodes);
        // The top bar keeps its search field (and what was typed in it).
        ['.topbar .acts', '.topbar .srv-chip', '.mobile-head', '.bottom-nav'].forEach(s => { if ($(s) && $(s, doc)) $(s).replaceWith($(s, doc)); });
      } else {
        $('.app').replaceWith(app);
      }
      history.replaceState({}, '', final.href);
      if (hash && $(hash)) $(hash).scrollIntoView(); else scrollTo(0, 0);
      document.dispatchEvent(new Event('devhub:load'));
      runScripts(root);
    };
    document.startViewTransition ? document.startViewTransition(swap) : swap();
  }
  document.addEventListener('click', e => {
    const a = e.target.closest('a[href]');
    if (!a || e.defaultPrevented || e.button || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || skip(a)) return;
    e.preventDefault();
    go(a.href, true);
  });
  // GET forms (search, filters) navigate the same way.
  document.addEventListener('submit', e => {
    const f = e.target;
    // Skip forms another handler already took (the app console sends with fetch).
    if (e.defaultPrevented || fMethod(f) !== 'get' || fAttr(f, 'target')) return;
    e.preventDefault();
    const u = new URL(fAction(f));
    u.search = new URLSearchParams(new FormData(f)).toString();
    go(u.href, true);
  });
  addEventListener('popstate', () => go(location.href, false));
  // The update badge's list closes on a click elsewhere or Escape.
  document.addEventListener('click', e => { $$('details.upd-pop[open], details.pmore[open], details.rme-menu[open]').forEach(d => { if (!d.contains(e.target)) d.open = false; }); });
  document.addEventListener('keydown', e => { if (e.key === 'Escape') $$('details.upd-pop[open], details.pmore[open], details.rme-menu[open]').forEach(d => { d.open = false; }); });

  // ---------- The "Assistants IA" button: its animation goes on from page to page ----------
  // The menu is put in place again with each page (or the whole page loads again), which
  // would start its gradient, sheen and halo over. They follow the clock instead: every
  // cl-* animation (app.css) counts from the same moment, a multiple of all their
  // durations (7 s, 4 s and 4.5 s: 252 s), so a new button picks up where the old one was.
  const CL_ROUND = 252000;
  const clStart = () => -(performance.timeOrigin % CL_ROUND);
  const clSync = a => { if (a.animationName?.startsWith('cl-') && a.startTime !== clStart()) a.startTime = clStart(); };
  const claudeClock = () => $$('.ritem.rclaude').forEach(el => el.getAnimations?.({ subtree: true }).forEach(clSync));
  claudeClock();
  document.addEventListener('devhub:load', claudeClock);
  // A button shown later (hidden menu opened, or after its styles changed).
  document.addEventListener('animationstart', e => { if (e.animationName.startsWith('cl-')) claudeClock(); });

  // ---------- Confirmations: DevHub's own dialog instead of the browser's ----------
  // A form (or its submit button) declares it: data-confirm (title), data-confirm-body,
  // data-tone (neutral | warn | danger), data-confirm-ok (button label), and optionally
  // data-confirm-type (a word to type first) or data-prompt / data-prompt-field /
  // data-prompt-value (a value to enter, written into that field of the form).
  const ICONS = {
    neutral: '<path d="M12 11v5M12 8h.01"/><circle cx="12" cy="12" r="9"/>',
    warn: '<path d="M20 11a8 8 0 1 0-2.3 5.7M20 4v7h-7"/>',
    danger: '<path d="M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13"/>',
  };
  function ask(src, form) {
    return new Promise(resolve => {
      const d = src.dataset, tone = d.tone || 'neutral';
      const items = form.id === 'bulk' ? $$('[data-pick]').filter(x => x.checked).map(x => x.value) : (d.confirmItems || '').split(',').map(x => x.trim()).filter(Boolean);
      const dlg = document.createElement('dialog');
      dlg.className = 'cdlg ' + tone;
      dlg.innerHTML = '<form method="dialog"><div class="cdlg-h"><span class="cdlg-ic"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' + ICONS[tone] + '</svg></span>' +
        '<div><h2></h2><p></p></div></div><div class="cdlg-items" hidden></div><label class="cdlg-field" data-f="prompt" hidden><span></span><input autocomplete="off"></label>' +
        '<label class="cdlg-field" data-f="type" hidden><span>Pour confirmer, tape <b></b></span><input autocomplete="off" spellcheck="false"></label>' +
        '<div class="cdlg-ft"><span class="cdlg-esc">Échap pour annuler</span><button type="button" class="btn" value="no">Annuler</button><button class="btn ok" value="ok"></button></div></form>';
      $('h2', dlg).textContent = d.confirm;
      $('p', dlg).textContent = d.confirmBody || '';
      $('p', dlg).hidden = !d.confirmBody;
      if (items.length) { const box = $('.cdlg-items', dlg); box.hidden = false; items.forEach(n => { const c = document.createElement('span'); c.textContent = n; box.append(c); }); }
      const ok = $('.ok', dlg); ok.textContent = d.confirmOk || 'Confirmer';
      const pf = $('[data-f=prompt]', dlg), tf = $('[data-f=type]', dlg);
      if (d.prompt) { pf.hidden = false; $('span', pf).textContent = d.prompt; $('input', pf).value = d.promptValue || ''; }
      if (d.confirmType) {
        tf.hidden = false; $('b', tf).textContent = d.confirmType; $('input', tf).placeholder = d.confirmType;
        const check = () => { ok.disabled = $('input', tf).value.trim() !== d.confirmType; };
        $('input', tf).addEventListener('input', check); check();
      }
      let done = false;
      const finish = v => { if (done) return; done = true; dlg.close(); dlg.remove(); resolve(v); };
      $('[value=no]', dlg).addEventListener('click', () => finish(false));
      dlg.addEventListener('cancel', e => { e.preventDefault(); finish(false); });
      dlg.addEventListener('click', e => { if (e.target === dlg) finish(false); });
      $('form', dlg).addEventListener('submit', e => {
        e.preventDefault();
        if (ok.disabled) return;
        if (d.prompt) {
          const v = $('input', pf).value.trim();
          if (!v || v === (d.promptValue || '')) return finish(false);
          form.elements[d.promptField].value = v;
        }
        finish(true);
      });
      document.body.append(dlg);
      dlg.showModal();
      // Destructive: focus stays on Annuler; otherwise on the field or the main button.
      ($('input:not([hidden])', d.prompt ? pf : d.confirmType ? tf : dlg) || (tone === 'danger' ? $('[value=no]', dlg) : ok)).focus();
      if (d.prompt) $('input', pf).select();
    });
  }
  document.addEventListener('submit', e => {
    const f = e.target, b = e.submitter;
    if (f.dataset.confirmed) { delete f.dataset.confirmed; return; }
    const src = b?.dataset.confirm ? b : f.dataset.confirm ? f : null;
    if (!src || e.defaultPrevented) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    ask(src, f).then(yes => {
      if (!yes) return;
      f.dataset.confirmed = 1;
      f.requestSubmit(b && b.form === f ? b : undefined);
    });
  }, true);

  // ---------- Action buttons (POST forms) without reloading the page ----------
  // The form is sent in the background; the answer (the page the server redirects to)
  // replaces the current one in place, keeping the scroll, and its message shows as a toast.
  // Plain submit stays for uploads, logout and sign-in flows, or with data-reload.
  const native = f => fAttr(f, 'enctype') === 'multipart/form-data' || fAttr(f, 'target') || 'reload' in f.dataset ||
    /^\/(logout|login|auth|oauth|invite)/.test(new URL(fAction(f)).pathname);
  function toast(kind, text) {
    let t = $('#toast');
    if (!t) { t = document.createElement('div'); t.id = 'toast'; t.setAttribute('role', 'status'); document.body.append(t); }
    t.className = 'toast ' + kind;
    t.textContent = text;
    t.hidden = false;
    onTop(t);
    clearTimeout(t._h);
    t._h = setTimeout(() => { t.hidden = true; if (t.matches(':popover-open')) t.hidePopover(); }, kind === 'err' ? 7000 : 3500);
  }
  // Above everything, an open <dialog> included (the top layer): shown again as a popover,
  // it goes on top of what opened before it.
  function onTop(el) {
    if (!el.showPopover) return;
    el.popover = 'manual';
    try { if (el.matches(':popover-open')) el.hidePopover(); el.showPopover(); } catch { /* not in the page */ }
  }
  // A window opened while the message shows goes under it, not over it.
  const showModal = HTMLDialogElement.prototype.showModal;
  HTMLDialogElement.prototype.showModal = function () {
    showModal.call(this);
    const t = $('#toast');
    if (t && !t.hidden) onTop(t);
  };
  document.addEventListener('submit', async e => {
    const f = e.target;
    if (e.defaultPrevented || fMethod(f) !== 'post' || native(f)) return;
    e.preventDefault();
    const btn = e.submitter;
    const body = new URLSearchParams(btn ? new FormData(f, btn) : new FormData(f));
    $$('button', f).forEach(b => { b.disabled = true; });
    btn?.classList.add('busy');
    let res;
    try { res = await fetch(fAction(f), { method: 'POST', body }); }
    catch { $$('button', f).forEach(b => { b.disabled = false; }); btn?.classList.remove('busy'); toast('err', 'Connexion perdue : action non envoyée.'); checkDown(); return; }
    const type = res.headers.get('content-type') || '';
    if (!type.includes('text/html')) { location.href = res.url; return; }
    const doc = new DOMParser().parseFromString(await res.text(), 'text/html');
    const app = $('.app', doc);
    if (!app) { location.href = res.url; return; }
    adoptIcons(doc);
    const target = new URL(res.url), here = new URL(location.href);
    const ok = target.searchParams.get('ok'), err = target.searchParams.get('err') || (res.ok ? null : 'Action refusée (' + res.status + ').');
    // The message is shown once: keep the URL clean so a reload doesn't show it again.
    ['ok', 'err', 'host', 'port'].forEach(k => target.searchParams.delete(k));
    const samePage = target.pathname === here.pathname;
    const y = scrollY;
    document.title = doc.title;
    $('.app').replaceWith(app);
    if (samePage) { history.replaceState({}, '', target.href); scrollTo(0, y); $$('.flash', app).forEach(x => x.remove()); }
    else { history.pushState({}, '', target.href); scrollTo(0, 0); }
    document.dispatchEvent(new Event('devhub:load'));
    runScripts(app);
    if (err) toast('err', err); else if (ok) toast('ok', ok);
  });

  // ---------- Live stats (SSE) for every [data-live] element ----------
  let es = null;
  const pct = (a, b) => (b ? Math.min(100, a / b * 100) : 0) + '%';
  // Same table as web::state_label.
  const LABEL = { running: 'En ligne', exited: 'Arrêté', restarting: 'Redémarre', created: 'Créé', paused: 'En pause', dead: 'En échec', absent: 'Construction', failed: 'Échec', missing: 'Pas de conteneur' };
  // Gauge fill + level: neutral, amber from 80 %, red from 92 % (as web::bar).
  const fill = (el, w) => {
    el.style.width = w;
    const v = parseFloat(w), b = el.parentElement;
    b.classList.toggle('err', v >= 92);
    b.classList.toggle('warn', v >= 80 && v < 92);
  };
  // Update badge: fetched again when the server says it changed (new commit, install).
  let updKey = null;
  function updBadge(u) {
    if (!u) return;
    $$('.rbadge').forEach(b => { b.hidden = !u.n; });
    if (updKey === null) { updKey = u.key; return; }
    if (u.key === updKey) return;
    updKey = u.key;
    fetch('/update/pill').then(r => r.ok ? r.text() : null).then(h => {
      if (h === null) return;
      $$('.upd-slot').forEach(s => { if (!s.querySelector('details[open]')) s.innerHTML = h; });
    }).catch(() => {});
  }
  // « 12.4 Mo », « 0.3 Ko »: never in bytes (usage::size).
  const gsize = b => {
    const [v, u] = b >= 1e9 ? [b / 1e9, 'Go'] : b >= 1e6 ? [b / 1e6, 'Mo'] : [b / 1e3, 'Ko'];
    return (v >= 100 ? v.toFixed(0) : v.toFixed(1)) + ' ' + u;
  };
  function apply(d) {
    updBadge(d._update);
    $$('[data-live]').forEach(el => {
      const k = el.dataset.live, i = k.lastIndexOf(':');
      const s = d[k.slice(0, i)];
      if (!s) return;
      switch (k.slice(i + 1)) {
        case 'state': el.textContent = LABEL[s.state] || s.state; el.className = el.className.replace(/\b(running|exited|absent|created|restarting|paused|dead|unknown|failed|missing)\b/g, '').trim() + ' ' + s.state; break;
        case 'dot': el.className = 'dot ' + s.state; break;
        case 'cpu': el.textContent = k.startsWith('_host') ? Math.round(s.cpu) + ' %' : s.state === 'running' ? s.cpu.toFixed(1) + ' %' : '—'; break;
        // Build step / error of a project without container; once it has one, reload to show it.
        case 'build':
          if (!['absent', 'failed', 'missing'].includes(s.state)) { location.reload(); return; }
          if (s.build) el.textContent = s.build;
          if (s.state === 'failed' && !el.closest('.build-err')) { location.reload(); return; }
          break;
        case 'cpuint': el.textContent = Math.round(s.cpu); break;
        case 'mem': el.textContent = s.mem; break;
        case 'memgb': el.textContent = s.mem_gb.toFixed(1); break;
        case 'memmax': el.textContent = s.mem_max; break;
        case 'disk': el.textContent = Math.round(s.disk); break;
        case 'membar': fill(el, pct(s.mem, s.mem_max)); break;
        case 'cpubar': fill(el, pct(s.cpu, s.cpu_max || 100)); break;
        case 'diskbar': fill(el, pct(s.disk, 100)); break;
        // The Minecraft gate (Ressources), as usage::size writes it.
        case 'gcpu': el.textContent = s.state === 'running' ? s.cpu.toFixed(1) + ' %' : '—'; break;
        case 'gmem': el.textContent = s.gmem == null ? 'comptée avec DevHub' : s.gmem.toFixed(1) + ' Mo'; break;
        case 'down': el.textContent = gsize(s.rx_bps) + '/s'; break;
        case 'up': el.textContent = gsize(s.tx_bps) + '/s'; break;
        case 'rx': el.textContent = gsize(s.rx); break;
        case 'tx': el.textContent = gsize(s.tx); break;
        case 'players': el.textContent = s.players; break;
        case 'joins': el.textContent = s.joins; break;
      }
    });
  }
  function live() {
    if (!$('[data-live]')) { es?.close(); es = null; return; }
    if (es) return;
    es = new EventSource('/live/stats');
    es.addEventListener('stats', e => apply(JSON.parse(e.data)));
  }

  // ---------- DevHub restarting: every open page waits for it ----------
  // DevHub says so a few seconds before it stops (an update, new settings: /live/events):
  // the page shows its waiting page while DevHub still answers, then asks /_health until
  // another DevHub answers and reloads. A connection lost without notice (a version put
  // back, a crash) shows it too, once /_health doesn't answer. Same look as the page Caddy
  // shows when the panel doesn't answer (caddy/restarting.html).
  let wes = null, boot = null, waiting = null;
  const WHY = {
    update: 'Une mise à jour est en cours. La page reprend toute seule dans quelques secondes.',
    settings: 'DevHub applique ses nouveaux réglages. La page reprend toute seule dans quelques secondes.',
    lost: "DevHub ne répond pas pour l'instant. La page reprend toute seule dès qu'il revient.",
  };
  // Which DevHub answers and whether it is about to restart; null when it doesn't answer.
  async function health() {
    try {
      const r = await fetch('/_health', { cache: 'no-store' });
      return r.ok ? { boot: r.headers.get('x-devhub-boot'), restart: r.headers.get('x-devhub-restart') === '1' } : null;
    } catch { return null; }
  }
  function waitBack(why, then) {
    if (waiting) return;
    const w = document.createElement('div');
    w.className = 'restart-wait';
    w.setAttribute('role', 'alert');
    w.innerHTML = '<div class="rw-card"><div class="rw-spin" aria-hidden="true"></div><h2></h2><p></p>' +
      '<div class="bar rw-bar" hidden><i></i></div><small>Nouvel essai automatique</small></div>';
    $('h2', w).textContent = why === 'lost' ? 'Reconnexion à DevHub…' : 'DevHub redémarre…';
    $('p', w).textContent = WHY[why] || WHY.update;
    document.body.append(w);
    document.activeElement?.blur?.();
    let n = 0;
    // On the update page, its progress bar goes on in the waiting page.
    const mirror = setInterval(() => {
      const src = $('#upd .upd-bar > i'), bar = $('.rw-bar', w);
      bar.hidden = !src;
      if (src) $('i', bar).style.width = src.style.width;
    }, 200);
    const done = () => { clearInterval(mirror); w.remove(); waiting = null; };
    waiting = { done };
    const tick = async () => {
      if (waiting?.done !== done) return;
      const h = await health();
      // Another DevHub answers: it is back.
      if (h && (!boot || h.boot !== boot)) { waiting = { done: () => {} }; (then || (() => location.reload()))(); return; }
      // The same one, with no restart coming any more: nothing happened after all.
      if (h && !h.restart) { done(); return; }
      n++;
      $('small', w).textContent = 'Toujours en cours… essai ' + n;
      setTimeout(tick, Math.min(1500 + n * 250, 4000));
    };
    setTimeout(tick, 1500);
  }
  // A failed request: the waiting page if DevHub doesn't answer.
  const checkDown = then => { if (!waiting) health().then(h => { if (!h) waitBack('lost', then); }); };
  function watchRestart() {
    if (wes || !document.body?.dataset.watch || !window.EventSource) return;
    wes = new EventSource(document.body.dataset.watch);
    wes.addEventListener('restart', e => {
      const d = JSON.parse(e.data);
      // Back on a new DevHub (the stream reconnects by itself) while the page waits for it.
      if (waiting && boot && d.boot !== boot) { location.reload(); return; }
      boot = d.boot;
      if (d.restart) waitBack(d.restart);
    });
    wes.addEventListener('error', () => {
      // Signed out: the stream is refused for good.
      if (wes.readyState === EventSource.CLOSED) { wes = null; return; }
      checkDown();
    });
  }

  // ---------- Page widgets, re-initialised after each navigation ----------
  // A tap outside a chart closes its tip.
  document.addEventListener('click', e => { $$('.spark-w').forEach(w => { if (!w.contains(e.target)) w.hideTip?.(); }); });

  function widgets() {
    // Tabs of a page: the open one in view when they scroll (phone).
    $$('.ptabs:not([data-ready])').forEach(n => {
      n.dataset.ready = 1;
      const on = $(':scope > .on', n);
      if (on && n.scrollWidth > n.clientWidth) n.scrollLeft = on.offsetLeft - n.offsetLeft - (n.clientWidth - on.offsetWidth) / 2;
    });
    // "Dossiers gardés" (Paramètres): switches and new rows build the hidden volumes
    // field; the bar shows once something changed.
    $$('[data-kept]:not([data-ready])').forEach(f => {
      f.dataset.ready = 1;
      const field = $('input[name=volumes]', f), list = $('.klist', f), tpl = $('template[data-kept-new]', f);
      const bar = $('[data-kept-bar]', f), count = $('[data-kept-count]', f), err = $('[data-kept-err]', f), input = $('[data-kept-input]', f);
      const initial = field.value;
      const pathOf = r => (r.dataset.path || $('input', r)?.value || '').trim().replace(/\/+$/, '');
      const taken = () => $$('.krow', list).map(r => r.dataset.spec ? r.dataset.spec.split(':').pop() : pathOf(r)).filter(Boolean);
      const update = () => {
        const rows = $$('.krow[data-spec], .krow.new', list);
        field.value = rows.filter(r => r.dataset.on !== '0').map(r => r.dataset.spec || (pathOf(r) && ((r.dataset.vol ? r.dataset.vol + ':' : '') + pathOf(r)))).filter(Boolean).join('\n');
        const off = $$('.krow[data-on="0"]', list).length, added = $$('.krow.new', list).filter(pathOf).length, n = off + added;
        count.textContent = n + ' changement' + (n > 1 ? 's' : '');
        bar.hidden = field.value === initial;
      };
      const say = t => { err.textContent = t; err.hidden = !t; };
      const add = (path, vol) => {
        const r = tpl.content.firstElementChild.cloneNode(true);
        if (vol) {
          r.dataset.vol = vol;
          const i = document.createElement('input');
          i.className = 'mono-input'; i.placeholder = '/chemin/dans/le/conteneur'; i.setAttribute('aria-label', 'Dossier où monter ' + vol);
          i.addEventListener('input', update);
          $('[data-path]', r).replaceWith(i);
          $('[data-sub]', r).textContent = 'Données de « ' + vol.replace(/^devhub-vol-/, '') + ' » · choisis le dossier';
          list.append(r); i.focus();
        } else {
          r.dataset.path = path;
          $('[data-path]', r).textContent = path;
          list.append(r);
        }
        update();
      };
      f.addEventListener('click', e => {
        const t = e.target.closest('button');
        if (!t || !f.contains(t)) return;
        if (t.matches('[data-kept-toggle]')) {
          const r = t.closest('.krow'), on = r.dataset.on === '0';
          r.dataset.on = on ? '1' : '0';
          t.setAttribute('aria-checked', on);
          update();
        } else if (t.matches('[data-kept-drop]')) {
          const r = t.closest('.krow');
          if (r.dataset.chip) $$('[data-kept-path], [data-kept-vol]', f).forEach(c => { if ((c.dataset.keptPath || c.dataset.keptVol) === r.dataset.chip) c.hidden = false; });
          r.remove(); update();
        } else if (t.matches('[data-kept-path], [data-kept-vol]')) {
          add(t.dataset.keptPath, t.dataset.keptVol);
          list.lastElementChild.dataset.chip = t.dataset.keptPath || t.dataset.keptVol;
          t.hidden = true;
        } else if (t.matches('[data-kept-add]')) {
          const p = input.value.trim().replace(/\/+$/, '');
          if (!p.startsWith('/')) return say('Indique un chemin absolu, par ex. /data.');
          if (taken().includes(p)) return say(p + ' est déjà gardé.');
          say(''); input.value = ''; add(p);
        } else if (t.matches('[data-kept-reset]')) {
          $$('.krow.new', list).forEach(r => r.remove());
          $$('.krow[data-on="0"]', list).forEach(r => { r.dataset.on = '1'; $('[data-kept-toggle]', r).setAttribute('aria-checked', 'true'); });
          $$('[data-kept-path], [data-kept-vol]', f).forEach(c => { c.hidden = false; });
          say(''); update();
        }
      });
      input.addEventListener('keydown', e => { if (e.key === 'Enter') { e.preventDefault(); $('[data-kept-add]', f).click(); } });
    });
    // Project colour: presets and the slider preview the avatar and the page's tint;
    // a preset is saved right away, the slider with its button.
    const range = $('.hue-range');
    if (range && !range.dataset.ready) {
      range.dataset.ready = 1;
      const paint = h => {
        const c = 'hsl(' + h + ' 62% 56%)';
        $$('.ptint, #gen-av, #gen-av .avatar, .phead-av').forEach(el => el.style.setProperty('--pc', c));
      };
      range.addEventListener('input', () => {
        paint(range.value);
        $$('.hues input').forEach(i => { i.checked = i.value === range.value; });
      });
      $$('.hues input').forEach(i => i.addEventListener('change', () => {
        range.value = i.value;
        paint(i.value);
        range.form.requestSubmit();
      }));
    }
    // Rename: preview the automatic address while typing.
    const host = $('#gen-host'), nameIn = host?.closest('form')?.querySelector('input[name=name]');
    if (nameIn && !nameIn.dataset.ready) {
      nameIn.dataset.ready = 1;
      nameIn.addEventListener('input', () => { host.textContent = nameIn.value.trim().toLowerCase() || '…'; });
    }
    // Projects page: "Sélectionner" shows a box on each project; the bar acts on the checked ones.
    const selBtn = $('[data-select-toggle]'), bar = $('#bulk');
    if (selBtn && bar && !selBtn.dataset.ready) {
      selBtn.dataset.ready = 1;
      const zone = $('.selectable'), picks = () => $$('[data-pick]');
      const update = () => {
        const n = picks().filter(x => x.checked).length;
        $('[data-pick-count]', bar).textContent = n;
        $('[data-pick-s]', bar).textContent = n > 1 ? 's' : '';
        bar.hidden = n === 0;
      };
      const setMode = on => {
        zone?.classList.toggle('selecting', on);
        selBtn.setAttribute('aria-pressed', on);
        selBtn.textContent = on ? 'Terminer' : 'Sélectionner';
        if (!on) { picks().forEach(x => { x.checked = false; }); update(); }
      };
      selBtn.addEventListener('click', () => setMode(!zone?.classList.contains('selecting')));
      picks().forEach(x => x.addEventListener('change', update));
      // In selection mode a click on a card checks it instead of opening the project.
      zone?.addEventListener('click', e => {
        if (!zone.classList.contains('selecting')) return;
        const top = e.target.closest('.ptop');
        if (!top) return;
        e.preventDefault();
        const box = $('[data-pick]', top.closest('.pcard'));
        if (box) { box.checked = !box.checked; update(); }
      }, true);
      $('[data-pick-all]', bar).addEventListener('click', () => { const all = picks().every(x => x.checked); picks().forEach(x => { x.checked = !all; }); update(); });
      $('[data-pick-cancel]', bar).addEventListener('click', () => setMode(false));
      $('[data-back]', bar).value = location.pathname + location.search;
    }
    // Images page: reload while a download is running.
    const ar = $('[data-auto-reload]');
    if (ar && !ar.dataset.ready) { ar.dataset.ready = 1; setTimeout(() => { if (document.contains(ar)) location.reload(); }, +ar.dataset.autoReload * 1000); }
    // Volume sizes (docker df is slow): one request fills every [data-vsize].
    $$('[data-volume-sizes]:not([data-ready])').forEach(el => {
      el.dataset.ready = 1;
      fetch(el.dataset.volumeSizes).then(r => r.ok ? r.json() : {}).then(m => {
        $$('[data-vsize]', el).forEach(s => { s.textContent = m[s.dataset.vsize] || '—'; });
      }).catch(() => {});
    });
    // Slow values (e.g. the size of /workspace) loaded once the page is shown.
    $$('[data-fetch-text]:not([data-ready])').forEach(el => {
      el.dataset.ready = 1;
      fetch(el.dataset.fetchText).then(r => r.ok ? r.text() : '').then(t => { el.textContent = t; }).catch(() => {});
    });

    // History columns: local-time axis, and a tip with the range and value on hover / tap.
    $$('.spark-w:not([data-ready])').forEach(w => {
      w.dataset.ready = 1;
      const span = +w.dataset.span, tip = $('.spark-tip', w), bars = $$('.spark i', w);
      const at = ts => new Date(ts * 1000);
      const hm = d => d.toLocaleTimeString('fr-FR', { hour: '2-digit', minute: '2-digit' });
      const day = (d, o) => d.toLocaleDateString('fr-FR', o);
      const sameDay = (a, b) => a.toDateString() === b.toDateString();
      const axis = ts => {
        const d = at(ts);
        if (span < 6 * 3600) return d.getHours() + ' h';
        if (span < 86400) return day(d, { weekday: 'short', day: 'numeric' });
        return day(d, { day: 'numeric', month: 'short' });
      };
      $$('.spark-axis [data-ts]', w).forEach(s => { s.textContent = axis(+s.dataset.ts); });
      const range = ts => {
        const a = at(ts), b = at(ts + span), now = new Date();
        if (span >= 86400) return day(a, { weekday: 'long', day: 'numeric', month: 'short' });
        const yest = new Date(now); yest.setDate(now.getDate() - 1);
        const d = sameDay(a, now) ? "aujourd'hui" : sameDay(a, yest) ? 'hier' : day(a, { weekday: 'short', day: 'numeric', month: 'short' });
        return d + ' · ' + hm(a) + ' – ' + hm(b);
      };
      const show = i => {
        bars.forEach(x => x.classList.toggle('on', x === i));
        const v = i.dataset.v, ts = +i.dataset.ts, live = Date.now() / 1000 < ts + span;
        const val = document.createElement('div'), b = document.createElement('b'), when = document.createElement('span');
        b.textContent = v == null ? 'pas de mesure' : (+v < 1 && +v > 0 ? '< 1' : Math.round(+v)) + ' %';
        val.append(b, v == null ? '' : ' en moyenne' + (live ? ', en cours' : ''));
        when.textContent = range(ts);
        tip.replaceChildren(val, when);
        tip.hidden = false;
        // Centered on the column, kept inside the chart.
        const W = w.clientWidth, tw = tip.offsetWidth, c = i.offsetLeft + i.offsetWidth / 2;
        tip.style.left = Math.min(Math.max(c, tw / 2), Math.max(W - tw / 2, tw / 2)) + 'px';
      };
      const hide = () => { tip.hidden = true; bars.forEach(x => x.classList.remove('on')); };
      bars.forEach(i => {
        i.addEventListener('pointerenter', e => { if (e.pointerType === 'mouse') show(i); });
        i.addEventListener('click', e => { e.stopPropagation(); i.classList.contains('on') && e.pointerType !== 'mouse' ? hide() : show(i); });
      });
      $('.spark', w).addEventListener('pointerleave', e => { if (e.pointerType === 'mouse') hide(); });
      w.hideTip = hide;
    });

    // Editor: line-number gutter, Tab inserts a tab, Ctrl/Cmd+S saves.
    const ta = $('.editor textarea'), gut = $('.editor .gut');
    if (ta && gut && !ta.dataset.ready) {
      ta.dataset.ready = 1;
      const lines = () => { gut.textContent = Array.from({ length: ta.value.split('\n').length }, (_, i) => i + 1).join('\n'); };
      lines();
      ta.addEventListener('input', () => { lines(); $('#dirty')?.removeAttribute('hidden'); });
      ta.addEventListener('scroll', () => { gut.scrollTop = ta.scrollTop; });
      ta.addEventListener('keydown', e => {
        if (e.key === 'Tab' && !e.shiftKey) { e.preventDefault(); ta.setRangeText('\t', ta.selectionStart, ta.selectionEnd, 'end'); lines(); }
        if ((e.ctrlKey || e.metaKey) && e.key === 's') { e.preventDefault(); ta.form.requestSubmit(); }
      });
    }
    // Drop zone: drag & drop onto the hidden file input, then submit.
    $$('.drop').forEach(z => {
      if (z.dataset.ready) return;
      z.dataset.ready = 1;
      const input = $('input[type=file]', z);
      input.addEventListener('change', () => input.files.length && z.closest('form').requestSubmit());
      ['dragenter', 'dragover'].forEach(ev => z.addEventListener(ev, e => { e.preventDefault(); z.classList.add('over'); }));
      ['dragleave', 'drop'].forEach(ev => z.addEventListener(ev, () => z.classList.remove('over')));
      z.addEventListener('drop', e => { e.preventDefault(); input.files = e.dataTransfer.files; z.closest('form').requestSubmit(); });
    });
    // Volumes editor, drawn as a mounting plan: one row per attached volume (card, arrow,
    // folder in the container), chips for the volumes not attached yet. The rows are kept
    // in the hidden "volumes" field as "path" / "volume:path" lines.
    $$('[data-vols]').forEach(box => {
      if (box.dataset.ready) return;
      box.dataset.ready = 1;
      const field = $('input[name=volumes]', box), rows = $('.vrows', box), avail = $('.vavail', box), chips = $('.vchips', box);
      const choices = JSON.parse(box.dataset.choices || '[]');
      const initial = field.value;
      let sizes = {};
      const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text) e.textContent = text; return e; };
      const arrow = () => { const t = el('span'); t.innerHTML = $('.varrow', box).outerHTML; return t.firstChild; };
      const bars = () => {
        const max = Math.max(1, ...Object.keys(sizes).filter(k => k.endsWith('#b')).map(k => +sizes[k]));
        $$('.vcard', box).forEach(c => {
          const v = c.dataset.v || $('[data-vsize]', c)?.dataset.vsize;
          const sz = $('.vsz', c);
          if (sz && v) sz.textContent = sizes[v] || '';
          const b = sizes[v + '#b'];
          $('.vbar i', c).style.width = b === undefined ? '0' : Math.max(2, +b / max * 100) + '%';
        });
      };
      const sync = () => {
        field.value = $$('.vrow', rows).map(r => {
          const v = r.dataset.v, p = $('input', r).value.trim();
          return p ? (v ? v + ':' + p : p) : '';
        }).filter(Boolean).join('\n');
        const used = new Set($$('.vrow', rows).map(r => r.dataset.v));
        chips.replaceChildren(...choices.filter(c => !used.has(c.v)).map(c => {
          const b = el('button', 'vchip');
          b.type = 'button';
          b.append(el('span', 'mono', c.s));
          if (c.orphan) b.append(el('span', 'warn', 'orphelin'));
          else if (c.with) b.append(el('span', 'dim', 'utilisé par ' + c.with));
          if (sizes[c.v]) b.append(el('span', 'dim mono', sizes[c.v]));
          b.addEventListener('click', () => { $('input', row(c.v, '')).focus(); sync(); });
          return b;
        }));
        avail.hidden = !chips.children.length;
        const form = box.closest('form'), info = form && $('[data-vol-changes]', form);
        if (info) {
          const changed = field.value !== initial;
          info.textContent = changed ? 'Changements non appliqués · le conteneur redémarre pour les appliquer' : 'Aucun changement';
          $$('[data-vol-apply], [data-vol-reset]', form).forEach(b => { b.disabled = !changed; });
        }
      };
      const row = (vol, path) => {
        const c = choices.find(x => x.v === vol);
        const r = el('div', 'vrow');
        r.dataset.v = vol || '';
        const card = el('div', 'vcard' + (c && c.with ? ' shared' : ''));
        card.dataset.v = vol || '';
        const top = el('div', 'vtop');
        top.append(vol ? el('b', 'mono', c ? c.s : vol.replace(/^devhub-vol-/, '')) : el('b', '', 'Nouveau volume'));
        if (c && c.with) top.append(el('span', 'tag shared', 'partagé avec ' + c.with));
        top.append(el('span', 'spacer'), el('span', 'vsz mono'));
        const bar = el('div', 'vbar');
        bar.append(el('i'));
        card.append(top, bar);
        const inp = el('input', 'mono-input vpath-in');
        inp.placeholder = '/data';
        inp.spellcheck = false;
        inp.setAttribute('aria-label', 'Dossier dans le conteneur');
        inp.value = path || '';
        const del = el('button', 'icon-btn sm bare');
        del.type = 'button';
        del.title = 'Retirer';
        del.setAttribute('aria-label', 'Retirer ce volume');
        del.textContent = '×';
        del.addEventListener('click', () => { r.remove(); sync(); });
        r.append(card, arrow(), inp, del);
        rows.append(r);
        bars();
        return r;
      };
      const load = text => {
        rows.replaceChildren();
        text.split(/[,\n]/).map(x => x.trim()).filter(Boolean).forEach(e => {
          const i = e.lastIndexOf(':');
          i > 0 ? row(e.slice(0, i), e.slice(i + 1)) : row('', e);
        });
      };
      box.load = t => { load(t); sync(); };
      load(field.value);
      sync();
      box.addEventListener('input', sync);
      $('[data-vol-add]', box).addEventListener('click', () => { $('input', row('', '')).focus(); sync(); });
      const form = box.closest('form');
      if (form) $$('[data-vol-reset]', form).forEach(b => b.addEventListener('click', () => box.load(initial)));
      fetch(box.dataset.sizes).then(r => r.ok ? r.json() : {}).then(m => { sizes = m; bars(); sync(); }).catch(() => {});
    });
    // Folder chips (catalog images): type a path, Enter or comma adds it; kept in the
    // hidden "volumes" field as "/a, /b".
    $$('[data-paths]').forEach(box => {
      if (box.dataset.ready) return;
      box.dataset.ready = 1;
      const field = $('input[type=hidden]', box), inp = $('.paths-in', box);
      const list = () => field.value.split(',').map(x => x.trim()).filter(Boolean);
      const draw = () => {
        $$('.pchip', box).forEach(c => c.remove());
        list().forEach(p => {
          const c = document.createElement('span');
          c.className = 'pchip mono';
          c.textContent = p;
          const x = document.createElement('button');
          x.type = 'button';
          x.setAttribute('aria-label', 'Retirer ' + p);
          x.textContent = '×';
          x.addEventListener('click', () => { field.value = list().filter(q => q !== p).join(', '); draw(); });
          c.append(x);
          box.insertBefore(c, inp);
        });
      };
      const add = () => {
        const v = inp.value.replace(/,/g, '').trim();
        if (v && !list().includes(v)) field.value = [...list(), v].join(', ');
        inp.value = '';
        draw();
      };
      inp.addEventListener('keydown', e => {
        if (e.key === 'Enter' || e.key === ',') { e.preventDefault(); add(); }
        else if (e.key === 'Backspace' && !inp.value && list().length) { field.value = list().slice(0, -1).join(', '); draw(); }
      });
      inp.addEventListener('blur', add);
      // A path still being typed counts when the form is saved.
      box.closest('form')?.addEventListener('submit', add, true);
      draw();
    });
    // Git field of a new project: the connected GitHub account's repositories.
    $$('datalist[data-gh-repos]:not([data-ready])').forEach(dl => {
      dl.dataset.ready = 1;
      fetch(dl.dataset.ghRepos).then(r => r.ok ? r.json() : []).then(list => {
        dl.replaceChildren(...list.map(r => { const o = new Option(r.name + (r.private ? ' · privé' : ''), r.url); return o; }));
      }).catch(() => {});
    });
    // A free name (« Le Fournil ») and the identifier DevHub will make from it.
    $$('input[data-ident]:not([data-ready])').forEach(inp => {
      inp.dataset.ready = 1;
      const out = $('[data-ident-out]', inp.closest('.field, label, form'));
      if (!out) return;
      const empty = out.textContent;
      const upd = () => { out.textContent = slug(inp.value, +inp.dataset.ident || 32) || empty; };
      inp.addEventListener('input', upd);
      upd();
    });
    // New project: live summary.
    const np = $('#new-project');
    if (np && !np.dataset.ready) {
      np.dataset.ready = 1;
      const upd = () => {
        const name = np.name.value.trim() || 'mon-projet';
        const id = slug(name, 32) || 'projet';
        const tile = $('input[name=template]:checked', np);
        $$('[data-recap=name]').forEach(e => e.textContent = name);
        $$('[data-recap=host]').forEach(e => e.textContent = id + e.dataset.suffix);
        if (np.web_port) $$('[data-recap=ipaddr]').forEach(e => e.textContent = e.dataset.ip + ':' + (np.web_port.value || '…'));
        $$('[data-recap=initials]').forEach(e => e.textContent = initials(name));
        $$('[data-recap=model]').forEach(e => e.textContent = tile ? tile.dataset.label : '');
        const custom = tile && tile.value === 'custom';
        np.image.disabled = !custom;
        const t = tile ? tile.value : '';
        const db = ['postgres', 'redis', 'mariadb'].includes(t);
        if (np.ports) np.ports.placeholder = db ? 'aucun' : { site: '8000', minecraft: '25565/tcp', pocketmine: '19132/udp' }[t] || '3000, 5173';
        const show = t === 'minecraft' || t === 'pocketmine' ? t : db ? 'db' : 'other';
        $$('[data-show-for]', np).forEach(e => { e.hidden = e.dataset.showFor !== show; });
        // A game server has no site: its port of the IP is neither checked nor sent.
        if (np.web_port) np.web_port.disabled = show !== 'other';
        $$('[data-show-for-custom]', np).forEach(e => { e.hidden = !custom; });
      };
      np.addEventListener('input', upd);
      // Without a domain: the site's port of the IP, checked while typing.
      const wp = np.web_port;
      if (wp) {
        const box = $('#web-port'), state = $('#web-port-state');
        let timer, asked = 0;
        const check = async () => {
          const n = ++asked;
          try {
            const j = await (await fetch(wp.dataset.check + '?port=' + encodeURIComponent(wp.value))).json();
            if (n !== asked) return;
            box.classList.toggle('bad', !j.ok);
            state.className = j.ok ? 'port-ok' : 'port-bad';
            state.textContent = j.msg.charAt(0).toUpperCase() + j.msg.slice(1) + ' · ';
            wp.setCustomValidity(j.ok ? '' : j.msg);
          } catch {}
        };
        wp.addEventListener('input', () => { clearTimeout(timer); timer = setTimeout(check, 250); });
        check();
      }
      // A tile of "Mes images" fills the image, its ports and its launch mode.
      np.addEventListener('change', e => {
        const t = e.target;
        if (t.name !== 'template' || t.dataset.image === undefined) return;
        np.image.disabled = false;
        np.image.value = t.dataset.image;
        if (np.ports) np.ports.value = t.dataset.ports;
        const vb = $('[data-vols]', np);
        if (vb && vb.load) vb.load(t.dataset.volumes || '');
        if (np.service) np.service.checked = t.dataset.service === '1';
        upd();
      });
      upd();
    }
    // Add a container to a project: the role fills the starting values, the summary follows.
    const sa = $('#stack-add');
    if (sa && !sa.dataset.ready) {
      sa.dataset.ready = 1;
      const f = sa.elements;
      const val = n => { const e = $(`input[name=${n}]:checked`, sa); return e ? e.value : ''; };
      const set = (k, v) => $$(`[data-v="${k}"]`, sa).forEach(e => { e.textContent = v; });
      const shortTouched = { v: false }, pathTouched = { v: false };
      const dbKey = t => ({ postgres: 'DATABASE_URL', mariadb: 'DATABASE_URL', redis: 'REDIS_URL' })[t];
      const upd = () => {
        const short = slug(f.short.value, 31) || '…';
        const src = val('source');
        const tpl = f.template.value;
        const isDb = src === 'template' && !!dbKey(tpl);
        f.port.disabled = isDb;
        const pdb = $('[data-port-db]', sa); if (pdb) pdb.hidden = !isDb;
        if (!pathTouched.v && f.path) f.path.value = '/' + slug(f.short.value, 31);
        set('short', short);
        set('port', f.port.value || '…');
        set('path', f.path ? f.path.value : '');
        set('repo', f.repo.value.replace(/^https:\/\/(www\.)?(github\.com\/)?/, '').replace(/\.git$/, '') || '…');
        set('branch', f.branch.value || 'main');
        set('image', f.image.value || '…');
        set('template', f.template.selectedOptions[0] ? f.template.selectedOptions[0].textContent.split(' · ')[0] : '');
        set('givevar', isDb ? dbKey(tpl) : short.toUpperCase().replace(/-/g, '_') + '_URL');
        const vars = $$('input[name=recv]:checked', sa).map(c => c.dataset.key);
        set('vars', vars.join(', '));
        const give = $$('input[name=give]:checked', sa).map(c => c.closest('label').querySelector('b').textContent);
        set('give', give.join(', '));
        $$('[data-when=vars]', sa).forEach(e => { e.hidden = !vars.length; });
        $$('[data-when=give]', sa).forEach(e => { e.hidden = !give.length; });
        const tot = $('#sadd-total');
        const mem = parseInt(f.memory_mb.value, 10) || +tot.dataset.defMem;
        const cpu = parseFloat(f.cpus.value.replace(',', '.')) || +tot.dataset.defCpus;
        set('mem', mem);
        set('cpus', cpu);
        set('total-mem', +tot.dataset.mem + mem);
        set('total-cpus', Math.round((+tot.dataset.cpus + cpu) * 10) / 10);
        const t = tot.dataset, al = $('.alert', tot);
        const over = (t.capMem !== undefined && +t.mem + mem > +t.capMem) || (t.capCpus !== undefined && +t.cpus + cpu > +t.capCpus + 1e-9);
        if (al) { al.classList.toggle('warn', over); al.classList.toggle('info', !over); }
        // Over the ceiling: offer to raise it just enough (stacks::raised), within the server.
        const needMem = +t.mem + mem, needCpu = +t.cpus + cpu;
        const upMem = t.capMem !== undefined && needMem > +t.capMem;
        const upCpu = t.capCpus !== undefined && needCpu > +t.capCpus + 1e-9;
        const newCpu = Math.ceil(needCpu * 10 - 1e-6) / 10;
        const shortMem = upMem && t.hostMem !== undefined && needMem > +t.hostMem;
        const shortCpu = upCpu && t.hostCpus !== undefined && newCpu > +t.hostCpus + 1e-9;
        const room = !shortMem && !shortCpu;
        $$('[data-short=mem]', sa).forEach(e => { e.hidden = !shortMem; });
        $$('[data-short=cpus]', sa).forEach(e => { e.hidden = !shortCpu; });
        $$('[data-short=and]', sa).forEach(e => { e.hidden = !(shortMem && shortCpu); });
        set('need-mem', needMem);
        set('need-cpus', newCpu);
        $$('[data-need=mem]', sa).forEach(e => { e.hidden = !upMem; });
        $$('[data-need=cpus]', sa).forEach(e => { e.hidden = !upCpu; });
        $$('[data-need=and]', sa).forEach(e => { e.hidden = !(upMem && upCpu); });
        $$('[data-when=over]', sa).forEach(e => { e.hidden = !over; });
        $$('[data-when=room]', sa).forEach(e => { e.hidden = !room; });
        $$('[data-when=no-room]', sa).forEach(e => { e.hidden = room; });
        const add = $('[data-add]', sa), raise = $('[data-raise]', sa);
        if (add) add.hidden = over;
        if (raise) { raise.hidden = !over; raise.disabled = !room; }
      };
      sa.addEventListener('input', e => {
        if (e.target.name === 'short') shortTouched.v = true;
        if (e.target.name === 'path') pathTouched.v = true;
        upd();
      });
      sa.addEventListener('change', e => {
        const r = e.target;
        if (r.name === 'role') {
          const d = r.dataset;
          $(`input[name=source][value=${d.source}]`, sa).checked = true;
          f.template.value = d.template;
          f.port.value = d.port;
          $(`input[name=access][value=${d.access}]`, sa).checked = true;
          if (!shortTouched.v) {
            const taken = $$('input[name=give], input[name=recv]', sa).map(c => c.closest('label').querySelector('b').textContent);
            let s = d.short, i = 1;
            while (taken.includes(s)) s = d.short + (++i);
            f.short.value = s;
          }
          $$('input[name=recv]', sa).forEach(c => { c.checked = !!d.receive; });
          // Lowered to what the project's ceiling leaves, if the role's (or the default) is over.
          const t = $('#sadd-total').dataset;
          const fit = (own, def, room) => { const w = own === '' ? +def : +own; return room !== undefined && w > +room ? room : own; };
          f.memory_mb.value = fit(d.mem, t.defMem, t.fitMem);
          f.cpus.value = fit(d.cpus, t.defCpus, t.fitCpus);
        }
        // A database or a cache from a template: no address, only the project's containers.
        if ((r.name === 'template' || r.name === 'source') && val('source') === 'template' && dbKey(f.template.value)) {
          $('input[name=access][value=internal]', sa).checked = true;
        }
        upd();
      });
      upd();
    }
    // App console: send a line, show it and the answer in the output above; ↑/↓ history.
    $$('form[data-console]').forEach(f => {
      if (f.dataset.ready) return;
      f.dataset.ready = 1;
      const input = $('input[name=cmd]', f), out = $(f.dataset.out);
      const hist = []; let pos = 0;
      const add = (text, cls) => {
        if (!out) return;
        text.split('\n').forEach(l => { const s = document.createElement('span'); s.className = 'l ' + cls; s.textContent = l; out.append(s); });
        out.scrollTop = out.scrollHeight;
      };
      f.addEventListener('submit', async e => {
        e.preventDefault();
        const cmd = input.value.trim();
        if (!cmd) return;
        hist.push(cmd); pos = hist.length; input.value = '';
        add('> ' + cmd, 'cmd');
        f.classList.add('busy');
        try {
          const r = await fetch(f.dataset.console, { method: 'POST', body: new URLSearchParams({ cmd }) });
          const j = await r.json();
          if (!(j.in_logs && j.ok) && j.output) add(j.output, j.ok ? 'reply' : 'err');
        } catch (err) { add('Erreur : ' + err.message, 'err'); }
        f.classList.remove('busy'); input.focus();
      });
      input.addEventListener('keydown', e => {
        if (e.key === 'ArrowUp' && pos > 0) { input.value = hist[--pos]; e.preventDefault(); }
        if (e.key === 'ArrowDown') { pos = Math.min(hist.length, pos + 1); input.value = hist[pos] || ''; e.preventDefault(); }
      });
    });
    $$('[data-fill]').forEach(b => {
      if (b.dataset.ready) return;
      b.dataset.ready = 1;
      b.addEventListener('click', () => { const i = $(b.dataset.for); i.value = b.dataset.fill; i.focus(); if (!b.dataset.fill.endsWith(' ')) i.form.requestSubmit(); });
    });

    // Environment variables: edit fills the add row; pasting KEY=value splits it,
    // several lines go to the raw editor.
    const ek = $('#envkey'), ev = $('#envval'), eb = $('#envbtn');
    if (ek) {
      ek.addEventListener('input', () => { const p = ek.selectionStart; ek.value = ek.value.toUpperCase().replace(/[\s-]/g, '_'); ek.setSelectionRange(p, p); });
      ek.addEventListener('paste', e => {
        const t = (e.clipboardData || window.clipboardData).getData('text');
        const lines = t.split(/\r?\n/).filter(l => l.trim() && !l.trim().startsWith('#'));
        if (lines.length > 1) {
          e.preventDefault();
          const raw = $('#envraw'); raw.open = true;
          const ta = $('textarea', raw); ta.value = (ta.value.trim() ? ta.value.trim() + '\n' : '') + lines.join('\n'); ta.focus();
        } else if (t.includes('=')) {
          e.preventDefault();
          const i = t.indexOf('='); ek.value = t.slice(0, i).trim().replace(/^export\s+/, ''); ev.value = t.slice(i + 1).trim().replace(/^["']|["']$/g, ''); ev.focus();
        }
      });
      $$('[data-env-edit]').forEach(b => b.addEventListener('click', () => {
        ek.value = b.dataset.envEdit; ev.value = b.dataset.envValue ?? '';
        eb.textContent = 'Enregistrer'; ev.focus(); ev.select();
        $('#envadd').scrollIntoView({ block: 'nearest', behavior: 'smooth' });
      }));
    }

    // Settings: warn when the new RAM limit makes the total exceed the server's RAM.
    const rf = $('#res-form');
    if (rf && !rf.dataset.ready) {
      rf.dataset.ready = 1;
      const w = $('#res-warn');
      const upd = () => {
        const mb = parseInt(rf.memory_mb.value || rf.memory_mb.placeholder, 10) || 0;
        const total = (+rf.dataset.others) + mb, host = +rf.dataset.host;
        w.hidden = !(host && total > host);
        $('#res-warn-total').textContent = total;
        $('#res-warn-mb').textContent = mb;
        // A container of a project: over the project's ceiling, offer to raise it just
        // enough (stacks::raised), within the server, instead of an error.
        const cap = $('#res-cap');
        if (!cap) return;
        const t = rf.dataset;
        const cpu = parseFloat(rf.cpus.value.replace(',', '.')) || +t.defCpus;
        const needMem = (+t.stackMem) + (parseInt(rf.memory_mb.value, 10) || +t.defMem);
        const needCpu = (+t.stackCpus) + cpu;
        const upMem = t.capMem !== undefined && needMem > +t.capMem;
        const upCpu = t.capCpus !== undefined && needCpu > +t.capCpus + 1e-9;
        const newCpu = Math.ceil(needCpu * 10 - 1e-6) / 10;
        const shortMem = upMem && +t.host > 0 && needMem > +t.host;
        const shortCpu = upCpu && +t.hostCpus > 0 && newCpu > +t.hostCpus + 1e-9;
        const over = upMem || upCpu, room = !shortMem && !shortCpu;
        cap.hidden = !over;
        $$('[data-v=need-mem]', cap).forEach(e => { e.textContent = needMem; });
        $$('[data-v=need-cpus]', cap).forEach(e => { e.textContent = newCpu; });
        $$('[data-need=mem]', cap).forEach(e => { e.hidden = !upMem; });
        $$('[data-need=cpus]', cap).forEach(e => { e.hidden = !upCpu; });
        $$('[data-need=and]', cap).forEach(e => { e.hidden = !(upMem && upCpu); });
        $$('[data-short=mem]', cap).forEach(e => { e.hidden = !shortMem; });
        $$('[data-short=cpus]', cap).forEach(e => { e.hidden = !shortCpu; });
        $$('[data-short=and]', cap).forEach(e => { e.hidden = !(shortMem && shortCpu); });
        $$('[data-when=room]', cap).forEach(e => { e.hidden = !room; });
        $$('[data-when=no-room]', cap).forEach(e => { e.hidden = room; });
        const apply = $('[data-apply]', rf), raise = $('[data-raise]', rf);
        apply.hidden = over;
        raise.hidden = !over;
        raise.disabled = !room;
      };
      rf.addEventListener('input', upd);
      upd();
    }
    // A project's limits, one row per container: over its ceiling, offer to raise it just
    // enough (stacks::raised), within the server, instead of an error.
    const sl = $('#slimits');
    if (sl && !sl.dataset.ready) {
      sl.dataset.ready = 1;
      const cap = $('#slim-cap', sl), t = sl.dataset;
      const upd = () => {
        let needMem = 0, needCpu = 0;
        $$('input[name^="mem:"]', sl).forEach(i => { needMem += parseInt(i.value, 10) || +t.defMem; });
        $$('input[name^="cpu:"]', sl).forEach(i => { needCpu += parseFloat(i.value.replace(',', '.')) || +t.defCpus; });
        const upMem = t.capMem !== undefined && needMem > +t.capMem;
        const upCpu = t.capCpus !== undefined && needCpu > +t.capCpus + 1e-9;
        const newCpu = Math.ceil(needCpu * 10 - 1e-6) / 10;
        const shortMem = upMem && +t.hostMem > 0 && needMem > +t.hostMem;
        const shortCpu = upCpu && +t.hostCpus > 0 && newCpu > +t.hostCpus + 1e-9;
        const over = upMem || upCpu, room = !shortMem && !shortCpu;
        cap.hidden = !over;
        $$('[data-v=need-mem]', cap).forEach(e => { e.textContent = needMem; });
        $$('[data-v=need-cpus]', cap).forEach(e => { e.textContent = newCpu; });
        $$('[data-need=mem]', cap).forEach(e => { e.hidden = !upMem; });
        $$('[data-need=cpus]', cap).forEach(e => { e.hidden = !upCpu; });
        $$('[data-need=and]', cap).forEach(e => { e.hidden = !(upMem && upCpu); });
        $$('[data-short=mem]', cap).forEach(e => { e.hidden = !shortMem; });
        $$('[data-short=cpus]', cap).forEach(e => { e.hidden = !shortCpu; });
        $$('[data-short=and]', cap).forEach(e => { e.hidden = !(shortMem && shortCpu); });
        $$('[data-when=room]', cap).forEach(e => { e.hidden = !room; });
        $$('[data-when=no-room]', cap).forEach(e => { e.hidden = room; });
        const apply = $('[data-apply]', sl), raise = $('[data-raise]', sl);
        apply.hidden = over;
        raise.hidden = !over;
        raise.disabled = !room;
      };
      sl.addEventListener('input', upd);
      upd();
    }
    // Logs: colorize lines, error filter, follow the live stream.
    $$('pre.logs').forEach(pre => {
      if (pre.dataset.ready) return;
      pre.dataset.ready = 1;
      const raw = pre.textContent;
      pre.textContent = '';
      raw.split('\n').filter(Boolean).forEach(l => pre.append(line(l)));
      pre.scrollTop = pre.scrollHeight;
      const src = pre.dataset.stream;
      if (!src) return;
      const tag = $(pre.dataset.tag || '#logtag');
      const s = new EventSource(src);
      s.addEventListener('log', e => {
        const near = pre.scrollHeight - pre.scrollTop - pre.clientHeight < 40;
        e.data.split('\n').filter(Boolean).forEach(l => pre.append(line(l)));
        const max = +(pre.dataset.max || 2000);
        while (pre.childNodes.length > max) pre.firstChild.remove();
        if (near) pre.scrollTop = pre.scrollHeight;
        updErr();
      });
      s.onopen = () => tag?.classList.remove('off');
      s.onerror = () => tag?.classList.add('off');
      document.addEventListener('devhub:load', () => s.close(), { once: true });
      updErr();
    });
    // "Qui parle à qui": hovering or focusing a container lights up what it reaches and what
    // reaches it, and fades the rest.
    $$('[data-flow]:not([data-ready])').forEach(f => {
      f.dataset.ready = 1;
      const nodes = $$('.node[data-name]', f);
      const show = n => {
        const me = n.dataset.name, to = (n.dataset.to || '').split(' ').filter(Boolean);
        // On a shared network together: each reaches the other.
        const lans = (n.dataset.lan || '').split(' ').filter(Boolean);
        const peer = x => x !== n && (x.dataset.lan || '').split(' ').some(l => lans.includes(l));
        f.classList.add('tracing');
        nodes.forEach(x => {
          x.classList.toggle('lit', x === n);
          x.classList.toggle('out', to.includes(x.dataset.name) || peer(x));
          x.classList.toggle('in', (x.dataset.to || '').split(' ').includes(me));
        });
      };
      const clear = () => {
        f.classList.toggle('tracing', false);
        nodes.forEach(x => ['lit', 'out', 'in'].forEach(c => x.classList.toggle(c, false)));
      };
      nodes.forEach(n => {
        n.addEventListener('mouseenter', () => show(n));
        n.addEventListener('focus', () => show(n));
        n.addEventListener('mouseleave', clear);
        n.addEventListener('blur', clear);
      });
    });
    $$('[data-logfilter]').forEach(b => {
      if (b.dataset.ready) return;
      b.dataset.ready = 1;
      b.addEventListener('click', () => {
        const pre = $(b.dataset.target);
        pre.classList.toggle('only-err', b.dataset.logfilter === 'err');
        $$(`[data-target="${b.dataset.target}"]`).forEach(x => x.classList.toggle('on', x === b));
      });
    });
  }
  // "Le Fournil été" → "le-fournil-ete", as DevHub makes identifiers (ops::slug).
  function slug(s, max) {
    const m = { 'ß': 'ss', 'æ': 'ae', 'œ': 'oe', 'ø': 'o', 'ł': 'l' };
    const t = s.toLowerCase().replace(/[ßæœøł]/g, c => m[c]).normalize('NFD').replace(/[\u0300-\u036f]/g, '');
    return t.replace(/[^a-z0-9]+/g, '-').replace(/^-+/, '').slice(0, max).replace(/^-+|-+$/g, '');
  }
  function initials(n) {
    const p = n.split(/[-_ .]+/).filter(Boolean);
    return ((p.length > 1 ? p[0][0] + p[1][0] : n.slice(0, 2)) || '?').toUpperCase();
  }
  function updErr() {
    $$('[data-errcount]').forEach(el => { el.textContent = $$('.l.err', $(el.dataset.errcount)).length; });
  }
  // One log line → spans for timestamp, method, status code, errors.
  function line(l) {
    const span = document.createElement('span');
    span.className = 'l';
    const err = /\b(ERR|ERROR|Error|error|FATAL|panic|Exception|ECONNREFUSED)\b/.test(l);
    if (err) span.classList.add('err');
    const esc = s => s.replace(/[&<>]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;' }[c]));
    let h = esc(l)
      .replace(/^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)(\.\d+)?(Z?)/, '<span class="ts">$1$3</span>')
      .replace(/\b(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS)\b/, '<span class="m">$1</span>')
      .replace(/\s([2-5]\d\d)(\s)/, (m, c, sp) => ` <span class="s${c[0]}">${c}</span>${sp}`)
      .replace(/(https?:\/\/[^\s<]+)/g, '<span class="u">$1</span>');
    if (err) h = h.replace(/\b(ERR|ERROR|Error|error|FATAL|panic)\b/, '<span class="e">$1</span>');
    span.innerHTML = h;
    return span;
  }

  // ---------- Right-click menu of a project or container (long press on a phone) ----------
  // A card carries data-ctx="<key>" and the page a <template id="ctx-<key>"> (web::ctxmenu).
  // Only the items that fit the live state show (data-when: run = one of the containers of
  // data-of runs, stop = one is stopped). Shift + right-click keeps the browser's menu.
  // The menu is hidden, not removed, when it closes: a form waiting on its confirmation
  // dialog must stay in the page to be sent.
  let cm = null, cmFrom = null, cmPress = false, lastTouch = 0;
  const STOPPED = ['exited', 'created', 'dead', 'paused'];
  const STATE_RE = /\b(running|exited|absent|created|restarting|paused|dead|failed|missing)\b/;
  function ctxState(n, fallback) {
    const q = CSS.escape(n), el = $(`[data-live="${q}:state"], [data-live="${q}:dot"]`);
    return (el && el.className.match(STATE_RE)?.[1]) || fallback;
  }
  // No separator first, last or twice in a row once items are hidden.
  function ctxTidy(box) {
    let prev = null;
    [...box.children].forEach(el => {
      if (el.hidden) return;
      if (el.classList.contains('ctx-sep') && (!prev || prev.classList.contains('ctx-sep') || prev.classList.contains('ctx-hd'))) { el.hidden = true; return; }
      prev = el;
    });
    if (prev?.classList.contains('ctx-sep')) prev.hidden = true;
  }
  const ctxItems = box => $$(':scope > .pmi, :scope > form > .pmi, :scope > .ctx-has > .pmi', box).filter(el => !el.closest('[hidden]') && !el.disabled);
  function ctxClose(refocus) {
    if (!cm || cm.hidden) return;
    cm.hidden = true;
    $('.ctxm-scrim')?.remove();
    cmFrom?.classList.remove('ctx-on');
    if (refocus) cmFrom?.focus?.();
    cmFrom = null;
  }
  function ctxSub(has, open) {
    $$('.ctx-has.open', cm).forEach(h => { if (h !== has) { h.classList.remove('open'); $('.pmi', h).setAttribute('aria-expanded', 'false'); } });
    if (!has) return;
    has.classList.toggle('open', open);
    $(':scope > .pmi', has).setAttribute('aria-expanded', String(open));
    if (!open || cm.classList.contains('sheet')) return;
    // Beside the menu, on the side where it fits, and within the window's height.
    const s = $(':scope > .ctx-sub', has);
    has.classList.remove('left'); s.style.top = '';
    if (s.getBoundingClientRect().right > innerWidth - 8) has.classList.add('left');
    const r = s.getBoundingClientRect();
    if (r.bottom > innerHeight - 8) s.style.top = (-7 - (r.bottom - innerHeight + 8)) + 'px';
  }
  function ctxOpen(target, x, y, sheet, keyboard) {
    const tpl = document.getElementById('ctx-' + target.dataset.ctx);
    if (!tpl) return false;
    ctxClose();
    if (!cm) {
      cm = document.createElement('div');
      cm.id = 'ctxm';
      cm.setAttribute('role', 'menu');
      document.body.append(cm);
      cm.addEventListener('pointerover', e => {
        if (e.pointerType !== 'mouse' || cm.classList.contains('sheet')) return;
        const has = e.target.closest('.ctx-has');
        if (has) { if (!has.classList.contains('open')) ctxSub(has, true); } else if (e.target.closest('.pmi')) ctxSub(null);
      });
      cm.addEventListener('click', e => {
        const opener = e.target.closest('.ctx-has > .pmi');
        if (opener) { const has = opener.parentElement; ctxSub(has, !has.classList.contains('open')); return; }
        const it = e.target.closest('a.pmi, button.pmi, .icon-grid button');
        if (!it || it.disabled) return;
        if ('copy' in it.dataset) setTimeout(() => toast('ok', 'Copié'), 0);
        // After the link or the form has done its part.
        setTimeout(() => ctxClose(), 0);
      });
    }
    cm.className = 'ctxm pmenu' + (sheet ? ' sheet' : '');
    cm.replaceChildren(tpl.content.cloneNode(true));
    // The icons of « Changer l'icône », kept once in the page; the current one marked.
    const icons = $('template#icon-grid');
    $$('[data-icon-grid]', cm).forEach(g => {
      if (!icons) return;
      g.replaceChildren(icons.content.cloneNode(true));
      $$('button', g).forEach(b => { const on = b.value === g.dataset.iconGrid; b.classList.toggle('on', on); b.setAttribute('aria-pressed', String(on)); });
    });
    const names = (tpl.dataset.of || '').split(' ').filter(Boolean), st = (tpl.dataset.st || '').split(' ');
    const states = names.map((n, i) => ctxState(n, st[i] || ''));
    const run = states.includes('running'), stop = states.some(s => STOPPED.includes(s));
    $$('[data-when]', cm).forEach(el => { el.hidden = !(el.dataset.when === 'run' ? run : stop); });
    ctxTidy(cm);
    cm.hidden = false;
    cmFrom = target;
    target.classList.add('ctx-on');
    if (sheet) {
      const s = document.createElement('div');
      s.className = 'ctxm-scrim';
      s.addEventListener('click', () => ctxClose());
      cm.before(s);
      cm.style.left = cm.style.top = '';
    } else {
      const w = cm.offsetWidth, h = cm.offsetHeight;
      cm.style.left = Math.max(8, Math.min(x, innerWidth - w - 8)) + 'px';
      cm.style.top = Math.max(8, y + h > innerHeight - 8 ? y - h : y) + 'px';
    }
    if (keyboard) ctxItems(cm)[0]?.focus();
    return true;
  }
  document.addEventListener('contextmenu', e => {
    if (cm?.contains(e.target)) { e.preventDefault(); return; }
    const t = !e.shiftKey && e.target.closest('[data-ctx]');
    if (!t || e.target.closest('input, textarea, select, [contenteditable]')) { ctxClose(); return; }
    e.preventDefault();
    // The long press already opened it (some phones send both).
    if (cmPress) return;
    let x = e.clientX, y = e.clientY;
    const keyboard = !x && !y;
    if (keyboard) { const r = t.getBoundingClientRect(); x = r.left + 24; y = r.top + 24; }
    ctxOpen(t, x, y, e.pointerType === 'touch' || Date.now() - lastTouch < 1000, keyboard);
  });
  // A long press (iPhone and iPad send no contextmenu): the sheet, and no click after it.
  let pressTimer = 0, pressAt = null;
  document.addEventListener('touchstart', e => {
    lastTouch = Date.now();
    cmPress = false;
    clearTimeout(pressTimer);
    const t = e.touches.length === 1 && !(cm && cm.contains(e.target)) && e.target.closest('[data-ctx]');
    if (!t || e.target.closest('input, textarea, select')) return;
    pressAt = [e.touches[0].clientX, e.touches[0].clientY];
    pressTimer = setTimeout(() => {
      if (ctxOpen(t, 0, 0, true)) { cmPress = true; navigator.vibrate?.(10); }
    }, 500);
  }, { passive: true });
  document.addEventListener('touchmove', e => {
    if (pressAt && Math.hypot(e.touches[0].clientX - pressAt[0], e.touches[0].clientY - pressAt[1]) > 10) clearTimeout(pressTimer);
  }, { passive: true });
  document.addEventListener('touchend', e => {
    lastTouch = Date.now();
    clearTimeout(pressTimer);
    if (cmPress) { e.preventDefault(); setTimeout(() => { cmPress = false; }, 400); }
  });
  document.addEventListener('touchcancel', () => clearTimeout(pressTimer));
  document.addEventListener('pointerdown', e => { if (cm && !cm.hidden && !cm.contains(e.target) && !e.target.closest('.ctxm-scrim')) ctxClose(); }, true);
  addEventListener('resize', () => ctxClose());
  addEventListener('scroll', () => { if (cm && !cm.classList.contains('sheet')) ctxClose(); }, { passive: true });
  document.addEventListener('devhub:load', () => ctxClose());
  document.addEventListener('keydown', e => {
    if (!cm || cm.hidden) return;
    if (e.key === 'Escape') { e.preventDefault(); ctxClose(true); return; }
    const cur = document.activeElement, inSub = cur?.closest('.ctx-sub'), box = inSub || cm;
    const items = ctxItems(box), i = items.indexOf(cur);
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      const d = e.key === 'ArrowDown' ? 1 : -1;
      items[(i + d + items.length) % items.length]?.focus();
    } else if (e.key === 'ArrowRight' && cur?.matches('.ctx-has > .pmi')) {
      e.preventDefault();
      ctxSub(cur.parentElement, true);
      $('.ctx-sub .pmi, .ctx-sub button', cur.parentElement)?.focus();
    } else if (e.key === 'ArrowLeft' && inSub) {
      e.preventDefault();
      const has = inSub.closest('.ctx-has');
      ctxSub(has, false);
      $(':scope > .pmi', has).focus();
    } else if (e.key === 'Tab') ctxClose();
  });

  // ---------- Set by hand: pieces put on targets, things taken off ([data-dnd]) ----------
  // The server draws everything and names what each gesture does; nothing here knows what
  // is being set. In a [data-dnd] zone:
  //  - a piece [data-piece="<kind>"] (data-value, data-hint) goes on a target [data-node]
  //    that takes it (data-accept="kind …", and not what it has already,
  //    data-has="kind:value …"). It then opens a window (data-win: the target is written
  //    in the field data-node-field, the value in data-value-field, and the window gets a
  //    `dnd:fill` event with {piece, node} before it opens) or sends a form (data-form, its
  //    id with "{node}"), confirmed as usual or with the form's data-ask, data-ask-body,
  //    data-ask-ok;
  //  - a target dragged onto a piece does the same;
  //  - what can be taken off [data-rm="<ids of forms>"] (data-hint, data-bin) goes on
  //    « Retirer » (.dnd-bin), shown meanwhile.
  // With a mouse: drag. With a finger or the keyboard: press the piece (or the thing to
  // take off), then its target; the bar (.dnd-bar) says what is held, with Annuler.
  const words = s => (s || '').split(' ').filter(Boolean);
  const byId = id => document.getElementById(id);
  const DND = '[data-dnd] [data-piece], [data-dnd] [data-rm], [data-dnd] [data-node]';
  let hold = null, press = null, dropped = 0;
  const takes = (node, piece) => {
    const k = piece.dataset.piece, v = piece.dataset.value || '';
    return words(node.dataset.accept).includes(k) && !words(node.dataset.has).includes(k + ':' + v) && node.dataset.node !== v;
  };
  // The field of a window takes the value: one of a list's choices, as it is or before a ":".
  const choice = (f, v) => [...f.options].find(o => o.value === v) || [...f.options].find(o => o.value.startsWith(v + ':'));
  const field = (w, name) => name ? w.querySelector('[name="' + name + '"]') : null;
  const fits = (piece, node) => {
    const d = piece.dataset, name = node.dataset.node;
    if (d.form) return !!byId(d.form.replace('{node}', name));
    const w = d.win && byId(d.win);
    if (!w) return false;
    const ok = (n, v) => {
      if (!n) return true;
      const f = field(w, n);
      if (!f) return false;
      return f.tagName === 'SELECT' ? !!choice(f, v) : f.type !== 'hidden' || f.value === v || f.value.startsWith(v + ':');
    };
    return ok(d.nodeField, name) && ok(d.valueField, d.value || '');
  };
  function land(piece, node) {
    const d = piece.dataset, name = node.dataset.node;
    if (d.form) {
      const f = byId(d.form.replace('{node}', name));
      if (!f) return;
      if (f.dataset.confirm || !f.dataset.ask) { f.requestSubmit(); return; }
      ask({ dataset: { confirm: f.dataset.ask, confirmBody: f.dataset.askBody, confirmOk: f.dataset.askOk, tone: f.dataset.askTone } }, f)
        .then(yes => { if (yes) { f.dataset.confirmed = 1; f.requestSubmit(); } });
      return;
    }
    const w = byId(d.win);
    if (!w) return;
    const put = (n, v) => {
      const f = field(w, n);
      if (!f) return;
      if (f.tagName === 'SELECT') { const o = choice(f, v); if (o) f.value = o.value; }
      else if (f.type !== 'hidden') f.value = v;
    };
    put(d.nodeField, name);
    put(d.valueField, d.value || '');
    w.dispatchEvent(new CustomEvent('dnd:fill', { detail: { piece, node } }));
    if (!w.open) w.showModal();
    ($$('input:not([type=hidden]):not([type=checkbox]):not([type=radio])', w).find(i => !i.value) || $('button[type=submit]', w) || w).focus();
  }
  // Several forms take it off (two ports behind one door): which one is asked first.
  function takeOff(el) {
    const forms = words(el.dataset.rm).map(byId).filter(Boolean);
    if (forms.length < 2) { forms[0]?.requestSubmit(); return; }
    const dlg = document.createElement('dialog');
    dlg.className = 'cdlg neutral';
    dlg.innerHTML = '<form method="dialog"><div class="cdlg-h"><span class="cdlg-ic"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' + ICONS.neutral + '</svg></span>' +
      '<div><h2>Lequel ?</h2></div></div><div class="cdlg-pick"></div><div class="cdlg-ft"><span class="cdlg-esc">Échap pour annuler</span><button type="button" class="btn" value="no">Annuler</button></div></form>';
    const end = f => { dlg.close(); dlg.remove(); f?.requestSubmit(); };
    forms.forEach(f => {
      const b = document.createElement('button');
      b.type = 'button'; b.className = 'btn'; b.textContent = f.dataset.confirm || fAttr(f, 'action');
      b.addEventListener('click', () => end(f));
      $('.cdlg-pick', dlg).append(b);
    });
    $('[value=no]', dlg).addEventListener('click', () => end());
    dlg.addEventListener('cancel', e => { e.preventDefault(); end(); });
    dlg.addEventListener('click', e => { if (e.target === dlg) end(); });
    document.body.append(dlg);
    dlg.showModal();
  }
  function release() {
    press = null;
    if (!hold) return;
    const { zone, ghost } = hold;
    $$('.can, .cant, .over, .lift, .held', zone).forEach(x => { x.classList.remove('can', 'cant', 'over', 'lift', 'held'); delete x.dataset.put; });
    $$('.dnd-bin, .dnd-bar', zone).forEach(b => { b.hidden = true; });
    ghost?.remove();
    hold = null;
  }
  function grab(el, dragging) {
    release();
    const zone = el.closest('[data-dnd]');
    const isNode = 'node' in el.dataset, isPiece = !isNode && 'piece' in el.dataset;
    const all = isNode ? $$('[data-piece]', zone) : isPiece ? $$('[data-node]', zone) : [];
    const cans = all.filter(x => x !== el && x.offsetParent && (isNode ? takes(el, x) && fits(x, el) : takes(x, el) && fits(el, x)));
    all.forEach(x => { if (x !== el) x.classList.add(cans.includes(x) ? 'can' : 'cant'); });
    el.classList.add(dragging ? 'lift' : 'held');
    hold = { zone, el, isNode, dragging, over: null, ghost: null };
    if (dragging) {
      if (el.dataset.rm) $$('.dnd-bin', zone).forEach(b => { b.hidden = false; $('span', b).textContent = el.dataset.bin || ''; });
    } else {
      cans.forEach(x => { x.dataset.put = zone.dataset.dnd || ''; });
      const bar = $('.dnd-bar', zone);
      if (bar) { bar.hidden = false; $('span', bar).textContent = el.dataset.hint || ''; $('.rm', bar).hidden = !el.dataset.rm; }
    }
  }
  const settle = (a, b) => { if (hold.isNode) land(b, a); else land(a, b); };
  document.addEventListener('pointerdown', e => {
    if (e.button !== 0 || e.pointerType === 'touch') return;
    const el = e.target.closest?.(DND);
    if (el) press = { el, x: e.clientX, y: e.clientY };
  });
  document.addEventListener('pointermove', e => {
    if (press && !(hold && hold.dragging)) {
      if (Math.hypot(e.clientX - press.x, e.clientY - press.y) < 6) return;
      const p = press, el = p.el, r = el.getBoundingClientRect();
      grab(el, true);
      getSelection()?.removeAllRanges();
      const g = el.cloneNode(true);
      [...g.attributes].forEach(a => { if (a.name.startsWith('data-') || a.name === 'id' || a.name === 'href') g.removeAttribute(a.name); });
      g.classList.remove('lift');
      g.classList.add('dnd-ghost');
      g.style.cssText = 'position:fixed;left:0;top:0;margin:0;pointer-events:none;z-index:200;box-sizing:border-box;width:' + r.width + 'px;height:' + r.height + 'px';
      Object.assign(hold, { ghost: g, dx: p.x - r.left, dy: p.y - r.top });
      document.body.append(g);
    }
    if (!hold || !hold.dragging) return;
    e.preventDefault();
    hold.ghost.style.transform = 'translate(' + (e.clientX - hold.dx) + 'px,' + (e.clientY - hold.dy) + 'px) rotate(-2deg)';
    const t = document.elementFromPoint(e.clientX, e.clientY)?.closest('.can, .dnd-bin');
    const over = t && hold.zone.contains(t) ? t : null;
    if (over !== hold.over) { hold.over?.classList.remove('over'); over?.classList.add('over'); hold.over = over; }
    if (e.clientY < 60) scrollBy(0, -14); else if (e.clientY > innerHeight - 60) scrollBy(0, 14);
  });
  document.addEventListener('pointerup', () => {
    press = null;
    if (!hold || !hold.dragging) return;
    const { el, over } = hold, bin = over?.classList.contains('dnd-bin');
    dropped = Date.now();
    if (over && !bin) settle(el, over);
    release();
    if (bin) takeOff(el);
  });
  document.addEventListener('pointercancel', () => { if (hold && hold.dragging) release(); press = null; });
  document.addEventListener('dragstart', e => { if (e.target.closest?.(DND)) e.preventDefault(); });
  document.addEventListener('keydown', e => { if (e.key === 'Escape' && hold) { e.preventDefault(); release(); } });
  document.addEventListener('devhub:load', () => { hold?.ghost?.remove(); hold = null; press = null; });
  // Pressed rather than dragged: the piece is held until its target is pressed. A link of
  // the picture stays a link under a mouse; under a finger it is held first.
  document.addEventListener('click', e => {
    // The click that ends a drag is not one.
    if (Date.now() - dropped < 80 && e.target.closest?.('[data-dnd]')) { e.preventDefault(); e.stopImmediatePropagation(); return; }
    if (hold && !hold.dragging) {
      if (e.target.closest('.dnd-bar .rm')) { const el = hold.el; release(); takeOff(el); return; }
      if (e.target.closest('.dnd-bar .no')) { release(); return; }
      const t = e.target.closest('.can, .cant');
      if (t && hold.zone.contains(t)) {
        e.preventDefault();
        e.stopImmediatePropagation();
        if (t.classList.contains('can')) { settle(hold.el, t); release(); }
        return;
      }
    }
    const el = e.target.closest?.('[data-dnd] [data-piece], [data-dnd] [data-rm]');
    if (!el) return;
    const button = el.tagName === 'BUTTON';
    if (!button && e.pointerType !== 'touch' && e.pointerType !== 'pen') return;
    // Pressed again: let go (and a link is followed).
    if (hold && hold.el === el) { release(); return; }
    e.preventDefault();
    e.stopImmediatePropagation();
    grab(el, false);
  }, true);
  // ---------- Volumes (volmap.rs): the folder a dropped volume goes in ----------
  // The gestures are the generic ones ([data-dnd]) ; this only guesses the folder of the
  // window #vm-mount: the one the piece is mounted on elsewhere, else the folder the
  // container's image declares. Changing the container or the volume guesses again.
  const vmGuess = (d, piece) => {
    const c = $('[name=container]', d), v = $('[name=volume]', d), p = $('[name=path]', d);
    if (!c || !v || !p) return;
    p.value = piece?.dataset.vmPath || v.selectedOptions[0]?.dataset.vmPath || c.selectedOptions[0]?.dataset.vmSuggest || '';
  };
  // Sent on the window itself (no bubbling): caught on the way down.
  document.addEventListener('dnd:fill', e => { if (e.target.id === 'vm-mount') vmGuess(e.target, e.detail?.piece); }, true);
  document.addEventListener('click', e => { if (e.target.closest('[data-dialog="vm-mount"]')) { const d = $('#vm-mount'); if (d && !$('[name=path]', d).value) vmGuess(d); } });
  document.addEventListener('change', e => {
    const d = e.target.closest?.('#vm-mount');
    if (d && e.target.matches('[name=container], [name=volume]')) vmGuess(d);
  });

  // A form sent back with an error opens its window again, with what was typed.
  const windows = () => $$('dialog.fdlg[data-open-now]').forEach(d => { d.removeAttribute('data-open-now'); if (!d.open) d.showModal(); });
  const init = () => { live(); widgets(); watchRestart(); windows(); };
  document.addEventListener('DOMContentLoaded', init);
  document.addEventListener('devhub:load', init);
})();
