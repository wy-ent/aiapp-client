/**
 * Host side of the sandboxed app iframe.
 *
 * Both the in-shell runner and the per-app window receive the same messages from the app:
 *   • `aiapp:action`  — a `data-action` click (wasm apps), forwarded to the running instance;
 *   • `aiapp:storage` — a storage write, persisted by the host for this app / user.
 *
 * Keeping it in one composable means the shell and the standalone window cannot drift apart.
 */

import { onMounted, onUnmounted, type Ref } from 'vue';
import { useAppStore } from '../stores/app';

interface AppMessage {
  type?: string;
  name?: string;
  args?: Record<string, unknown>;
  op?: string;
  key?: string;
  value?: string;
  /** File picker request (`aiapp:file-pick`). */
  id?: string;
  accept?: string;
  multiple?: boolean;
}

/**
 * Open the real file picker in the top document and hand the chosen file back to the app.
 *
 * Sandboxed iframes (opaque origin) and WKWebView can silently ignore `<input type="file">`,
 * which makes upload buttons look dead. The host owns the picker, so the behavior is the same
 * in every browser and in the desktop shell.
 */
async function forwardFilePick(frame: HTMLIFrameElement, msg: AppMessage) {
  const target = frame.contentWindow;
  if (!target || !msg.id) return;
  const input = document.createElement('input');
  input.type = 'file';
  if (msg.accept) input.accept = msg.accept;
  input.multiple = !!msg.multiple;
  input.style.cssText = 'position:fixed;left:-9999px;top:0;width:1px;height:1px;opacity:0';
  document.body.appendChild(input);
  input.addEventListener(
    'change',
    async () => {
      const file = input.files?.[0];
      input.remove();
      if (!file) return;
      try {
        const bytes = new Uint8Array(await file.arrayBuffer());
        target.postMessage(
          {
            type: 'aiapp:file-picked',
            id: msg.id,
            name: file.name,
            mime: file.type,
            buffer: bytes.buffer,
          },
          '*',
          [bytes.buffer],
        );
      } catch {
        target.postMessage(
          { type: 'aiapp:file-picked', id: msg.id, name: file.name, mime: file.type, data: '' },
          '*',
        );
      }
    },
    { once: true },
  );
  // The picker cannot tell us when it was cancelled; clean up eventually.
  window.setTimeout(() => input.remove(), 3 * 60 * 1000);
  input.click();
}

export function useRunnerHost(
  frame: Ref<HTMLIFrameElement | null>,
  store: ReturnType<typeof useAppStore>,
) {
  function onMessage(event: MessageEvent) {
    const data = event.data as AppMessage | null;
    if (!data || !frame.value || event.source !== frame.value.contentWindow) return;
    if (data.type === 'aiapp:action' && data.name) {
      store.dispatchAction(data.name, data.args || {});
    } else if (data.type === 'aiapp:storage' && data.op) {
      store.applyStorageEvent(data.op, data.key, data.value);
    } else if (data.type === 'aiapp:file-pick' && data.id) {
      void forwardFilePick(frame.value, data);
    }
  }

  onMounted(() => window.addEventListener('message', onMessage));
  onUnmounted(() => window.removeEventListener('message', onMessage));
}
