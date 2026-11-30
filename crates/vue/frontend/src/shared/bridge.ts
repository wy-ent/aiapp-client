/**
 * HostApi bridge — the JS side of `aiapp-render::host_api::HostApi`.
 *
 * One contract, two adapters, three shipping targets:
 *   • desktop (Tauri 2, macOS/Windows/Linux) → Tauri IPC commands (native storage/notification)
 *   • mobile  (Tauri 2, iOS/Android)         → the same Tauri IPC path (same shell, same code)
 *   • web     (plain browser / static host)  → browser Web APIs (localStorage / Notification / fetch)
 *
 * UI code only talks to `bridge`; it never branches on the platform.
 */

import { invoke as tauriInvoke, isDesktop } from './desktop';

declare global {
  interface Window {
    __aiapp_bridge?: HostBridge;
  }
}

export interface HostBridge {
  readonly isDesktop: boolean;
  storage_set(key: string, value: unknown): Promise<void>;
  storage_get(key: string): Promise<Uint8Array | null>;
  storage_delete(key: string): Promise<void>;
  show_notification(title: string, body: string): Promise<void>;
  log(level: string, message: string): void;
  http_request(
    url: string,
    method?: string,
    headers?: Record<string, string>,
    body?: unknown,
  ): Promise<{ status: number; body: Uint8Array }>;
  get_location(): Promise<{ lat: number; lon: number }>;
  platform(): Promise<string>;
  renderer_mode(): Promise<string>;
}

const LS_PREFIX = 'aiapp:';
const hasTauri = isDesktop();

// ---- byte helpers (native storage speaks Vec<u8>) ----

export function toBytes(value: unknown): Uint8Array {
  if (value == null) return new Uint8Array(0);
  if (value instanceof Uint8Array) return value;
  if (value instanceof ArrayBuffer) return new Uint8Array(value);
  if (Array.isArray(value)) return Uint8Array.from(value as number[]);
  if (typeof value === 'string') return new TextEncoder().encode(value);
  return new Uint8Array(0);
}

function toBase64(bytes: Uint8Array): string {
  let bin = '';
  for (let i = 0; i < bytes.length; i += 1) bin += String.fromCharCode(bytes[i]);
  return btoa(bin);
}

function fromBase64(b64: string): Uint8Array {
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i += 1) bytes[i] = bin.charCodeAt(i);
  return bytes;
}

// ---- adapter: desktop + mobile (Tauri 2 IPC) ----

function tauriAdapter(): HostBridge {
  const invoke = tauriInvoke;
  return {
    isDesktop: true,
    async storage_set(key, value) {
      await invoke('storage_set', { key, value: Array.from(toBytes(value)) });
    },
    async storage_get(key) {
      const raw = await invoke('storage_get', { key });
      return raw == null ? null : Uint8Array.from(raw as number[]);
    },
    async storage_delete(key) {
      await invoke('storage_delete', { key });
    },
    async show_notification(title, body) {
      await invoke('show_notification', { title, body });
    },
    log(level, message) {
      void invoke('log', { level, message });
    },
    async platform() {
      return (await invoke('platform')) as string;
    },
    async renderer_mode() {
      return (await invoke('renderer_mode')) as string;
    },
  };
}

// ---- adapter: web (plain browser) ----

function webAdapter(): HostBridge {
  return {
    isDesktop: false,
    async storage_set(key, value) {
      localStorage.setItem(LS_PREFIX + key, toBase64(toBytes(value)));
    },
    async storage_get(key) {
      const raw = localStorage.getItem(LS_PREFIX + key);
      return raw == null ? null : fromBase64(raw);
    },
    async storage_delete(key) {
      localStorage.removeItem(LS_PREFIX + key);
    },
    async show_notification(title, body) {
      if ('Notification' in window && Notification.permission === 'granted') {
        new Notification(title, { body });
      } else {
        console.info(`[aiapp:notification] ${title}: ${body}`);
      }
    },
    log(level, message) {
      const fn = (console as unknown as Record<string, (...a: unknown[]) => void>)[level];
      (fn || console.log)(`[aiapp:${level}] ${message}`);
    },
    async platform() {
      return 'web';
    },
    async renderer_mode() {
      return 'webview';
    },
  };
}

// ---- shared: network + location (the WebView provides both on every target) ----

const shared = {
  async http_request(
    url: string,
    method = 'GET',
    headers: Record<string, string> = {},
    body?: unknown,
  ): Promise<{ status: number; body: Uint8Array }> {
    const res = await fetch(url, {
      method,
      headers,
      body: body == null ? undefined : toBytes(body),
    });
    return { status: res.status, body: new Uint8Array(await res.arrayBuffer()) };
  },
  async get_location(): Promise<{ lat: number; lon: number }> {
    if (!('geolocation' in navigator)) throw new Error('location is not supported on this platform');
    return await new Promise((resolve, reject) => {
      navigator.geolocation.getCurrentPosition(
        (pos) => resolve({ lat: pos.coords.latitude, lon: pos.coords.longitude }),
        (err) => reject(err),
      );
    });
  },
};

export const bridge: HostBridge = Object.assign({}, hasTauri ? tauriAdapter() : webAdapter(), shared);

// Legacy alias used by injected app pages (`window.__aiapp_bridge.storage_get(...)`).
if (typeof window !== 'undefined') window.__aiapp_bridge = bridge;
