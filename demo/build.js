// Builds the read-only demo of DevHub (Cloudflare Pages): a DevHub started on its own, with
// made-up projects, whose pages are recorded and rewritten into static files.
//
//   node demo/build.js --url http://127.0.0.1:8080 --code ABCD-1234 --data <DEVHUB_DATA> --out <dir>
//
// DevHub runs in IP mode on 127.0.0.1 (DEVHUB_DOMAIN=127.0.0.1): the pages show
// "localhost" instead, and the build fails if a public IP address is left in them.
// Nothing here knows the address or the domain of a real server.
// See demo/README.md and .github/workflows/demo.yml.
'use strict';
const fs = require('fs');
const path = require('path');
const os = require('os');
const crypto = require('crypto');
const { execFileSync } = require('child_process');
const { chromium } = require('playwright');

const arg = (k, d) => { const i = process.argv.indexOf('--' + k); return i > 0 ? process.argv[i + 1] : d; };
const BASE = arg('url', 'http://127.0.0.1:8080').replace(/\/$/, '');
const CODE = arg('code', process.env.SETUP_CODE || '');
const DATA = arg('data', process.env.DEVHUB_DATA || '');
const OUT = path.resolve(arg('out', 'demo-site'));
const MAX_PAGES = +arg('max-pages', 700);
// The demo's own address (https://demo.example.com), for search engines: canonical links,
// sitemap.xml, robots.txt and the absolute address of the sharing image. Optional.
const SITE_URL = arg('site-url', process.env.DEMO_SITE_URL || '').replace(/\/$/, '');
const HERE = __dirname;
// Appended to the demo's own files (?v=): a new build never runs with yesterday's scripts.
const VER = (process.env.GITHUB_SHA || Date.now().toString(36)).slice(0, 10);
const sleep = ms => new Promise(r => setTimeout(r, ms));
const log = (...a) => console.log('[demo]', ...a);

// ---------- The made-up server ----------

const OWNER = 'Camille';
const PASSWORD = process.env.DEMO_PASSWORD || crypto.randomBytes(12).toString('hex');
// --reuse: an instance already set up and filled by a previous run (same DEMO_PASSWORD).
const REUSE = process.argv.includes('--reuse');

const COMPOSE = `services:
  web:
    image: nginx:alpine
    ports:
      - "80"
  api:
    image: node:22-alpine
    command: node -e "require('http').createServer((q,s)=>{console.log(new Date().toISOString(),q.method,q.url,200);s.setHeader('content-type','application/json');s.end(JSON.stringify({ok:true,produits:42}))}).listen(3000,()=>console.log('API prête sur le port 3000'))"
    environment:
      DATABASE_URL: postgres://boutique:demo@db:5432/boutique
      REDIS_URL: redis://cache:6379
    depends_on: [db, cache]
  db:
    image: postgres:16-alpine
    environment:
      POSTGRES_USER: boutique
      POSTGRES_PASSWORD: demo
      POSTGRES_DB: boutique
    volumes:
      - db-data:/var/lib/postgresql/data
  cache:
    image: redis:7-alpine
volumes:
  db-data: {}
`;

const BOT = `#!/bin/sh
# Un petit bot qui écrit dans ses journaux.
echo "Bot démarré, connexion au salon #annonces"
n=0
while true; do
  n=$((n + 1))
  echo "$(date '+%H:%M:%S') message $n traité (latence $((RANDOM % 80 + 20)) ms)"
  [ $((n % 7)) -eq 0 ] && echo "$(date '+%H:%M:%S') WARN file d'attente lente, nouvel essai"
  sleep 4
done
`;

const SITE = {
  'index.html': `<!doctype html>
<html lang="fr">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Atelier Lumen</title>
  <link rel="stylesheet" href="assets/style.css">
</head>
<body>
  <header>
    <h1>Atelier Lumen</h1>
    <nav><a href="#travaux">Travaux</a> <a href="#contact">Contact</a></nav>
  </header>
  <main id="travaux"></main>
  <script src="assets/app.js"></script>
</body>
</html>
`,
  'assets/style.css': `body { margin: 0; font: 16px/1.6 system-ui, sans-serif; color: #1a1917; }
header { display: flex; justify-content: space-between; padding: 24px 48px; }
main { display: grid; grid-template-columns: repeat(auto-fill, minmax(240px, 1fr)); gap: 24px; padding: 48px; }
`,
  'assets/app.js': `fetch('travaux.json').then(r => r.json()).then(list => {
  document.querySelector('main').innerHTML = list.map(t => \`<article><h2>\${t.titre}</h2><p>\${t.annee}</p></article>\`).join('');
});
`,
  'travaux.json': '[{ "titre": "Identité visuelle", "annee": 2026 }, { "titre": "Site e-commerce", "annee": 2025 }]\n',
  'README.md': '# Atelier Lumen\n\nLe site vitrine, servi par nginx.\n',
};

// ---------- Talking to DevHub ----------

let mcpToken = '';
async function mcp(tool, args) {
  const r = await fetch(BASE + '/mcp', {
    method: 'POST', headers: { 'content-type': 'application/json', authorization: 'Bearer ' + mcpToken },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: tool, arguments: args } }),
  });
  const j = await r.json();
  const text = (j.result?.content || []).map(c => c.text).join('\n');
  if (j.error || j.result?.isError) throw new Error(`${tool} : ${text || JSON.stringify(j.error)}`);
  return text;
}
async function tryMcp(tool, args) {
  try { return await mcp(tool, args); } catch (e) { log('ignoré :', e.message.slice(0, 200)); }
}
async function waitRunning(names, secs = 240) {
  for (let i = 0; i < secs / 3; i++) {
    const states = await Promise.all(names.map(n => mcp('get_project', { project: n }).then(t => /"state"\s*:\s*"running"/.test(t), () => false)));
    if (states.every(Boolean)) return;
    await sleep(3000);
  }
  log('pas encore en ligne :', names.join(', '));
}

async function setup(page) {
  await page.goto(BASE + '/setup');
  const boxes = page.locator('input:visible');
  await boxes.first().click();
  await page.keyboard.type(CODE.replace(/-/g, ''), { delay: 30 });
  await page.waitForTimeout(800);
  await page.locator('button:visible', { hasText: 'Continuer' }).first().click();
  await page.locator('#oname').waitFor({ state: 'visible' });
  await page.fill('#oname', OWNER);
  await page.fill('#opw', PASSWORD);
  await page.fill('#opw2', PASSWORD);
  await page.locator('button:visible', { hasText: 'Créer mon compte' }).click();
  await page.waitForURL(u => !/\/setup$/.test(u.pathname) || /step=/.test(u.search), { timeout: 30000 });
  await page.locator('a:visible', { hasText: 'Configurer plus tard' }).click();
  await page.waitForLoadState('load');
  // The assistants' MCP, switched on and authorized like Claude would (OAuth with PKCE):
  // the projects are then made with the same tools an assistant uses.
  const req = page.context().request;
  await req.post(BASE + '/ia/admin/enable', { form: {}, maxRedirects: 0 });
  const redirect = 'http://localhost:9/callback';
  const client = await (await req.post(BASE + '/oauth/register', { data: { client_name: 'Claude', redirect_uris: [redirect] } })).json();
  const verifier = crypto.randomBytes(32).toString('base64url');
  const challenge = crypto.createHash('sha256').update(verifier).digest('base64url');
  const res = await req.post(BASE + '/oauth/authorize', {
    form: { response_type: 'code', client_id: client.client_id, redirect_uri: redirect, code_challenge: challenge, code_challenge_method: 'S256', state: 'demo', decision: 'allow' },
    maxRedirects: 0,
  });
  const code = new URL(res.headers().location || '', BASE).searchParams.get('code');
  if (!code) throw new Error('autorisation MCP refusée : ' + res.status() + ' ' + (res.headers().location || ''));
  const tok = await (await req.post(BASE + '/oauth/token', {
    form: { grant_type: 'authorization_code', code, client_id: client.client_id, redirect_uri: redirect, code_verifier: verifier },
  })).json();
  if (!tok.access_token) throw new Error('jeton MCP : ' + JSON.stringify(tok));
  mcpToken = tok.access_token;
}

async function seed(page) {
  // A project of several containers, from a docker-compose.yml (as on /projects/import).
  const st = await page.evaluate(async yaml => {
    const r = await fetch('/projects/import', { method: 'POST', body: new URLSearchParams({ stack: 'Boutique', yaml, go: '1' }) });
    return r.status;
  }, COMPOSE);
  log('import compose :', st);
  await tryMcp('update_project', { project: 'boutique', description: 'Front nginx, API Node.js, PostgreSQL et Redis.', pinned: true });

  await mcp('create_project', { name: 'vitrine', title: 'Site vitrine', template: 'custom', image: 'nginx:alpine', ports: [80] });
  await mcp('create_project', { name: 'bot-discord', title: 'Bot Discord', template: 'custom', image: 'python:3.12-alpine', service: false });
  await mcp('create_project', { name: 'analytique', title: 'Analytique', template: 'postgres' });
  await mcp('create_project', { name: 'archives', title: 'Archives', template: 'custom', image: 'nginx:alpine', ports: [80] });
  await waitRunning(['vitrine', 'bot-discord', 'analytique', 'archives', 'boutique-web', 'boutique-api', 'boutique-db', 'boutique-cache']);

  await tryMcp('update_project', { project: 'vitrine', description: "Le site public de l'entreprise.", color: 205, pinned: true });
  await tryMcp('update_project', { project: 'bot-discord', description: 'Bot Python du serveur Discord de la communauté.', color: 265 });
  await tryMcp('update_project', { project: 'analytique', description: 'Base PostgreSQL des statistiques de visite.', color: 150 });
  await tryMcp('update_project', { project: 'archives', description: "L'ancienne version du site, gardée à l'arrêt.", color: 0 });
  await tryMcp('set_public', { project: 'vitrine', public: true });
  await tryMcp('add_domain', { project: 'vitrine', host: 'www.example.com' });
  await tryMcp('set_resources', { project: 'bot-discord', memory_mb: 512, cpus: 0.5 });
  await tryMcp('write_file', { project: 'bot-discord', path: '/workspace/start.sh', content: BOT });
  await tryMcp('write_file', { project: 'vitrine', path: '/usr/share/nginx/html/index.html', content: '<!doctype html><h1>Bienvenue</h1>\n' });
  // Its sources in /workspace, for the Files tab.
  for (const [name, content] of Object.entries(SITE)) await tryMcp('write_file', { project: 'vitrine', path: '/workspace/' + name, content });
  await tryMcp('project_action', { project: 'bot-discord', action: 'restart' });
  await tryMcp('project_action', { project: 'archives', action: 'stop' });
  // Some traffic for the logs, straight through Docker (not an action of the journal).
  for (let i = 0; i < 8; i++) {
    try {
      execFileSync('docker', ['exec', 'devhub-boutique-web', 'sh', '-c', 'wget -qO- http://api:3000/produits >/dev/null; wget -qO- http://localhost/ >/dev/null'], { stdio: 'ignore' });
    } catch { /* the logs stay shorter */ }
  }
}

// 30 days of CPU and memory history (the server and each container), as if DevHub had
// been running all along: one sample every 5 minutes, busier during the day.
function history() {
  const db = path.join(DATA, 'devhub.sqlite');
  if (!DATA || !fs.existsSync(db)) { log('pas de base à', db, ': pas d\'historique'); return; }
  const py = `
import sqlite3, time, math, random, sys
c = sqlite3.connect(sys.argv[1], timeout=30)
names = [r[0] for r in c.execute("SELECT name FROM projects")]
now = int(time.time()) // 60 * 60
start = now - 30 * 86400
rows = []
random.seed(7)
for ts in range(start, now - 600, 300):
    h = (ts % 86400) / 3600
    day = 0.5 + 0.5 * math.sin((h - 9) / 24 * 2 * math.pi)
    tot_cpu, tot_mem = 0, 0
    for i, n in enumerate(names):
        if n == 'archives':
            continue
        base = {'boutique-api': 6, 'boutique-db': 4, 'bot-discord': 3, 'analytique': 2}.get(n, 1.2)
        cpu = max(0.1, base * (0.4 + day) * random.uniform(0.7, 1.3) + (random.random() < 0.01) * random.uniform(10, 35))
        mem = {'boutique-db': 180, 'boutique-api': 95, 'analytique': 120, 'bot-discord': 48}.get(n, 12) * random.uniform(0.9, 1.1)
        rows.append((ts, n, round(cpu, 2), int(mem)))
        tot_cpu += cpu / 4
        tot_mem += mem
    rows.append((ts, '', round(2 + tot_cpu + 3 * day, 2), int(1400 + tot_mem)))
c.executemany("INSERT INTO metrics(ts, scope, cpu, mem) VALUES (?,?,?,?)", rows)
c.commit()
print(len(rows), "échantillons pour", len(names), "conteneurs")
`;
  log(execFileSync('python3', ['-c', py, db]).toString().trim());
}

// ---------- Recording the pages ----------

// Not followed: other places, actions behind a link, streams, downloads, the sign-in.
const SKIP = /^\/(logout|login|lang\/|setup|auth\/|github\/|oauth|\.well-known|_caddy|_health|live\/|mcp)|\/(download|stream|ws)$|\.csv$|^\/update\/(stream|check|apply)/;

const FILES = /^\/(workspace|data|usr\/share\/nginx\/html|etc\/nginx|var\/lib\/postgresql\/data\/?$)(\/|$)/;
const pages = new Map();   // lang -> Map(virtual url -> { file, body, type })
const others = new Map();  // virtual url -> { file, body, type } (assets, JSON, images)

function fileFor(url, type, lang) {
  const u = new URL(url, BASE);
  let name = u.pathname.replace(/^\/+|\/+$/g, '').replace(/[^A-Za-z0-9._-]+/g, '~') || 'index';
  if (u.search) name += '~' + crypto.createHash('sha1').update(u.search).digest('hex').slice(0, 8);
  if (name.length > 100) name = name.slice(0, 60) + '~' + crypto.createHash('sha1').update(name).digest('hex').slice(0, 10);
  const ext = /html/.test(type) ? '.html' : /json/.test(type) ? '.json' : /css/.test(type) ? '.css'
    : /javascript/.test(type) ? '.js' : /svg/.test(type) ? '.svg' : /png/.test(type) ? '.png'
    : /jpeg/.test(type) ? '.jpg' : /webp/.test(type) ? '.webp' : /gif/.test(type) ? '.gif' : '.txt';
  if (/html/.test(type)) return (lang === 'en' ? 'en~' : '') + name + ext;
  return 'data/' + name + ext;
}
const virtOf = u => { const x = new URL(u, BASE); return x.pathname + x.search; };

async function crawl(ctx, lang, start) {
  const page = await ctx.newPage();
  const seen = pages.get(lang) || new Map();
  pages.set(lang, seen);
  page.on('response', async res => {
    const req = res.request();
    if (req.method() !== 'GET' || req.resourceType() === 'document' || !res.url().startsWith(BASE)) return;
    const v = virtOf(res.url());
    if (/^\/(live|_health)/.test(v) || res.status() !== 200) return;
    const key = lang === 'en' && /^\/assets\//.test(v) ? v : v;
    try {
      const type = res.headers()['content-type'] || '';
      const body = await res.body();
      if (!others.has(key + '|' + lang)) others.set(key + '|' + lang, { v, lang, type, body, file: fileFor(v + (lang === 'en' ? (v.includes('?') ? '&' : '?') + '_l=en' : ''), type) });
    } catch { /* gone with the page */ }
  });
  const queue = [...start];
  const queued = new Set(queue);
  while (queue.length && seen.size < MAX_PAGES) {
    const v = queue.shift();
    let res;
    try { res = await page.goto(BASE + v, { waitUntil: 'domcontentloaded', timeout: 30000 }); } catch (e) { log('échec', v, e.message.split('\n')[0]); continue; }
    if (!res || res.status() >= 400) { log('ignoré', v, res && res.status()); continue; }
    const final = virtOf(page.url());
    const type = res.headers()['content-type'] || '';
    if (!/html/.test(type)) continue;
    const body = await res.text();
    if (final !== v) {
      // A redirect: the link leads to the page it ends on.
      seen.set(v, { alias: final });
      if (!queued.has(final)) { queued.add(final); queue.unshift(final); }
      continue;
    }
    seen.set(v, { type, body: body, file: v === '/' ? (lang === 'en' ? 'en~index.html' : 'index.html') : fileFor(v, type, lang) });
    await page.waitForTimeout(250);
    const links = await page.$$eval('a[href]', as => as.map(a => a.getAttribute('href')));
    for (const h of links) {
      if (!h || h.startsWith('#') || h.startsWith('//')) continue;
      const u = new URL(h, page.url());
      if (u.origin !== new URL(BASE).origin) continue;
      const nv = u.pathname + u.search;
      if (SKIP.test(u.pathname) || queued.has(nv)) continue;
      // The file browser: the projects' own folders, never the system's (/proc, /sys…).
      // A path without "/" in front is in /workspace; a database's files stay out.
      const q = u.searchParams.get('path');
      if (q !== null && /^(base|global|pg_\w+)(\/|$)/.test(q)) continue;
      const p = q === null || q.startsWith('/') ? q : '/workspace/' + q;
      if (p !== null && p !== '/' && !(FILES.test(p) && p.split('/').filter(Boolean).length <= 5)) continue;
      queued.add(nv);
      queue.push(nv);
    }
    if (seen.size % 50 === 0) log(lang, seen.size, 'pages');
  }
  await page.close();
  log(lang, ':', seen.size, 'pages enregistrées');
}

// A few seconds of /live/stats (the numbers the pages update while open).
async function liveStats(cookie, lang) {
  const ctrl = new AbortController();
  const out = [];
  try {
    const r = await fetch(BASE + '/live/stats', { headers: { cookie: cookie + (lang === 'en' ? '; lang=en' : '') }, signal: ctrl.signal });
    const reader = r.body.getReader();
    let buf = '';
    const end = Date.now() + 12000;
    while (Date.now() < end && out.length < 5) {
      const { value, done } = await Promise.race([reader.read(), sleep(13000).then(() => ({ done: true }))]);
      if (done) break;
      buf += Buffer.from(value).toString();
      let i;
      while ((i = buf.indexOf('\n\n')) >= 0) {
        const ev = buf.slice(0, i); buf = buf.slice(i + 2);
        if (/^event: ?stats/m.test(ev)) out.push(ev.split('\n').filter(l => l.startsWith('data:')).map(l => l.replace(/^data: ?/, '')).join('\n'));
      }
    }
  } catch (e) { log('stats :', e.message); }
  ctrl.abort();
  return out;
}

// ---------- Making the pages static ----------

// What search engines and link previews read. Only the two home pages are indexed: the
// hundreds of other pages (made-up projects) are followed, not listed.
const SEO = {
  fr: {
    title: 'Démo de DevHub · tableau de bord auto-hébergé pour vos projets Docker sur un VPS',
    desc: "Essaie DevHub dans ton navigateur : un conteneur Docker par projet, HTTPS automatique, terminal et fichiers dans le navigateur, et un serveur MCP pour que Claude travaille dans tes conteneurs. Libre et open source (AGPL-3.0).",
  },
  en: {
    title: 'DevHub demo · self-hosted dashboard for your Docker projects on a VPS',
    desc: 'Try DevHub in your browser: one Docker container per project, automatic HTTPS, web terminal and files, and an MCP server so Claude can work in your containers. Free and open source (AGPL-3.0).',
  },
};
const HOMES = { fr: 'index.html', en: 'en~index.html' };
const escAttr = s => s.replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/</g, '&lt;');
function seoHead(lang, self) {
  const t = SEO[lang] || SEO.fr;
  const home = self === HOMES.fr || self === HOMES.en;
  // Cloudflare Pages serves page.html at /page (the .html address redirects there).
  const abs = f => (SITE_URL ? SITE_URL + '/' : '') + (f === 'index.html' ? '' : f.replace(/\.html$/, ''));
  const img = (SITE_URL ? SITE_URL + '/' : '') + 'social-preview.png';
  let h = `<meta name="description" content="${escAttr(t.desc)}">`
    + `<meta property="og:type" content="website"><meta property="og:site_name" content="DevHub">`
    + `<meta property="og:title" content="${escAttr(t.title)}"><meta property="og:description" content="${escAttr(t.desc)}">`
    + `<meta property="og:image" content="${escAttr(img)}"><meta property="og:image:width" content="1280"><meta property="og:image:height" content="640">`
    + `<meta name="twitter:card" content="summary_large_image">`;
  if (!home) return h + '<meta name="robots" content="noindex, follow">';
  if (SITE_URL) {
    h += `<link rel="canonical" href="${escAttr(abs(self))}"><meta property="og:url" content="${escAttr(abs(self))}">`
      + `<link rel="alternate" hreflang="fr" href="${escAttr(abs(HOMES.fr))}"><link rel="alternate" hreflang="en" href="${escAttr(abs(HOMES.en))}">`
      + `<link rel="alternate" hreflang="x-default" href="${escAttr(abs(HOMES.en))}">`;
  }
  return h;
}

const hostname = os.hostname();
function scrub(s) {
  s = s.split('http://127.0.0.1:8080').join('https://localhost').split('127.0.0.1').join('localhost');
  if (hostname && hostname.length > 2) s = s.split(hostname).join('vps-demo');
  return s;
}

function build(statsByLang) {
  fs.rmSync(OUT, { recursive: true, force: true });
  fs.mkdirSync(path.join(OUT, 'data'), { recursive: true });
  // Virtual url -> file, per language (resources are shared unless the English one differs).
  const map = { fr: {}, en: {} };
  for (const [lang, seen] of pages) {
    for (const [v, p] of seen) if (p.file) map[lang][v] = p.file;
    for (const [v, p] of seen) if (p.alias && map[lang][p.alias]) map[lang][v] = map[lang][p.alias];
  }
  for (const o of others.values()) {
    if (o.lang === 'en' && others.get(o.v + '|fr') && Buffer.compare(others.get(o.v + '|fr').body, o.body) === 0) continue;
    map[o.lang][o.v] = o.file;
  }
  const lookup = (lang, v) => map[lang][v] || map.fr[v];
  const unesc = s => s.replace(/&amp;/g, '&');

  const rewrite = (html, lang, self) => {
    html = html.replace(/(\s)(href|src|action|poster|data-[\w-]+)="(\/[^"/][^"]*|\/)"/g, (all, sp, attr, raw) => {
      const v = unesc(raw);
      const u = new URL(v, BASE);
      if (/^\/lang\/(en|fr)/.test(u.pathname)) {
        const to = u.pathname.endsWith('en') ? 'en' : 'fr';
        const target = to === 'en' ? (self.startsWith('en~') ? self : 'en~' + self) : self.replace(/^en~/, '');
        const ok = Object.values(map[to]).includes(target);
        return `${sp}${attr}="${ok ? target : (to === 'en' ? 'en~index.html' : 'index.html')}"`;
      }
      const f = lookup(lang, u.pathname + u.search);
      if (f) return `${sp}${attr}="${f}"`;
      // A link the demo doesn't have: it says so instead of leading nowhere.
      if (attr === 'href') return `${sp}href="#" data-demo-off`;
      return all;
    });
    // External addresses of the projects (they don't exist): "localhost" links say so.
    html = html.replace(/(<a\b[^>]*?\s)href="https?:\/\/(localhost|127\.0\.0\.1|[a-z0-9.-]*example\.com)[^"]*"/g, '$1href="#" data-demo-off');
    const head = `<script>window.DEMO_SELF=${JSON.stringify(self)}</script><script src="demo-map.js?v=${VER}"></script><script src="demo.js?v=${VER}"></script><script src="demo-ready.js?v=${VER}" defer></script><link rel="stylesheet" href="demo.css?v=${VER}">`;
    html = html.replace(/<head>/i, m => m + head + seoHead(lang, self));
    // The home pages' title says what DevHub is, for search results.
    if (self === HOMES.fr || self === HOMES.en) html = html.replace(/<title>[^<]*<\/title>/i, `<title>${escAttr((SEO[lang] || SEO.fr).title)}</title>`);
    return scrub(html);
  };

  for (const [lang, seen] of pages) for (const [, p] of seen) {
    if (!p.file) continue;
    fs.writeFileSync(path.join(OUT, p.file), rewrite(p.body, lang, p.file));
  }
  for (const o of others.values()) {
    if (!Object.values(map[o.lang]).includes(o.file)) continue;
    let body = o.body;
    if (/text|json|javascript|svg/.test(o.type)) body = Buffer.from(scrub(body.toString()));
    fs.writeFileSync(path.join(OUT, o.file), body);
  }
  const stats = {};
  for (const [l, s] of Object.entries(statsByLang)) stats[l] = s.map(scrub);
  fs.writeFileSync(path.join(OUT, 'demo-map.js'), `window.DEMO_MAP=${JSON.stringify(map)};window.DEMO_STATS=${JSON.stringify(stats)};\n`);
  fs.copyFileSync(path.join(HERE, 'demo.js'), path.join(OUT, 'demo.js'));
  fs.copyFileSync(path.join(HERE, 'demo.css'), path.join(OUT, 'demo.css'));
  fs.copyFileSync(path.join(HERE, 'demo-ready.js'), path.join(OUT, 'demo-ready.js'));
  // The fonts app.css names (url(fonts/…)): app.css is saved under data/, so are they.
  const fonts = path.join(HERE, '..', 'assets', 'fonts');
  fs.mkdirSync(path.join(OUT, 'data', 'fonts'), { recursive: true });
  for (const f of fs.readdirSync(fonts)) if (f.endsWith('.woff2')) fs.copyFileSync(path.join(fonts, f), path.join(OUT, 'data', 'fonts', f));
  fs.writeFileSync(path.join(OUT, '.nojekyll'), '');
  // Search engines: the sharing image, and with the demo's address, robots.txt and a sitemap
  // of the two home pages.
  fs.copyFileSync(path.join(HERE, '..', 'docs', 'images', 'social-preview.png'), path.join(OUT, 'social-preview.png'));
  if (SITE_URL) {
    fs.writeFileSync(path.join(OUT, 'robots.txt'), `User-agent: *\nAllow: /\n\nSitemap: ${SITE_URL}/sitemap.xml\n`);
    const day = new Date().toISOString().slice(0, 10);
    fs.writeFileSync(path.join(OUT, 'sitemap.xml'), '<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n'
      + [SITE_URL + '/', SITE_URL + '/' + HOMES.en.replace(/\.html$/, '')].map(u => `  <url><loc>${u}</loc><lastmod>${day}</lastmod></url>\n`).join('') + '</urlset>\n');
  }
  // Cloudflare Pages: browsers check every file again (a new build shows at once), the fonts
  // excepted.
  fs.writeFileSync(path.join(OUT, '_headers'), '/*\n  Cache-Control: no-cache\n/data/fonts/*\n  ! Cache-Control\n  Cache-Control: public, max-age=31536000, immutable\n');
  fs.writeFileSync(path.join(OUT, '404.html'), `<!doctype html><meta charset="utf-8"><meta http-equiv="refresh" content="0; url=${'./'}"><title>DevHub · démo</title><a href="./">Démo de DevHub</a>\n`);
  return map;
}

// No public IP address may be left (private Docker addresses are fine), nor the
// machine's own name.
function leakCheck() {
  const bad = [];
  const isPrivate = ip => {
    const [a, b] = ip.split('.').map(Number);
    return a === 10 || a === 0 || a === 127 || (a === 172 && b >= 16 && b < 32) || (a === 192 && b === 168) || (a === 169 && b === 254) || a >= 224;
  };
  const walk = d => fs.readdirSync(d, { withFileTypes: true }).forEach(e => {
    const f = path.join(d, e.name);
    if (e.isDirectory()) return walk(f);
    if (!/\.(html|js|json|css|txt|svg)$/.test(f)) return;
    // The drawings' path data (the GitHub icon has "1.1 2.9.8.1") is numbers, not addresses.
    const s = fs.readFileSync(f, 'utf8').replace(/(\sd=)(["'])[^"']*\2/g, '$1$2$2');
    for (const m of s.matchAll(/(?<![\d.])(\d{1,3}(?:\.\d{1,3}){3})(?![\d.])/g)) {
      const ip = m[1];
      if (ip.split('.').some(n => +n > 255) || isPrivate(ip)) continue;
      // Version numbers next to a "v" or a dash (1.2.3.4) are not addresses.
      const before = s.slice(Math.max(0, m.index - 2), m.index);
      if (/[vV@-]$/.test(before)) continue;
      bad.push(`${path.relative(OUT, f)} : ${ip}`);
    }
    if (hostname && hostname.length > 2 && s.includes(hostname)) bad.push(`${path.relative(OUT, f)} : nom de la machine`);
  });
  walk(OUT);
  if (bad.length) {
    console.error('Adresses ou noms à ne pas publier :\n' + [...new Set(bad)].slice(0, 40).join('\n'));
    process.exit(1);
  }
  log('aucune adresse publique dans la démo');
}

(async () => {
  if (!CODE && !REUSE) throw new Error('--code : le code d\'installation affiché par DevHub');
  const browser = await chromium.launch();
  const ctx = await browser.newContext({ viewport: { width: 1360, height: 900 } });
  // Only DevHub itself (fonts and the terminal's script are DevHub's own files).
  await ctx.route(u => !u.href.startsWith(BASE), r => r.abort());
  const page = await ctx.newPage();
  if (REUSE) {
    await page.goto(BASE + '/login');
    const r = await page.context().request.post(BASE + '/auth/password/login', { data: { password: PASSWORD } });
    if (!r.ok()) throw new Error('connexion : ' + r.status());
  } else {
    await setup(page);
    log('compte créé, MCP prêt');
    await seed(page);
    history();
  }
  log('attente des premières mesures');
  await sleep(+arg('settle', 70) * 1000);
  const cookies = (await ctx.cookies()).map(c => `${c.name}=${c.value}`).join('; ');
  const stats = { fr: await liveStats(cookies, 'fr'), en: await liveStats(cookies, 'en') };
  log('stats :', stats.fr.length, '+', stats.en.length);

  await crawl(ctx, 'fr', ['/', '/menu', '/network', '/projects/new', '/projects/import', '/stacks/new']);
  const urls = [...pages.get('fr').keys()];
  await ctx.addCookies([{ name: 'lang', value: 'en', url: BASE }]);
  await crawl(ctx, 'en', urls);
  // The sign-in page, as someone signed out sees it (the demo's « Déconnexion » leads there).
  for (const lang of ['fr', 'en']) {
    const out = await browser.newContext({ viewport: { width: 1360, height: 900 } });
    await out.route(u => !u.href.startsWith(BASE), r => r.abort());
    if (lang === 'en') await out.addCookies([{ name: 'lang', value: 'en', url: BASE }]);
    const p = await out.newPage();
    const res = await p.goto(BASE + '/login', { waitUntil: 'domcontentloaded' });
    if (res && res.ok()) pages.get(lang).set('/login', { type: 'text/html', body: await res.text(), file: lang === 'en' ? 'en~login.html' : 'login.html' });
    else log('page de connexion :', res && res.status());
    await out.close();
  }
  await browser.close();

  build(stats);
  leakCheck();
  log('démo écrite dans', OUT);
})().catch(e => { console.error(e); process.exit(1); });
