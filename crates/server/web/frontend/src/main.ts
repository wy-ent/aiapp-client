import { createApp } from 'vue';
import { createPinia } from 'pinia';
import App from './App.vue';
import AppWindow from './layouts/AppWindow.vue';
import { i18n } from './i18n';
import { useAppStore } from './stores/app';
import './styles.css';

/**
 * Two entry points from one bundle:
 *   • shell          — market / my apps / create / settings (no app id);
 *   • standalone app — a browser tab with `?window=app&app=<id>`; renders that single app.
 */
const params = new URLSearchParams(location.search);
const appId = params.get('window') === 'app' ? params.get('app') || '' : '';

const app = createApp(appId ? AppWindow : App, appId ? { appId } : {});
app.use(createPinia());
app.use(i18n);
app.mount('#app');

const store = useAppStore();
if (appId) {
  void store.initStandalone(appId, {
    backend: params.get('backend') || undefined,
    lang: params.get('lang') || undefined,
  });
} else {
  // Load settings / installed apps, then the store catalog from the unified backend.
  void store.init();
}
