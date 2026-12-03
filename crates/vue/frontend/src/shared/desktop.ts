/**
 * Desktop shell helpers (Tauri 2).
 *
 * Two directions of control:
 *   • shell → native: `openAppWindow()` opens (or focuses) the native window that runs one app;
 *   • web → desktop: `deepLink()` / `launchApp()` fire `aiapp://open?app=<id>` so the browser
 *     market can start an app installed in the desktop client.
 *
 * The native side is `src-tauri/src/windows.rs`; window labels are `app-<id>` on both sides.
 */

export interface AppBoot {
  /** App id this window was created for; absent for the shell window. */
  app?: string;
  /** Backend the shell was talking to (kept stable for the app window). */
  backend?: string;
  /** UI language of the shell at launch time. */
  lang?: string;
}

interface TauriWindowHandle {
  label?: string;
}

interface TauriGlobal {
  /** Tauri 1 style (kept for older builds). */
  invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
  /** Tauri 2 style. */
  core?: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> };
  window?: { getCurrentWindow?: () => TauriWindowHandle };
}

declare global {
  interface Window {
    __TAURI__?: TauriGlobal;
    __AIAPP_BOOT__?: AppBoot;
  }
}

/** Boot payload injected by `open_app_window` before the page loads. */
export function readBoot(): AppBoot | null {
  if (typeof window === 'undefined') return null;
  return window.__AIAPP_BOOT__ || null;
}

/** True when the UI runs inside the Tauri shell (desktop / mobile), not a plain browser. */
export function isDesktop(): boolean {
  if (typeof window === 'undefined') return false;
  const tauri = window.__TAURI__;
  return !!tauri && !!(tauri.core?.invoke || tauri.invoke);
}

export async function invoke<T = unknown>(
  cmd: string,
  args?: Record<string, unknown>,
): Promise<T> {
  const tauri = typeof window === 'undefined' ? undefined : window.__TAURI__;
  const call = tauri?.core?.invoke || tauri?.invoke;
  if (!call) throw new Error('not running inside the desktop app');
  return (await call(cmd, args)) as T;
}

/** Label of the current native window (`main` or `app-<id>`). */
export function currentWindowLabel(): string {
  try {
    return window.__TAURI__?.window?.getCurrentWindow?.().label || '';
  } catch {
    return '';
  }
}

/**
 * Backend handed to the shell by its launcher (`AIAPP_BACKEND_URL`), if any.
 * A packaged shell has no meaningful page origin, so this replaces origin guessing.
 */
export async function defaultBackend(): Promise<string> {
  try {
    return ((await invoke<string | null>('default_backend')) || '').trim();
  } catch {
    return '';
  }
}

/** Open a local file with the OS default application (desktop only). */
export async function openLocalPath(path: string): Promise<void> {
  await invoke('open_path', { path });
}

export interface DesktopLaunchOptions {
  title?: string;
  backend?: string;
  lang?: string;
}

/** Open one app in its own native window; focuses the window when it is already open. */
export async function openAppWindow(
  appId: string,
  opts: DesktopLaunchOptions = {},
): Promise<void> {
  await invoke('open_app_window', {
    appId,
    title: opts.title ?? null,
    backend: opts.backend ?? null,
    lang: opts.lang ?? null,
  });
}

/** Close every native mini-app window (used when switching personal/org context). */
export async function closeAppWindows(): Promise<void> {
  if (!isDesktop()) return;
  try {
    await invoke('close_app_windows');
  } catch {
    // Cosmetic / best effort.
  }
}

/** Draw a rounded-square app icon on a canvas and return it as PNG bytes. */
function appIconPng(name: string): Promise<Uint8Array | null> {
  return new Promise((resolve) => {
    try {
      const size = 512;
      const canvas = document.createElement('canvas');
      canvas.width = size;
      canvas.height = size;
      const ctx = canvas.getContext('2d');
      if (!ctx) {
        resolve(null);
        return;
      }
      let hash = 0;
      for (const ch of name) hash = (hash * 31 + (ch.codePointAt(0) ?? 0)) >>> 0;
      const hue = hash % 360;
      ctx.fillStyle = `hsl(${hue} 68% 52%)`;
      const r = 96;
      ctx.beginPath();
      ctx.moveTo(r, 0);
      ctx.arcTo(size, 0, size, size, r);
      ctx.arcTo(size, size, 0, size, r);
      ctx.arcTo(0, size, 0, 0, r);
      ctx.arcTo(0, 0, size, 0, r);
      ctx.closePath();
      ctx.fill();
      ctx.fillStyle = '#fff';
      ctx.font = '600 260px -apple-system, "PingFang SC", sans-serif';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      const initial = Array.from(name.trim())[0]?.toUpperCase() || 'A';
      ctx.fillText(initial, size / 2, size / 2 + 8);
      canvas.toBlob((blob) => {
        if (!blob) {
          resolve(null);
          return;
        }
        blob
          .arrayBuffer()
          .then((buf) => resolve(new Uint8Array(buf)))
          .catch(() => resolve(null));
      }, 'image/png');
    } catch {
      resolve(null);
    }
  });
}

/**
 * Make the macOS Dock icon follow the focused mini app.
 *
 * macOS gives one process a single Dock icon, so the shell swaps that icon instead of
 * pretending each window is a separate application.
 */
export async function setAppDockIcon(name: string): Promise<void> {
  if (!isDesktop()) return;
  try {
    const bytes = await appIconPng(name);
    await invoke('set_dock_icon', { data: bytes ? Array.from(bytes) : null });
  } catch {
    // Cosmetic only: never break app startup because of the Dock icon.
  }
}

/** Restore the shell's default Dock icon (called when the shell window is focused). */
export async function resetAppDockIcon(): Promise<void> {
  if (!isDesktop()) return;
  try {
    await invoke('set_dock_icon', { data: null });
  } catch {
    // Cosmetic only.
  }
}

/** Deep link understood by the desktop client. */
export function deepLink(
  appId: string,
  opts: { backend?: string; lang?: string } = {},
): string {
  const params = new URLSearchParams({ app: appId });
  if (opts.backend) params.set('backend', opts.backend);
  if (opts.lang) params.set('lang', opts.lang);
  return `aiapp://open?${params.toString()}`;
}

/**
 * Ask the desktop client to open one app.
 *
 * Desktop: opens the native window directly.
 * Web: fires the `aiapp://` scheme; returns `false` when the browser found no handler
 * (the caller then offers the link instead of pretending it worked).
 */
export async function launchApp(appId: string, opts: DesktopLaunchOptions = {}): Promise<boolean> {
  if (isDesktop()) {
    await openAppWindow(appId, opts);
    return true;
  }

  let focused = false;
  const onBlur = () => {
    focused = true;
  };
  window.addEventListener('blur', onBlur, { once: true });
  try {
    window.location.href = deepLink(appId, opts);
  } catch {
    // Some browsers throw on unknown schemes; the focus check below reports the outcome.
  }
  await new Promise((resolve) => window.setTimeout(resolve, 1500));
  window.removeEventListener('blur', onBlur);
  return focused;
}
