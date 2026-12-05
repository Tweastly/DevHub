// Takes the README's screenshots from a built demo (demo/build.js), in French or English.
//
//   python3 -m http.server 8090 -d <demo-site> &
//   node demo/screenshots.js --url http://127.0.0.1:8090 --lang en --out docs/images/en
//   node demo/screenshots.js --url http://127.0.0.1:8090 --lang fr --out docs/images
//
// Dark theme, 1440×900; mobile.png puts three phone screens side by side. The demo's
// badge is hidden. In English, the names and descriptions of the made-up projects are
// shown in English too (they are French in the demo), and docs/images/social-preview.png
// (the repository's social preview) is made from the overview.
'use strict';
const fs = require('fs');
const path = require('path');
const { chromium } = require('playwright');

const arg = (k, d) => { const i = process.argv.indexOf('--' + k); return i > 0 ? process.argv[i + 1] : d; };
const BASE = arg('url', 'http://127.0.0.1:8090').replace(/\/$/, '');
const LANG = arg('lang', 'en');
const OUT = path.resolve(arg('out', LANG === 'en' ? 'docs/images/en' : 'docs/images'));
const sleep = ms => new Promise(r => setTimeout(r, ms));

const page = name => `${BASE}/${LANG === 'en' ? 'en~' : ''}${name}.html`;

// Desktop screenshots: file name → demo page (and what to do before the shot).
const SHOTS = [
  ['vue-ensemble', 'index'],
  ['projets', 'projects'],
  ['projet-plusieurs-conteneurs', 'stacks~boutique'],
  ['projet-reseau', 'stacks~boutique~network'],
  ['fichiers', 'projects~vitrine~files', async p => {
    await p.locator('.frow .n a', { hasText: /^index\.html$/ }).evaluate(a => a.click());
    await p.waitForLoadState('networkidle');
    await sleep(800);
  }],
  ['terminal', 'projects~bot-discord~terminal', async p => {
    await p.locator('#shell > summary').evaluate(e => e.click());
    await p.locator('.xterm-helper-textarea').waitFor({ state: 'attached' });
    await sleep(1200);
    for (const cmd of ['whoami', 'ls -la', 'ps', 'df -h /workspace']) {
      await p.locator('.xterm-helper-textarea').pressSequentially(cmd + '\r', { delay: 15 });
      await sleep(300);
    }
    await p.evaluate(() => window.scrollTo(0, document.body.scrollHeight));
  }],
  ['reseau', 'network', async p => {
    await p.locator('a[href*="network~"]', { hasText: 'Boutique' }).first().evaluate(a => a.click());
    await p.waitForLoadState('networkidle');
    await sleep(800);
  }],
  ['nouveau-projet', 'projects~new'],
  ['projet-apercu', 'projects~vitrine'],
  ['assistants-ia', 'ia'],
];
const PHONES = ['index', 'stacks~boutique', 'projects~vitrine'];

// The made-up projects, in English (user-given text is never translated by DevHub).
const NAMES_EN = [
  ['Front nginx, API Node.js, PostgreSQL et Redis.', 'nginx front end, Node.js API, PostgreSQL and Redis.'],
  ["Le site public de l'entreprise.", "The company's public website."],
  ['Bot Python du serveur Discord de la communauté.', "Python bot for the community's Discord server."],
  ['Base PostgreSQL des statistiques de visite.', 'PostgreSQL database for visit statistics.'],
  ["L'ancienne version du site, gardée à l'arrêt.", 'The old version of the site, kept stopped.'],
  // DevHub's dictionary already turned "site public" around.
  ["Le public site de l'entreprise.", "The company's public website."],
  ['Site vitrine', 'Company site'],
  ['Bot Discord', 'Discord bot'],
  ['Analytique', 'Analytics'],
  ['Boutique', 'Shop'],
];

const SOCIAL = (shot, sans, mono) => `<!doctype html><meta charset="utf-8"><style>
@font-face { font-family: S; src: url(data:font/woff2;base64,${sans}); font-weight: 400 600; }
@font-face { font-family: M; src: url(data:font/woff2;base64,${mono}); }
* { box-sizing: border-box; margin: 0; }
body { width: 1280px; height: 640px; overflow: hidden; background: #121211; color: #f2f1ed; font-family: S, sans-serif;
  background-image: radial-gradient(#2a2926 1px, transparent 1px); background-size: 22px 22px; position: relative; }
.l { position: absolute; left: 72px; top: 92px; width: 560px; }
.b { display: flex; align-items: center; gap: 16px; font-size: 64px; font-weight: 600; letter-spacing: -1.5px; }
.b svg { width: 64px; height: 64px; color: #e07a3f; }
h2 { margin-top: 26px; font-size: 34px; line-height: 1.22; font-weight: 500; letter-spacing: -.4px; }
h2 em { font-style: normal; color: #e8935f; }
ul { list-style: none; padding: 0; margin-top: 30px; display: flex; flex-wrap: wrap; gap: 10px; }
li { padding: 8px 14px; border: 1px solid #3a3935; border-radius: 999px; font-size: 19px; color: #d6d4cd; background: #1a1917; }
code { display: block; margin-top: 36px; padding: 14px 18px; border: 1px solid #3a3935; border-radius: 10px; background: #0c0c0b;
  font: 15.5px M, monospace; color: #d6d4cd; white-space: nowrap; }
code b { color: #e8935f; font-weight: 400; }
.s { position: absolute; left: 680px; top: 70px; width: 900px; border-radius: 14px; border: 1px solid #3a3935;
  box-shadow: 0 30px 80px rgba(0,0,0,.55); overflow: hidden; }
.s img { display: block; width: 100%; }
</style><body>
<div class="l">
  <div class="b"><svg viewBox="0 0 24 24">${CONE}</svg>DevHub</div>
  <h2>Your own project host, on your VPS, <em>in one command.</em></h2>
  <ul><li>100% Docker</li><li>Private by default</li><li>Automatic HTTPS</li><li>MCP for Claude</li></ul>
  <code><b>$</b> docker run … ghcr.io/tweastly/devhub</code>
</div>
<div class="s"><img src="data:image/png;base64,${shot}"></div>
</body>`;
const CONE = '<path d="M10.1 2h3.8l5.6 16H4.5z" fill="currentColor"/><path d="M8.3 8h7.4l.8 2.3H7.5zM6.6 13h10.8l.8 2.3H5.8z" fill="#fff"/><rect x="2.5" y="18" width="19" height="3.2" rx="1.2" fill="currentColor"/>';

async function prepare(p) {
  await p.addStyleTag({ content: '#demo-badge,#demo-toast{display:none!important}' });
  if (LANG === 'en') {
    await p.evaluate(pairs => {
      const swap = s => { for (const [fr, en] of pairs) s = s.split(fr).join(en); return s; };
      const walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
      for (let n; (n = walk.nextNode());) {
        // Text inside code (identifiers, addresses) stays as it is.
        if (n.parentElement.closest('code,pre,.mono,textarea,.xterm')) continue;
        const v = swap(n.nodeValue);
        if (v !== n.nodeValue) n.nodeValue = v;
      }
      for (const el of document.querySelectorAll('[title],[aria-label],[alt]'))
        for (const a of ['title', 'aria-label', 'alt']) if (el.hasAttribute(a)) el.setAttribute(a, swap(el.getAttribute(a)));
    }, NAMES_EN);
  }
  // Away from the side menu, which opens on hover.
  await p.mouse.move(900, 450);
  await sleep(600);
}

(async () => {
  fs.mkdirSync(OUT, { recursive: true });
  const browser = await chromium.launch();
  const desk = await browser.newContext({ viewport: { width: 1440, height: 900 }, colorScheme: 'dark', locale: LANG });
  for (const [file, name, before] of SHOTS) {
    const p = await desk.newPage();
    await p.goto(page(name), { waitUntil: 'networkidle' });
    await sleep(1200);
    if (before) await before(p);
    await prepare(p);
    await p.screenshot({ path: path.join(OUT, file + '.png') });
    console.log('[shots]', file);
    await p.close();
  }

  // Three phones side by side.
  const phone = await browser.newContext({ viewport: { width: 390, height: 664 }, deviceScaleFactor: 1.5, colorScheme: 'dark', locale: LANG, isMobile: true, hasTouch: true });
  const shots = [];
  for (const name of PHONES) {
    const p = await phone.newPage();
    await p.goto(page(name), { waitUntil: 'networkidle' });
    await sleep(1200);
    await prepare(p);
    shots.push((await p.screenshot()).toString('base64'));
    await p.close();
  }
  const board = await browser.newPage({ viewport: { width: 1875, height: 996 } });
  await board.setContent(`<body style="margin:0;background:transparent;display:flex;gap:60px">${
    shots.map(s => `<img src="data:image/png;base64,${s}" style="width:585px;height:996px;border-radius:32px;display:block">`).join('')}</body>`);
  await board.screenshot({ path: path.join(OUT, 'mobile.png'), omitBackground: true });
  console.log('[shots] mobile');

  // The repository's social preview (GitHub › Settings › Social preview), 1280×640.
  if (LANG === 'en') {
    const shot = fs.readFileSync(path.join(OUT, 'vue-ensemble.png')).toString('base64');
    const font = f => fs.readFileSync(path.join(__dirname, '..', 'assets', 'fonts', f)).toString('base64');
    const card = await browser.newPage({ viewport: { width: 1280, height: 640 } });
    await card.setContent(SOCIAL(shot, font('instrument-sans-latin.woff2'), font('jetbrains-mono-latin.woff2')));
    await card.evaluate(() => document.fonts.ready);
    await card.screenshot({ path: path.join(OUT, '..', 'social-preview.png') });
    console.log('[shots] social-preview');
  }
  await browser.close();
})().catch(e => { console.error(e); process.exit(1); });
