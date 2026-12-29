// Speaks to the assistant's app around the page (MCP Apps, 2026-01-26): JSON-RPC over
// postMessage. `host.start({ result })` once the page is ready, then `host.call(tool, args)`.
const host = (() => {
  const waiting = new Map();
  let last = 0, caps = {}, ctx = {}, on = {};
  const post = (m) => window.parent.postMessage({ jsonrpc: '2.0', ...m }, '*');
  const ask = (method, params) => new Promise((ok, no) => {
    const id = ++last;
    waiting.set(id, { ok, no });
    post({ id, method, params });
  });

  function dress(c) {
    ctx = { ...ctx, ...c };
    const root = document.documentElement;
    if (c.theme) root.dataset.theme = c.theme;
    for (const [k, v] of Object.entries(c.styles?.variables || {})) {
      if (k.startsWith('--') && v) root.style.setProperty(k, v);
    }
    const fonts = c.styles?.css?.fonts;
    if (fonts) {
      let s = document.getElementById('host-fonts');
      if (!s) { s = document.createElement('style'); s.id = 'host-fonts'; document.head.append(s); }
      s.textContent = fonts;
    }
    if (c.displayMode) root.dataset.mode = c.displayMode;
    if (c.locale) root.lang = c.locale;
    const i = c.safeAreaInsets;
    if (i) document.body.style.padding = `${i.top || 0}px ${i.right || 0}px ${i.bottom || 0}px ${i.left || 0}px`;
    on.context?.(ctx);
  }

  window.addEventListener('message', (e) => {
    if (e.source !== window.parent) return;
    const m = e.data;
    if (!m || m.jsonrpc !== '2.0') return;
    if (m.method === undefined) {
      const w = waiting.get(m.id);
      waiting.delete(m.id);
      if (w) m.error ? w.no(new Error(m.error.message || 'error')) : w.ok(m.result);
      return;
    }
    if (m.method === 'ui/notifications/tool-result') on.result?.(m.params || {});
    else if (m.method === 'ui/notifications/host-context-changed') dress(m.params || {});
    else if (m.method === 'ui/resource-teardown') { on.end?.(); post({ id: m.id, result: {} }); }
    else if (m.method === 'ping') post({ id: m.id, result: {} });
    else if (m.id !== undefined) post({ id: m.id, error: { code: -32601, message: 'method not found' } });
  });

  // The app's frame is as tall as the page.
  let sent = '';
  function size() {
    if (ctx.displayMode === 'fullscreen') return;
    const width = Math.ceil(document.documentElement.clientWidth);
    const height = Math.ceil(document.body.getBoundingClientRect().height);
    const now = width + 'x' + height;
    if (now === sent) return;
    sent = now;
    post({ method: 'ui/notifications/size-changed', params: { width, height } });
  }

  return {
    async start(handlers) {
      on = handlers;
      const r = await ask('ui/initialize', {
        protocolVersion: '2026-01-26',
        appInfo: { name: 'devhub', version: '1.0.0' },
        appCapabilities: { availableDisplayModes: handlers.modes || ['inline'] },
      });
      caps = r.hostCapabilities || {};
      dress(r.hostContext || {});
      post({ method: 'ui/notifications/initialized', params: {} });
      size();
      new ResizeObserver(size).observe(document.body);
    },
    // The tool's answer; its text becomes the error when it failed.
    async call(name, args) {
      const r = await ask('tools/call', { name, arguments: args || {} });
      if (r.isError) throw new Error(r.content?.find((c) => c.type === 'text')?.text || name);
      return r;
    },
    // Writes to the assistant, as the person (they may be asked first).
    say: (text) => ask('ui/message', { role: 'user', content: [{ type: 'text', text }] }),
    // What the assistant should know at its next answer, without starting one.
    tell: (text) => ask('ui/update-model-context', { content: [{ type: 'text', text }] }).catch(() => {}),
    can: (mode) => (ctx.availableDisplayModes || []).includes(mode),
    // Full screen or back in the conversation; the app may answer with another mode.
    async show(mode) {
      const r = await ask('ui/request-display-mode', { mode });
      if (r.mode) dress({ displayMode: r.mode });
      sent = '';
      size();
    },
    get full() { return ctx.displayMode === 'fullscreen'; },
    get canCall() { return !!caps.serverTools; },
    get french() { return /^fr\b/i.test(ctx.locale || navigator.language || 'fr'); },
  };
})();
