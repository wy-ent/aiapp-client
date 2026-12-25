<script setup lang="ts">
/**
 * Standalone app window.
 *
 * One mini app per native window: the shell opens `app-<id>` windows with the app id in the
 * boot payload, and this component renders just that app (no shell chrome). The same view is
 * used for a browser tab opened with `?window=app&app=<id>`.
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { useI18n } from 'vue-i18n';
import { useAppStore } from '../stores/app';
import { setAppDockIcon } from '../shared/desktop';
import { useRunnerHost } from './runnerHost';
import CopyChip from '../components/CopyChip.vue';

const props = defineProps<{ appId: string; backend?: string; lang?: string }>();

const store = useAppStore();
const { t } = useI18n();

const frame = ref<HTMLIFrameElement | null>(null);
useRunnerHost(frame, store);

const title = computed(() => store.runningApp?.name || props.appId);
watch(
  title,
  (value) => {
    document.title = value;
    if (store.runningApp?.name) void setAppDockIcon(store.runningApp.name);
  },
  { immediate: true },
);

const errorText = computed(() =>
  store.runnerError === 'no_web_build'
    ? t('no_web_build')
    : t('runner_failed', { msg: store.runnerError }),
);

function syncDockIcon() {
  if (store.runningApp?.name) void setAppDockIcon(store.runningApp.name);
}

onMounted(() => {
  window.addEventListener('focus', syncDockIcon);
  syncDockIcon();
  void store.initStandalone(props.appId, { backend: props.backend, lang: props.lang });
});

onBeforeUnmount(() => {
  window.removeEventListener('focus', syncDockIcon);
});
</script>

<template>
  <div class="app-window">
    <div v-if="store.runnerLoading" class="app-state">{{ t('loading_app') }}</div>
    <div v-else-if="store.runnerError" class="app-state">
      <div class="error-copy-row">
        <p class="app-error">{{ errorText }}</p>
        <CopyChip :text="errorText" />
      </div>
      <button class="app-retry" type="button" @click="store.openById(props.appId)">
        {{ t('retry') }}
      </button>
    </div>
    <iframe v-else-if="store.runnerFallback" class="runner-frame" :src="store.runnerFallback" />
    <iframe
      v-else-if="store.runningApp?.mode === 'external'"
      class="runner-frame"
      :src="store.runningApp?.url"
      sandbox="allow-scripts allow-forms allow-modals allow-popups allow-same-origin"
      referrerpolicy="no-referrer"
    />
    <iframe
      v-else-if="store.runningApp"
      ref="frame"
      class="runner-frame"
      :srcdoc="store.runningApp.html"
      sandbox="allow-scripts allow-forms allow-modals allow-popups allow-downloads"
      allow="clipboard-read; clipboard-write; fullscreen"
    />
  </div>
</template>

<style scoped>
.app-window {
  height: 100%;
  background: #fff;
}

.app-state {
  height: 100%;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 12px;
  padding: 24px;
  color: #4b5563;
  font-size: 14px;
  text-align: center;
}

.app-error {
  margin: 0;
  max-width: 560px;
  line-height: 1.6;
}

.app-retry {
  padding: 6px 18px;
  border: 1px solid #2563eb;
  border-radius: 6px;
  background: #2563eb;
  color: #fff;
  font-size: 13px;
  cursor: pointer;
}
</style>
