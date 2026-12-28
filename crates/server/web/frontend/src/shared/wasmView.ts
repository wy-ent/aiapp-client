/**
 * Browser-side runner for `main.wasm` apps (aiapp-html/1).
 *
 * Both UI tracks run the same wasm: `ui.mode = "html"` returns an HTML fragment,
 * `ui.mode = "tree"` returns a UI tree (only self-drawing hosts render it). This module
 * implements the html track in the browser — the wasm is executed by the JS engine, no
 * native host is required.
 *
 * Text bridge (works for MoonBit `wasm-gc`, which has no linear memory):
 *   • output: `aiapp_out_len()` + `aiapp_out_at(i)` → UTF-16 code units
 *   • input:  `aiapp_in_begin(len)` + `aiapp_in_push(unit)`
 * Linear-memory modules (`aiapp_alloc` + exported `memory`) are supported as well.
 */

export interface WasmAction {
  name: string;
  args: Record<string, unknown>;
}

export interface WasmExports {
  aiapp_abi_version?: () => number;
  aiapp_init?: () => number;
  aiapp_on_action?: (ptr: number, len: number) => number;
  aiapp_view?: () => number;
  aiapp_out_ptr?: () => number;
  aiapp_out_len?: () => number;
  aiapp_out_at?: (index: number) => number;
  aiapp_alloc?: (len: number) => number;
  aiapp_in_begin?: (len: number) => void;
  aiapp_in_push?: (unit: number) => void;
  memory?: WebAssembly.Memory;
  [key: string]: unknown;
}

/** Imports required by MoonBit / WASI-built modules, stubbed for view apps. */
function importObject(): WebAssembly.Imports {
  const noop = () => {};
  return {
    spectest: {
      print_char: noop,
      print: noop,
      print_i32: noop,
      print_i64: noop,
      print_f64: noop,
      print_string: noop,
    },
    env: { abort: noop },
    wasi_snapshot_preview1: new Proxy({}, { get: () => noop }),
  };
}

export class WasmViewRunner {
  private instance: WebAssembly.Instance;
  private exports: WasmExports;

  private constructor(instance: WebAssembly.Instance) {
    this.instance = instance;
    this.exports = instance.exports as unknown as WasmExports;
  }

  /** Fetch + instantiate a wasm module; throws when it is not a view app. */
  static async load(url: string): Promise<WasmViewRunner> {
    const bytes = await fetch(url, { credentials: 'include' }).then(async (res) => {
      if (!res.ok) throw new Error(`failed to fetch wasm: HTTP ${res.status}`);
      return res.arrayBuffer();
    });
    const { instance } = await WebAssembly.instantiate(bytes, importObject());
    const runner = new WasmViewRunner(instance);
    if (!runner.hasViewAbi()) {
      throw new Error('module has no aiapp view ABI');
    }
    return runner;
  }

  private has(name: string): boolean {
    return typeof this.exports[name] === 'function';
  }

  hasViewAbi(): boolean {
    return this.has('aiapp_view') && this.has('aiapp_init');
  }

  abiVersion(): number {
    return this.has('aiapp_abi_version') ? Number(this.exports.aiapp_abi_version!()) : 0;
  }

  /** Run `init` + `view`, returning the HTML fragment. */
  mount(): string {
    const rc = Number(this.exports.aiapp_init!());
    if (rc !== 0) throw new Error(`aiapp_init returned ${rc}`);
    return this.render();
  }

  /** Dispatch one action and return the new HTML fragment. */
  dispatch(action: WasmAction): string {
    const payload = JSON.stringify(action);
    const onAction = this.exports.aiapp_on_action;
    if (!onAction) return this.render();
    const memory = this.exports.memory;
    const alloc = this.exports.aiapp_alloc;

    if (memory && alloc) {
      const bytes = new TextEncoder().encode(payload);
      const ptr = Number(alloc(bytes.length));
      if (!ptr) throw new Error('aiapp_alloc failed');
      new Uint8Array(memory.buffer).set(bytes, ptr);
      onAction(ptr, bytes.length);
    } else if (this.has('aiapp_in_begin') && this.has('aiapp_in_push')) {
      const units = payload.length;
      this.exports.aiapp_in_begin!(units);
      for (let i = 0; i < units; i += 1) {
        this.exports.aiapp_in_push!(payload.charCodeAt(i));
      }
      onAction(0, units);
    } else {
      onAction(0, 0);
    }
    return this.render();
  }

  private render(): string {
    const view = this.exports.aiapp_view!;
    const rc = Number(view());
    if (rc !== 0) throw new Error(`aiapp_view returned ${rc}`);
    return this.readOutput();
  }

  private readOutput(): string {
    const memory = this.exports.memory;
    const outPtr = this.exports.aiapp_out_ptr;
    const outLen = this.exports.aiapp_out_len;
    if (!outLen) throw new Error('module does not export aiapp_out_len');

    const len = Number(outLen());
    if (len < 0) throw new Error(`invalid output length ${len}`);

    // 1) linear-memory modules: UTF-8 at out_ptr
    if (memory && outPtr) {
      const ptr = Number(outPtr());
      const bytes = new Uint8Array(memory.buffer, ptr, len);
      return new TextDecoder().decode(bytes);
    }

    // 2) wasm-gc modules: UTF-16 code units via out_at
    const outAt = this.exports.aiapp_out_at;
    if (outAt) {
      const units = new Uint16Array(len);
      for (let i = 0; i < len; i += 1) units[i] = Number(outAt(i)) & 0xffff;
      return new TextDecoder('utf-16le').decode(units);
    }

    throw new Error('module does not expose a readable output buffer');
  }
}

/** Keep the live runner for the currently open app (one app at a time in the shell). */
let active: { id: string; runner: WasmViewRunner } | null = null;

export function setActiveRunner(id: string, runner: WasmViewRunner) {
  active = { id, runner };
}

export function clearActiveRunner() {
  active = null;
}

export function activeRunner(id: string): WasmViewRunner | null {
  return active && active.id === id ? active.runner : null;
}

/** Host bootstrap injected into the sandboxed iframe: forwards `data-action` clicks. */
export const ACTION_BRIDGE = `
<script>
(function () {
  document.addEventListener('click', function (event) {
    var el = event.target && event.target.closest ? event.target.closest('[data-action]') : null;
    if (!el) return;
    event.preventDefault();
    var args = {};
    try { args = JSON.parse(el.getAttribute('data-args') || '{}') || {}; } catch (_) {}
    parent.postMessage({ type: 'aiapp:action', name: el.getAttribute('data-action'), args: args }, '*');
  }, true);
})();
</script>`;

/**
 * Host-managed storage inside the sandboxed iframe.
 *
 * The iframe runs in an opaque origin, so the real `localStorage` is unavailable. We inject a
 * synchronous shim preloaded with the app's saved data; writes are forwarded to the host, which
 * persists them per app (and per signed-in user) and replays them on the next open.
 */
const STORAGE_BRIDGE = `
<script>
(function () {
  var data = Object.assign({}, window.__aiappData || {});
  function post(op, key, value) {
    try { parent.postMessage({ type: 'aiapp:storage', op: op, key: key, value: value }, '*'); } catch (_) {}
  }
  var shim = {
    getItem: function (k) { return Object.prototype.hasOwnProperty.call(data, k) ? data[k] : null; },
    setItem: function (k, v) { data[String(k)] = String(v); post('set', String(k), String(v)); },
    removeItem: function (k) { delete data[String(k)]; post('remove', String(k)); },
    clear: function () { data = {}; post('clear'); },
    key: function (i) { return Object.keys(data)[i] || null; }
  };
  Object.defineProperty(shim, 'length', { get: function () { return Object.keys(data).length; } });
  try {
    Object.defineProperty(window, 'localStorage', { configurable: true, get: function () { return shim; } });
  } catch (_) {
    try { window.localStorage = shim; } catch (_) {}
  }
  window.aiapp = {
    storage: {
      get: function (k) { return Promise.resolve(shim.getItem(k)); },
      set: function (k, v) { shim.setItem(k, v); return Promise.resolve(); },
      remove: function (k) { shim.removeItem(k); return Promise.resolve(); },
      all: function () { return Promise.resolve(Object.assign({}, data)); }
    }
  };
})();
</script>`;

function dataScript(data: Record<string, string>): string {
  const json = JSON.stringify(data).replace(/</g, '\\u003c');
  return `<script>window.__aiappData=${json};</script>`;
}

/**
 * Host-mediated file picker.
 *
 * `<input type="file">` can be inert inside a sandboxed iframe (opaque origin / WKWebView), which
 * shows up as "clicking upload does nothing". The host opens the picker in the top document and
 * hands the file back; the app sees a normal `change` event with `input.files` populated.
 */
const FILE_BRIDGE = `
<script>
(function () {
  if (window.parent === window) return;
  var seq = 0, pending = {};
  function decode(d) {
    if (d.buffer instanceof ArrayBuffer) return new Uint8Array(d.buffer);
    if (!d.data) return new Uint8Array(0);
    var bin = atob(d.data), out = new Uint8Array(bin.length);
    for (var i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  }
  function request(input) {
    var id = 'f' + (++seq) + Date.now();
    pending[id] = input;
    parent.postMessage({ type: 'aiapp:file-pick', id: id, accept: input.accept || '', multiple: !!input.multiple }, '*');
  }
  var nativeClick = HTMLInputElement.prototype.click;
  HTMLInputElement.prototype.click = function () {
    if (this.type === 'file') { request(this); return; }
    return nativeClick.apply(this, arguments);
  };
  document.addEventListener('click', function (e) {
    var el = e.target;
    if (el && el.tagName === 'INPUT' && el.type === 'file') { e.preventDefault(); request(el); }
  }, true);
  window.addEventListener('message', function (e) {
    if (e.source !== window.parent) return;
    var d = e.data || {};
    if (d.type !== 'aiapp:file-picked' || !pending[d.id]) return;
    var input = pending[d.id]; delete pending[d.id];
    var bytes = decode(d);
    var file;
    try { file = new File([bytes], d.name || 'file', { type: d.mime || '' }); }
    catch (_) { file = new Blob([bytes], { type: d.mime || '' }); }
    var attached = false;
    try { var dt = new DataTransfer(); dt.items.add(file); input.files = dt.files; attached = true; } catch (_) {}
    if (!attached) { try { Object.defineProperty(input, 'files', { value: [file], configurable: true }); } catch (_) {} }
    try { input.dispatchEvent(new Event('change', { bubbles: true })); } catch (_) {}
  });
})();
</script>`;

/** Wrap an HTML fragment into a sandbox-ready document. */
export function wrapFragment(fragment: string, data: Record<string, string> = {}): string {
  return `<!DOCTYPE html><html><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<style>body{margin:0;padding:16px;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',system-ui,sans-serif;color:#111;background:#fff}</style>
${dataScript(data)}${STORAGE_BRIDGE}${ACTION_BRIDGE}${FILE_BRIDGE}</head><body>${fragment}</body></html>`;
}

/**
 * Inject the host bridges into a full HTML document produced by the app generator.
 *
 * Only the storage shim is injected here: generated HTML apps run their own JavaScript, and
 * the action bridge intercepts `[data-action]` clicks (preventDefault), which would swallow
 * ordinary buttons such as `<label data-action="…"><input type="file" /></label>` uploads.
 * The action bridge belongs to wasm apps only (`wrapFragment`).
 */
export function prepareHtml(html: string, data: Record<string, string> = {}): string {
  const bridge = `${dataScript(data)}${STORAGE_BRIDGE}${FILE_BRIDGE}`;
  if (/<head[^>]*>/i.test(html)) {
    return html.replace(/<head[^>]*>/i, (tag) => `${tag}\n${bridge}`);
  }
  if (/<html[^>]*>/i.test(html)) {
    return html.replace(/<html[^>]*>/i, (tag) => `${tag}<head>${bridge}</head>`);
  }
  return wrapFragment(html, data);
}
