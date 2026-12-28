import { h } from 'vue';
import { ElMessage } from 'element-plus';
import { i18n } from '../i18n';

/**
 * Copy `text` to the clipboard.
 *
 * Tries the async clipboard API first and falls back to a hidden textarea for
 * WebViews (mobile shells, non-secure origins) that block it.
 */
export async function copyText(text: string): Promise<boolean> {
  const value = String(text ?? '');
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(value);
      return true;
    }
  } catch {
    // fall through to the legacy path
  }
  try {
    const area = document.createElement('textarea');
    area.value = value;
    area.setAttribute('readonly', '');
    area.style.position = 'fixed';
    area.style.top = '-1000px';
    area.style.opacity = '0';
    document.body.appendChild(area);
    area.select();
    const ok = document.execCommand('copy');
    document.body.removeChild(area);
    return ok;
  } catch {
    return false;
  }
}

/** Copy and show a toast ("已复制" / "复制失败"). */
export async function copyWithToast(text: string): Promise<void> {
  const ok = await copyText(text);
  if (ok) ElMessage.success(i18n.global.t('copied_text'));
  else ElMessage.error(i18n.global.t('copy_failed'));
}

/**
 * Error toast that can be copied with one click.
 *
 * Runtime errors (model requests, save failures, admin actions) are long and
 * often needed verbatim in a bug report. The toast keeps the message visible
 * longer and adds a "复制" action that puts the exact text on the clipboard.
 * Styles are inline so the toast looks the same in the admin bundle, which
 * does not load the app stylesheet.
 */
export function errorToast(message: unknown, duration = 6000) {
  const text = String(message ?? '');
  const content = h(
    'div',
    { style: 'display:flex;align-items:flex-start;gap:8px;max-width:420px;' },
    [
      h(
        'span',
        { style: 'flex:1;min-width:0;word-break:break-word;white-space:pre-wrap;' },
        text,
      ),
      h(
        'button',
        {
          type: 'button',
          style:
            'flex-shrink:0;border:0;background:transparent;color:#2563eb;cursor:pointer;' +
            'font-size:12px;line-height:1.4;padding:0;',
          onClick: async (event: MouseEvent) => {
            event.stopPropagation();
            await copyWithToast(text);
          },
        },
        i18n.global.t('copy_text'),
      ),
    ],
  );
  return ElMessage({ type: 'error', message: content, duration, showClose: true });
}
