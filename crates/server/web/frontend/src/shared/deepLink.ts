/**
 * Web → desktop-client hand-off.
 *
 * The browser never runs a native-capability app itself: it fires the `aiapp://open` scheme
 * and lets the installed desktop client do the work. Nothing here talks to a shell API, so
 * the same code runs in every browser.
 */

export interface AppLaunchOptions {
  backend?: string;
  lang?: string;
}

/** Deep link understood by the desktop client. */
export function deepLink(appId: string, opts: AppLaunchOptions = {}): string {
  const params = new URLSearchParams({ app: appId });
  if (opts.backend) params.set('backend', opts.backend);
  if (opts.lang) params.set('lang', opts.lang);
  return `aiapp://open?${params.toString()}`;
}

/**
 * Ask the desktop client to open one app.
 *
 * Returns `true` when the browser handed the scheme off (the tab lost focus), `false` when
 * nothing handled it — the caller then shows the link instead of pretending it worked.
 */
export async function launchApp(appId: string, opts: AppLaunchOptions = {}): Promise<boolean> {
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
