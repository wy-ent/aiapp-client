<script setup lang="ts">
import { ref } from 'vue';
import { i18n } from '../i18n';
import { copyText } from '../shared/copy';

/**
 * One-click copy chip for runtime feedback text (errors, notices, statuses).
 *
 * Uses `i18n.global.t` directly instead of `useI18n()` so it also works in the
 * admin bundle, which mounts without the i18n plugin.
 */
const props = defineProps<{ text: string }>();
const copied = ref(false);

async function onCopy() {
  const ok = await copyText(props.text);
  if (!ok) return;
  copied.value = true;
  window.setTimeout(() => (copied.value = false), 1500);
}
</script>

<template>
  <button type="button" class="copy-chip" :class="{ copied }" @click.stop="onCopy">
    {{ copied ? i18n.global.t('copied_text') : i18n.global.t('copy_text') }}
  </button>
</template>

<style scoped>
.copy-chip {
  flex-shrink: 0;
  border: 0;
  background: transparent;
  color: #2563eb;
  font-size: 12px;
  line-height: 1.4;
  padding: 0 2px;
  cursor: pointer;
}
.copy-chip:hover {
  text-decoration: underline;
}
.copy-chip.copied {
  color: #059669;
}
</style>
