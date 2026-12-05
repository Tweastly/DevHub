// The demo's runtime, loaded before app.js on every page (demo/build.js). Pages and data
// come from the recorded files and nothing is ever sent: the few actions the demo plays
// (create a project, start, stop, restart, rename, describe, delete, sign out and in) only
// change a state kept in this browser (localStorage), which every page is redrawn from.
// demo-ready.js (deferred, just before app.js) redraws the page first loaded; pages that
// app.js fetches afterwards are redrawn here, before it puts them in place.
(() => {
  'use strict';
  if (window.DEMO) return;
  const MAP = window.DEMO_MAP || { fr: {}, en: {} };
  const STATS = window.DEMO_STATS || {};
  const SELF = window.DEMO_SELF || '';
  const en = () => document.documentElement.lang === 'en';
  const T = {
    off: ['Démo : cette action n\'est pas simulée, rien n\'est modifié.', 'Demo: this action is not simulated, nothing is changed.'],
    page: ['Cette page n\'est pas dans la démo.', 'This page is not part of the demo.'],
    badge: ['Démo', 'Demo'],
    sub: ['Données factices, rien n\'est envoyé', 'Fake data, nothing is sent'],
    gh: ['Installer DevHub', 'Install DevHub'],
    reset: ['Remettre la démo à zéro', 'Reset the demo'],
    login: ['Voir la page de connexion', 'See the sign-in page'],
    hint: ['Démo : n\'importe quel mot de passe ouvre le panel.', 'Demo: any password opens the panel.'],
    created: ['Projet créé (démo : rien ne tourne vraiment).', 'Project created (demo: nothing really runs).'],
    start: ['Démarré (démo).', 'Started (demo).'],
    stop: ['Arrêté (démo).', 'Stopped (demo).'],
    restart: ['Redémarré (démo).', 'Restarted (demo).'],
    deleted: ['Supprimé (démo).', 'Deleted (demo).'],
    saved: ['Enregistré (démo).', 'Saved (demo).'],
    noname: ['Donne un nom au projet.', 'Give the project a name.'],
    desc: ['Projet créé dans la démo.', 'Project created in the demo.'],
  };
  const t = k => T[k][en() ? 1 : 0];
  const dir = new URL('.', location.href);
  const realFetch = window.fetch.bind(window);

  // ---------- The demo's state ----------
  const KEY = 'devhub-demo';
  const blank = () => ({ created: [], deleted: [], run: {}, titles: {}, descs: {}, out: false });
  let S;
  try { S = Object.assign(blank(), JSON.parse(localStorage.getItem(KEY) || '{}')); } catch { S = blank(); }
  const save = () => { try { localStorage.setItem(KEY, JSON.stringify(S)); } catch { /* private mode: this page only */ } };

  const lang = () => (en() ? 'en' : 'fr');
  const lookup = v => (en() && MAP.en[v]) || MAP.fr[v] || null;
  const href = (f, as) => new URL(f, dir).href + (as ? '?as=' + encodeURIComponent(as) : '');
  const REV = {};
  for (const l of ['en', 'fr']) for (const [v, f] of Object.entries(MAP[l] || {})) REV[f] = v;
  const loginFile = () => (MAP.fr['/login'] ? lookup('/login') : null);

  // Signed out: every page but the sign-in leads to it, as on a real DevHub.
  if (S.out && loginFile() && !/login\.html$/.test(SELF)) { location.replace(href(loginFile())); return; }

  // The made-up projects a new one is drawn from (as made by seed() in build.js).
  const TPL = {
    'vitrine': { title: 'Site vitrine', ini: 'SV', image: 'nginx:alpine', hue: 205 },
    'bot-discord': { title: 'Bot Discord', ini: 'BD', image: 'python:3.12-alpine', hue: 265 },
    'analytique': { title: 'Analytique', ini: 'AN', image: 'postgres:17-alpine', hue: 150 },
  };
  const IMAGES = {
    site: 'python:3.12-bookworm', node: 'node:22-bookworm', rust: 'rust:1-bookworm', python: 'python:3.12-bookworm',
    go: 'golang:1.23-bookworm', base: 'buildpack-deps:bookworm', minecraft: 'itzg/minecraft-server',
    pocketmine: 'ghcr.io/pmmp/pocketmine-mp', postgres: 'postgres:17-alpine', redis: 'redis:7-alpine', mariadb: 'mariadb:11',
  };
  let REC, FIRST;
  const first = () => FIRST || (FIRST = (() => { try { return JSON.parse((STATS.fr || [])[0] || '{}'); } catch { return {}; } })());
  const recorded = () => REC || (REC = (() => { try { return Object.keys(JSON.parse((STATS.fr || [])[0] || '{}')); } catch { return []; } })());
  const made = n => S.created.find(c => c.name === n);
  const gone = n => S.deleted.some(d => d === n || n.startsWith(d + '-') && recorded().includes('stack:' + d));
  const containersOf = stack => recorded().filter(k => k.startsWith(stack + '-') && !k.startsWith('stack:'));
  const slug = s => s.normalize('NFD').replace(/[\u0300-\u036f]/g, '').toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 32) || 'projet';
  const initials = s => (s.match(/[\p{L}\p{N}]+/gu) || ['?']).slice(0, 2).map(w => w[0]).join('').toUpperCase().slice(0, 2) || '?';

  // ---------- Drawing a page from the state ----------
  const esc = s => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const word = n => new RegExp('(?<![A-Za-z0-9_])' + esc(n) + '(?![A-Za-z0-9_])', 'g');
  const isFile = v => /^data\/|\.(html|json|txt|js|css|svg|png|jpe?g|webp|gif)(\?|#|$)/.test(v);
  const ICON = {
    play: '<path d="M7 4.5v15l12-7.5z"/>',
    restart: '<path d="M3 12a9 9 0 1 0 3-6.7L3 8"/><path d="M3 3v5h5"/>',
    refresh: '<path d="M21 12a9 9 0 1 1-3-6.7L21 8"/><path d="M21 3v5h-5"/>',
    stop: '<rect x="6" y="6" width="12" height="12" rx="2"/>',
  };
  const svg = k => `<svg class="i sm" viewBox="0 0 24 24" width="16" height="16" aria-hidden="true">${ICON[k]}</svg>`;
  const LABEL = { running: ['En ligne', 'Online'], exited: ['Arrêté', 'Stopped'] };

  // Every trace of the project `from` in `root` becomes the made-up project `c`.
  function morph(root, from, c, isEn) {
    const tpl = TPL[from];
    const fileRe = new RegExp('^(en~)?(projects|stacks)~' + esc(from) + '(~[^?#]*)?\\.html$');
    const swap = s => s.split(tpl.title).join(c.title).split(tpl.image).join(c.image).replace(word(from), c.name);
    const walk = el => {
      for (const a of [...(el.attributes || [])]) {
        const v = a.value;
        if (isFile(v)) { if (fileRe.test(v)) a.value = v + '?as=' + encodeURIComponent(c.name); continue; }
        const nv = a.name === 'style' ? v.split(`hsl(${tpl.hue} `).join(`hsl(${c.hue} `)
          : a.name === 'pattern' ? v.split(from.replace(/-/g, '\\-')).join(c.name.replace(/-/g, '\\-')) : swap(v);
        if (nv !== v) a.value = nv;
      }
      for (const n of el.childNodes) {
        if (n.nodeType === 3) { const nv = swap(n.nodeValue); if (nv !== n.nodeValue) n.nodeValue = nv; } else if (n.nodeType === 1) walk(n);
      }
      if (el.content) walk(el.content); // <template> (the right-click menu)
    };
    walk(root);
    root.querySelectorAll('.avatar').forEach(a => { if (a.textContent.trim() === tpl.ini) a.textContent = initials(c.title); });
    root.querySelectorAll('.pdesc, .phero-desc').forEach(p => { p.textContent = c.desc || T.desc[isEn ? 1 : 0]; });
    root.querySelectorAll('.nm, .phero-name h1').forEach(e => { e.textContent = c.title; });
    root.querySelectorAll('.paddr.web').forEach(e => { e.className = 'paddr'; e.textContent = c.name + ' · ' + c.image; });
    root.querySelectorAll('.chip.pub').forEach(e => e.remove());
    // Just made: started a moment ago.
    root.querySelectorAll('.phero-meta span').forEach(e => {
      if (/^· (démarré|started) /.test(e.textContent)) e.textContent = isEn ? '· started just now' : '· démarré à l\'instant';
    });
  }

  // The buttons that go with a state (a card, a container's row, a project's header).
  function setButtons(box, n, state, big) {
    if (!box) return;
    // The buttons go where the present ones are (a container's card has them in its footer).
    const here = [...box.querySelectorAll('form')].find(f => /\/(start|restart|stop)$/.test(f.getAttribute('action') || '') && f.getAttribute('action').includes('/' + n + '/'));
    if (here && here.parentElement !== box && !big) box = here.parentElement;
    const forms = act => [...box.querySelectorAll('form')].filter(f => (f.getAttribute('action') || '').endsWith('/' + act) && f.getAttribute('action').includes('/' + n + '/'));
    const isEn = en();
    const back = (box.querySelector('input[name=back]') || {}).value || '';
    const make = (act, cls, icon, label, extra = '') => {
      const tmp = box.ownerDocument.createElement('div');
      tmp.innerHTML = `<form class="inline" method="post" action="/projects/${n}/${act}"${extra}><input type="hidden" name="back"><button class="${cls}">${svg(icon)}${label}</button></form>`;
      tmp.querySelector('input').value = back;
      return tmp.firstChild;
    };
    if (state === 'exited') {
      [...forms('restart'), ...forms('stop')].forEach(f => f.remove());
      if (!forms('start').length) box.prepend(make('start', big ? 'btn primary' : 'btn sm primary', 'play', isEn ? 'Start' : 'Démarrer'));
    } else {
      forms('start').forEach(f => f.remove());
      if (forms('restart').length) return;
      if (big) {
        box.prepend(make('stop', 'btn danger-outline', 'stop', isEn ? 'Stop' : 'Arrêter',
          ` data-confirm="${isEn ? 'Stop' : 'Arrêter'} ${n} ?" data-tone="neutral" data-confirm-ok="${isEn ? 'Stop' : 'Arrêter'}"`));
        box.prepend(make('restart', 'btn', 'restart', isEn ? 'Restart' : 'Redémarrer'));
      } else {
        const f = make('restart', 'icon-btn sm', 'refresh', '');
        f.className = 'inline end';
        f.querySelector('button').title = isEn ? 'Restart' : 'Redémarrer';
        box.append(f);
      }
    }
  }

  function transform(doc, file, as) {
    const isEn = /^en~/.test(file || '') || doc.documentElement.lang === 'en';
    const $$ = (s, r = doc) => [...r.querySelectorAll(s)];
    // A made-up project's page: the page of the project it is drawn from, renamed.
    const me = as && made(as);
    if (me) {
      const content = doc.querySelector('.content') || doc.body;
      morph(content, me.tpl, me, isEn);
      doc.title = doc.title.split(TPL[me.tpl].title).join(me.title).replace(word(me.tpl), me.name);
    }
    // Made-up projects in the lists (overview, projects), after the recorded ones.
    for (const c of S.created) {
      const card = doc.querySelector(`article[data-ctx="p-${c.tpl}"]`);
      if (!card || doc.querySelector(`[data-ctx="p-${c.name}"]`)) continue;
      const copy = card.cloneNode(true);
      morph(copy, c.tpl, c, isEn);
      const all = $$('article[data-ctx^="p-"], article[data-ctx^="s-"]', card.parentNode);
      all[all.length - 1].after(copy);
    }
    // Deleted projects leave the lists and the menu.
    for (const d of S.deleted) {
      $$(`[data-ctx="p-${d}"], [data-ctx="s-${d}"], [data-ctx^="c-${d}-"]`).forEach(e => e.remove());
      $$(`a.ritem[href^="projects~${d}.html"], a.ritem[href^="stacks~${d}.html"]`).forEach(e => e.remove());
    }
    // New names and descriptions.
    for (const [n, title] of Object.entries(S.titles)) {
      const sel = `[data-ctx="p-${n}"] .nm, [data-ctx="s-${n}"] .nm, [data-project="${n}"] .phero-name h1, [data-project="stacks/${n}"] .phero-name h1, a.ritem[href^="projects~${n}.html"] .rlbl, a.ritem[href^="stacks~${n}.html"] .rlbl`;
      $$(sel).forEach(e => { e.textContent = title; });
      $$(`input[name=title]`).forEach(i => { const f = i.form; if (f && (f.getAttribute('action') || '').match(new RegExp(`/${esc(n)}/title$`))) i.value = title; });
    }
    for (const [n, desc] of Object.entries(S.descs)) {
      $$(`[data-ctx="p-${n}"] .pdesc, [data-ctx="s-${n}"] .pdesc, [data-project="${n}"] .phero-desc, [data-project="stacks/${n}"] .phero-desc`).forEach(e => { e.textContent = desc; });
      $$(`textarea[name=description], input[name=description]`).forEach(i => { const f = i.form; if (f && (f.getAttribute('action') || '').match(new RegExp(`/${esc(n)}/describe$`))) i.value = desc; });
    }
    // Started and stopped projects.
    for (const [n, state] of Object.entries(S.run)) {
      const label = LABEL[state][isEn ? 1 : 0];
      $$(`[data-live="${n}:state"]`).forEach(p => { p.className = p.className.replace(/\b(running|exited|restarting|created|paused|dead)\b/g, '').trim() + ' ' + state; p.textContent = label; });
      $$(`[data-live="${n}:dot"]`).forEach(p => { p.className = 'dot ' + state; });
      $$(`template[data-of="${n}"]`).forEach(tp => { tp.dataset.st = state; });
      $$(`[data-ctx="p-${n}"] .ft, [data-ctx="c-${n}"]`).forEach(b => setButtons(b, n, state, false));
      $$(`[data-project="${n}"] .phero-acts`).forEach(b => setButtons(b, n, state, true));
      if (state === 'running') $$(`[data-ctx="p-${n}"] .stopnote`).forEach(e => e.remove());
    }
    // Projects of several containers: how many of them are online.
    for (const k of recorded()) {
      if (!k.startsWith('stack:')) continue;
      const st = k.slice(6), parts = containersOf(st);
      if (!parts.some(c => S.run[c])) continue;
      const on = parts.filter(c => (S.run[c] || first()[c]?.state) === 'running').length;
      const count = e => { for (const n of e.childNodes) if (n.nodeType === 3 && /\d+\/\d+/.test(n.nodeValue)) n.nodeValue = n.nodeValue.replace(/\d+\/\d+/, `${on}/${parts.length}`); };
      $$(`[data-project="stacks/${st}"] .phero-name .pill, [data-ctx="s-${st}"] *, a.ritem[href^="stacks~${st}.html"] .rend`).forEach(count);
    }
    // The sign-in page says how to get in.
    const pw = doc.getElementById('pwform');
    if (pw && !doc.querySelector('.demo-hint')) {
      const p = doc.createElement('p');
      p.className = 'demo-hint';
      p.textContent = T.hint[isEn ? 1 : 0];
      pw.after(p);
    }
    return doc;
  }

  // ---------- Requests ----------
  // The recorded file a URL of the demo names ("projects~x.html", or "projects~x" where the
  // host drops ".html", "data/…"), or null for an address of DevHub ("/projects/x"). The demo
  // may be served at the root of its domain, where both start with "/".
  const FILES = new Set(Object.keys(REV));
  function fileIn(x) {
    if (x.origin !== location.origin || !x.pathname.startsWith(dir.pathname)) return null;
    const rest = decodeURIComponent(x.pathname.slice(dir.pathname.length));
    if (rest === '' || rest === 'index') return 'index.html';
    if (rest.startsWith('data/') || /^demo[\w-]*\.(js|css)$/.test(rest)) return rest;
    if (rest.includes('/')) return null;
    if (FILES.has(rest)) return rest;
    if (FILES.has(rest + '.html')) return rest + '.html';
    return /\.html$/.test(rest) ? rest : null;
  }
  // A URL -> { file, as } of a recorded page (as: the made-up project it is drawn for).
  function page(u) {
    const x = new URL(u, location.href);
    if (x.origin !== location.origin) return null;
    let file = fileIn(x), as = null;
    if (file) {
      if (!/\.html$/.test(file)) return null;
      as = x.searchParams.get('as');
    } else {
      let v = x.pathname + x.search;
      const m = v.match(/^\/(projects|stacks)\/([^/?#]+)(.*)$/);
      if (m && made(m[2])) { as = m[2]; v = `/projects/${made(m[2]).tpl}${m[3]}`; }
      else if (m && gone(m[2])) v = '/projects';
      file = lookup(v);
      if (!file) return null;
    }
    if (S.out && loginFile() && !/login\.html$/.test(file)) return { file: loginFile(), as: null };
    return { file, as };
  }
  // The virtual URL ("/projects/x") a page or a form's address stands for.
  const virt = u => {
    const x = new URL(u, location.href);
    if (x.origin !== location.origin) return null;
    const f = fileIn(x);
    return f ? REV[f] || null : x.pathname + x.search;
  };

  async function render(p) {
    const res = await realFetch(href(p.file));
    if (!res.ok) return res;
    const doc = new DOMParser().parseFromString(await res.text(), 'text/html');
    transform(doc, p.file, p.as);
    return '<!DOCTYPE html>' + doc.documentElement.outerHTML;
  }
  function answer(html, url) {
    const r = new Response(html, { headers: { 'content-type': 'text/html; charset=utf-8' } });
    Object.defineProperty(r, 'url', { value: url });
    return r;
  }

  // The actions the demo plays. Returns where it leads and what it says, or null.
  const PLAYED = /^\/projects$|^\/(projects|stacks)\/[^/]+\/(start|stop|restart|delete|title|describe)$/;
  function play(v, body) {
    const path = v.split('?')[0];
    const get = k => (body.get(k) || '').trim();
    if (path === '/projects') {
      const title = get('name');
      if (!title) return { to: '/projects/new', err: t('noname') };
      const taken = new Set([...recorded().map(k => k.replace(/^stack:/, '')), ...S.created.map(c => c.name)]);
      let name = slug(title), i = 2;
      while (taken.has(name)) name = slug(title).slice(0, 29) + '-' + i++;
      const tplName = get('template') || 'custom';
      const db = ['postgres', 'redis', 'mariadb'].includes(tplName);
      const web = !db && (tplName === 'site' || (tplName === 'custom' && !get('service') && get('ports')));
      const tpl = db ? 'analytique' : web ? 'vitrine' : 'bot-discord';
      const image = get('image') || IMAGES[tplName] || TPL[tpl].image;
      let hue = 0;
      for (const ch of name) hue = (hue * 31 + ch.charCodeAt(0)) % 360;
      S.created.push({ name, title, tpl, image, hue, desc: '' });
      S.deleted = S.deleted.filter(d => d !== name);
      save();
      return { to: `/projects/${name}`, ok: t('created') };
    }
    const [, kind, n, act] = path.match(/^\/(projects|stacks)\/([^/]+)\/(\w+)$/);
    const names = kind === 'stacks' ? containersOf(n) : [n];
    const back = get('back');
    const stay = back && !back.startsWith('//') ? back : null;
    if (act === 'start' || act === 'restart' || act === 'stop') {
      for (const x of names) S.run[x] = act === 'stop' ? 'exited' : 'running';
      save();
      return { to: stay, ok: t(act) };
    }
    if (act === 'delete') {
      if (made(n)) S.created = S.created.filter(c => c.name !== n); else S.deleted.push(n);
      save();
      return { to: '/projects', ok: t('deleted') };
    }
    if (act === 'title') {
      const title = get('title');
      if (title) { S.titles[n] = title; const c = made(n); if (c) c.title = title; save(); }
      return { to: stay, ok: t('saved') };
    }
    if (act === 'describe') {
      const d = get('description');
      S.descs[n] = d;
      const c = made(n); if (c) c.desc = d;
      save();
      return { to: stay, ok: t('saved') };
    }
    return null;
  }

  window.fetch = async (input, init = {}) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    const method = (init.method || (input && input.method) || 'GET').toUpperCase();
    const x = new URL(url, location.href);
    if (x.origin !== location.origin) return realFetch(input, init);
    if (x.pathname === '/_health' || x.pathname.endsWith('/_health')) return new Response('ok', { headers: { 'x-devhub-boot': 'demo' } });
    if (method !== 'GET') {
      const v = virt(url);
      const body = init.body instanceof URLSearchParams ? init.body : new URLSearchParams(init.body instanceof FormData ? [...init.body].filter(([, val]) => typeof val === 'string') : '');
      const r = v && PLAYED.test(v.split('?')[0]) ? play(v, body) : null;
      if (!r) { say(t('off')); return new Response('', { status: 204 }); }
      const p = (r.to && page(r.to)) || page(location.href) || { file: lookup('/'), as: null };
      const html = await render(p);
      const to = new URL(href(p.file, p.as));
      if (r.ok) to.searchParams.set('ok', r.ok);
      if (r.err) to.searchParams.set('err', r.err);
      return answer(html, to.href);
    }
    const p = page(url);
    if (p) {
      const html = await render(p);
      return typeof html === 'string' ? answer(html, href(p.file, p.as)) : html;
    }
    if (fileIn(x)) return realFetch(input, init);
    const f = lookup(x.pathname + x.search);
    if (f) return realFetch(href(f));
    return new Response('', { status: 404, headers: { 'content-type': 'text/plain' } });
  };

  let toastTimer;
  // A window opened while the message shows goes under it, not over it.
  const showModal = HTMLDialogElement.prototype.showModal;
  HTMLDialogElement.prototype.showModal = function () {
    showModal.call(this);
    const el = document.getElementById('demo-toast');
    if (el && el.classList.contains('on') && el.showPopover) {
      try { if (el.matches(':popover-open')) el.hidePopover(); el.showPopover(); } catch { /* not in the page */ }
    }
  };
  function say(text) {
    let el = document.getElementById('demo-toast');
    if (!el) {
      el = document.createElement('div');
      el.id = 'demo-toast';
      el.setAttribute('role', 'status');
      document.body.append(el);
    }
    el.textContent = text;
    el.classList.add('on');
    // Above an open <dialog> too (the top layer), shown again on top of what opened last.
    if (el.showPopover) {
      el.popover = 'manual';
      try { if (el.matches(':popover-open')) el.hidePopover(); el.showPopover(); } catch { /* not in the page */ }
    }
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => el.classList.remove('on'), 2600);
  }

  // The live numbers, with the demo's projects: stopped ones at rest, made-up ones busy.
  function stats(raw) {
    let o;
    try { o = JSON.parse(raw); } catch { return raw; }
    for (const k of Object.keys(o)) if (!k.startsWith('_') && gone(k.replace(/^stack:/, ''))) delete o[k];
    for (const c of S.created) if (o[c.tpl]) o[c.name] = { ...o[c.tpl] };
    for (const [n, state] of Object.entries(S.run)) {
      if (!o[n]) continue;
      o[n] = { ...o[n], state };
      if (state === 'exited') Object.assign(o[n], { cpu: 0, mem: 0 });
      else if (!o[n].mem) Object.assign(o[n], { cpu: 0.3, mem: 6, mem_max: o[n].mem_max || 4096, cpu_max: o[n].cpu_max || 200 });
    }
    for (const k of Object.keys(o)) {
      if (!k.startsWith('stack:')) continue;
      const parts = containersOf(k.slice(6)).map(c => o[c]).filter(Boolean);
      const up = parts.some(p => p.state === 'running');
      if (parts.length && o[k] && typeof o[k] === 'object') o[k] = { ...o[k], state: up ? 'running' : 'exited', ...(up ? {} : { cpu: 0, mem: 0 }) };
    }
    return JSON.stringify(o);
  }

  // Server-sent events: the recorded stats come back every few seconds, the rest stays quiet.
  class DemoEvents extends EventTarget {
    constructor(url) {
      super();
      this.url = url;
      this.readyState = 0;
      const v = virt(url) || '';
      setTimeout(() => {
        if (this.readyState === 2) return;
        this.readyState = 1;
        const open = new Event('open');
        this.dispatchEvent(open);
        this.onopen?.(open);
        const list = STATS[lang()] || STATS.fr || [];
        if (v.startsWith('/live/stats') && list.length) {
          let i = 0;
          const tick = () => this.dispatchEvent(new MessageEvent('stats', { data: stats(list[i++ % list.length]) }));
          tick();
          this.timer = setInterval(tick, 3000);
        }
      }, 50);
    }
    close() { this.readyState = 2; clearInterval(this.timer); }
  }
  DemoEvents.CONNECTING = 0; DemoEvents.OPEN = 1; DemoEvents.CLOSED = 2;
  window.EventSource = DemoEvents;

  // The terminal: a pretend shell that answers a few commands and runs none.
  class DemoSocket extends EventTarget {
    constructor(url) {
      super();
      this.url = url;
      this.readyState = 0;
      this.line = '';
      const name = (decodeURIComponent(url).match(/\/(?:projects|containers)\/([^/]+)\//) || [])[1] || 'demo';
      this.prompt = `\x1b[38;5;173mroot@${name}\x1b[0m:\x1b[38;5;110m/workspace\x1b[0m# `;
      setTimeout(() => {
        this.readyState = 1;
        this.onopen?.(new Event('open'));
        this.out((en() ? '\x1b[2mDemo: commands are not run.\x1b[0m' : '\x1b[2mDémo : les commandes ne sont pas lancées.\x1b[0m') + '\r\n' + this.prompt);
      }, 300);
    }
    out(s) {
      const data = new TextEncoder().encode(s).buffer;
      this.onmessage?.(new MessageEvent('message', { data }));
    }
    send(d) {
      if (typeof d === 'string') return; // terminal size
      const s = new TextDecoder().decode(d);
      for (const ch of s) {
        if (ch === '\r') {
          const cmd = this.line.trim();
          this.line = '';
          const answers = {
            '': '', pwd: '/workspace', whoami: 'root', ls: 'README.md  package.json  src  start.sh',
            'uname -a': 'Linux demo 6.8.0 x86_64 GNU/Linux', date: new Date().toString(),
            'ls -la': 'total 24\r\ndrwxr-xr-x  4 root root 4096 .\r\ndrwxr-xr-x  1 root root 4096 ..\r\n-rw-r--r--  1 root root   42 README.md\r\n-rw-r--r--  1 root root  312 package.json\r\ndrwxr-xr-x  2 root root 4096 src\r\n-rwxr-xr-x  1 root root  356 start.sh',
            ps: '  PID USER     TIME  COMMAND\r\n    1 root      0:00 /sbin/docker-init -- sh /workspace/start.sh\r\n    7 root      0:02 sh /workspace/start.sh\r\n   42 root      0:00 bash',
            'df -h /workspace': 'Filesystem      Size  Used Avail Use% Mounted on\r\n/dev/sda1       252G  194G   58G  77% /workspace',
          };
          const out = cmd in answers ? answers[cmd] : (en() ? `demo: '${cmd}' was not run` : `démo : « ${cmd} » n'a pas été lancé`);
          this.out('\r\n' + (out ? out + '\r\n' : '') + this.prompt);
        } else if (ch === '\x7f') {
          if (this.line) { this.line = this.line.slice(0, -1); this.out('\b \b'); }
        } else if (ch === '\x03') {
          this.line = '';
          this.out('^C\r\n' + this.prompt);
        } else if (ch >= ' ') {
          this.line += ch;
          this.out(ch);
        }
      }
    }
    close() {
      if (this.readyState === 3) return;
      this.readyState = 3;
      this.onclose?.(new Event('close'));
    }
  }
  DemoSocket.CONNECTING = 0; DemoSocket.OPEN = 1; DemoSocket.CLOSING = 2; DemoSocket.CLOSED = 3;
  window.WebSocket = DemoSocket;

  // ---------- Actions ----------
  function signOut() {
    S.out = true;
    save();
    const f = loginFile();
    if (f) location.href = href(f); else say(t('off'));
  }
  // Before app.js (capture on window): the forms the demo plays go on to app.js, which sends
  // them with fetch (above); every other form stops here.
  addEventListener('submit', e => {
    const f = e.target;
    const method = (f.getAttribute('method') || 'get').toLowerCase();
    const v = virt(f.getAttribute('action') || location.href) || '';
    const path = v.split('?')[0];
    if (f.id === 'pwform' && /login\.html$/.test(SELF)) {
      e.preventDefault();
      e.stopImmediatePropagation();
      S.out = false;
      save();
      location.href = href(lookup('/'));
      return;
    }
    if (path === '/logout') { e.preventDefault(); e.stopImmediatePropagation(); signOut(); return; }
    if (method !== 'post' || PLAYED.test(path)) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    say(t('off'));
  }, true);
  addEventListener('click', e => {
    const a = e.target.closest && e.target.closest('a[data-demo-off]');
    if (!a) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    say(t('page'));
  }, true);
  // File inputs (logos, uploads) would only lead to a form.
  addEventListener('click', e => {
    if (e.target.matches && e.target.matches('input[type=file]')) { e.preventDefault(); say(t('off')); }
  }, true);
  addEventListener('drop', e => { e.preventDefault(); e.stopImmediatePropagation(); say(t('off')); }, true);

  // ---------- The demo's badge ----------
  function badge() {
    if (document.getElementById('demo-badge')) return;
    const b = document.createElement('div');
    b.id = 'demo-badge';
    // The README is in English, its French version beside it.
    b.innerHTML = '<div class="demo-menu" hidden><button type="button" data-a="reset"></button><button type="button" data-a="login"></button>' +
      `<a class="go" href="${en() ? 'https://github.com/Tweastly/DevHub#-install' : 'https://github.com/Tweastly/DevHub/blob/main/README.fr.md#-installation'}" target="_blank" rel="noopener"></a></div>` +
      '<button type="button" class="demo-main" aria-expanded="false"><span class="dot"></span><span><b></b><small></small></span><span class="chev">▴</span></button>';
    b.querySelector('b').textContent = t('badge');
    b.querySelector('small').textContent = t('sub');
    b.querySelector('[data-a=reset]').textContent = t('reset');
    b.querySelector('[data-a=login]').textContent = t('login');
    b.querySelector('.go').textContent = t('gh') + ' ↗';
    if (/login\.html$/.test(SELF)) b.querySelector('[data-a=login]').remove();
    const menu = b.querySelector('.demo-menu'), main = b.querySelector('.demo-main');
    main.addEventListener('click', () => { menu.hidden = !menu.hidden; main.setAttribute('aria-expanded', String(!menu.hidden)); });
    document.addEventListener('click', e => { if (!b.contains(e.target)) { menu.hidden = true; main.setAttribute('aria-expanded', 'false'); } });
    b.querySelector('[data-a=reset]').addEventListener('click', () => {
      try { localStorage.removeItem(KEY); } catch { /* nothing kept */ }
      location.href = href(lookup('/'));
    });
    b.querySelector('[data-a=login]')?.addEventListener('click', signOut);
    document.body.append(b);
  }

  window.DEMO = {
    // The page first loaded, redrawn before app.js starts (demo-ready.js).
    ready() {
      transform(document, SELF, new URLSearchParams(location.search).get('as'));
      badge();
    },
  };
})();
