// The demo's runtime, loaded before app.js on every page (demo/build.js): pages and data
// come from the recorded files, nothing is ever sent, every action says it is a demo.
(() => {
  'use strict';
  const MAP = window.DEMO_MAP || { fr: {}, en: {} };
  const STATS = window.DEMO_STATS || {};
  const en = () => document.documentElement.lang === 'en';
  const T = {
    off: ['Démo en lecture seule : rien n\'est modifié.', 'Read-only demo: nothing is changed.'],
    page: ['Cette page n\'est pas dans la démo.', 'This page is not part of the demo.'],
    badge: ['Démo · lecture seule', 'Demo · read-only'],
    sub: ['Données factices', 'Fake data'],
    gh: ['Installer DevHub', 'Install DevHub'],
  };
  const t = k => T[k][en() ? 1 : 0];
  const dir = new URL('.', location.href);
  const realFetch = window.fetch.bind(window);

  // A URL of DevHub ("/projects/x") -> the recorded file, or null.
  const virt = u => {
    const x = new URL(u, location.href);
    if (x.origin !== location.origin || x.pathname.startsWith(dir.pathname)) return null;
    return x.pathname + x.search;
  };
  const fileOf = v => {
    const f = (en() && MAP.en[v]) || MAP.fr[v];
    return f ? new URL(f, dir).href : null;
  };

  let toastTimer;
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
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => el.classList.remove('on'), 2600);
  }

  // ---------- Requests ----------
  window.fetch = async (input, init = {}) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    const method = (init.method || (input && input.method) || 'GET').toUpperCase();
    const v = virt(url);
    if (v === null) return realFetch(input, init);
    if (v.startsWith('/_health')) return new Response('ok', { headers: { 'x-devhub-boot': 'demo' } });
    if (method !== 'GET') { say(t('off')); return new Response('', { status: 204 }); }
    const f = fileOf(v);
    if (f) return realFetch(f);
    return new Response('', { status: 404, headers: { 'content-type': 'text/plain' } });
  };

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
        const list = STATS[en() ? 'en' : 'fr'] || STATS.fr || [];
        if (v.startsWith('/live/stats') && list.length) {
          let i = 0;
          const tick = () => {
            const e = new MessageEvent('stats', { data: list[i++ % list.length] });
            this.dispatchEvent(e);
          };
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
        this.out((en() ? '\x1b[2mRead-only demo: commands are not run.\x1b[0m' : '\x1b[2mDémo en lecture seule : les commandes ne sont pas lancées.\x1b[0m') + '\r\n' + this.prompt);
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
          const out = cmd in answers ? answers[cmd] : (en() ? `demo: '${cmd}' was not run (read-only)` : `démo : « ${cmd} » n'a pas été lancé (lecture seule)`);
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
  // Before app.js (capture on window): no form is ever sent.
  addEventListener('submit', e => {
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
    const b = document.createElement('a');
    b.id = 'demo-badge';
    // The README is in English, its French version beside it.
    b.href = en() ? 'https://github.com/Tweastly/DevHub#-install' : 'https://github.com/Tweastly/DevHub/blob/main/README.fr.md#-installation';
    b.target = '_blank';
    b.rel = 'noopener';
    b.innerHTML = '<span class="dot"></span><span><b></b><small></small></span><span class="go"></span>';
    b.querySelector('b').textContent = t('badge');
    b.querySelector('small').textContent = t('sub');
    b.querySelector('.go').textContent = t('gh') + ' ↗';
    document.body.append(b);
  }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', badge); else badge();
})();
