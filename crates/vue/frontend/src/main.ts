import { createApp } from 'vue';
import { createPinia } from 'pinia';
import App from './App.vue';
import AppWindow from './layouts/AppWindow.vue';
import { i18n } from './i18n';
import { useAppStore } from './stores/app';
import { readBoot } from './shared/desktop';
import './styles.css';

/**
 * Two entry points from one bundle:
 *   • shell window     — market / my apps / create / settings (no app id);
 *   • app window       — `app-<id>` native window (boot payload) or a browser tab
 *                        with `?window=app&app=<id>`; renders that single app.
 */
const boot = readBoot();
const params = new URLSearchParams(location.search);
const appId = boot?.app || (params.get('window') === 'app' ? params.get('app') || '' : '');

const app = createApp(appId ? AppWindow : App, appId ? { appId } : {});
app.use(createPinia());
app.use(i18n);
app.mount('#app');

const store = useAppStore();
if (appId) {
  void store.initStandalone(appId, {
    backend: boot?.backend || params.get('backend') || undefined,
    lang: boot?.lang || params.get('lang') || undefined,
  });
} else {
  // Load settings / installed apps, then the store catalog from the unified backend.
  void store.init();
}
