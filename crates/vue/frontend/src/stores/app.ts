import { computed, ref, watch } from 'vue';
import { defineStore } from 'pinia';
import {
  AiappApi,
  type AppDetail,
  type ChatAction,
  type CurrentUser,
  type GenJob,
  type MarketApp,
  type Org,
  type TemplateInfo,
  type Usage,
  type VersionInfo,
} from '../shared/api';
import { bridge } from '../shared/bridge';
import {
  closeAppWindows,
  deepLink,
  defaultBackend,
  isDesktop,
  launchApp,
  openAppWindow,
} from '../shared/desktop';
import {
  WasmViewRunner,
  activeRunner,
  clearActiveRunner,
  prepareHtml,
  setActiveRunner,
  wrapFragment,
} from '../shared/wasmView';
import { setLocale, type Lang } from '../i18n';

export interface InstalledApp {
  id: string;
  name: string;
  description?: string;
  category?: string;
}

/** An app that is currently open in the runner (HTML app, wasm view app, or external site). */
export interface RunningApp {
  id: string;
  name: string;
  html: string;
  mode: 'html' | 'wasm' | 'external';
  /** Entry URL for external apps. */
  url?: string;
  /** Keys synced to the cloud; empty = every key (small apps keep everything in sync). */
  cloudKeys: string[];
}

/** One bubble in the general-chat panel. */
export interface ChatMessage {
  role: 'user' | 'assistant';
  content: string;
  action?: ChatAction | null;
  skills?: string[];
}

/** One conversation in the chat history list. */
/** In-progress create options for one conversation (so switching chats restores them). */
export interface ChatDraft {
  idea: string;
  stage: 'idle' | 'options';
  category: string;
  features: string[];
  share: string;
  standalone: boolean;
  deployDomain: string;
  deployDatabase: string;
}

/** 会话能力：开新对话时选一次，决定这条对话绑哪些技能与连接器。 */
export type Capability = 'design' | 'code' | 'plain';

/** 新对话空态里的三张能力卡，按这个顺序出现。 */
export const CAPABILITY_IDS: Capability[] = ['design', 'code', 'plain'];

/** 技能列表（`/` 候选的「内置规则」分组）：id 用 `-` 连接，i18n 文案键 `skill_<id>`。 */
export const SKILL_IDS: string[] = [
  'code-rules',
  'logic-opt',
  'naming',
  'decompose',
  'perf-review',
  'self-review',
  'design-draft',
  'design-preview',
  'layout',
  'palette',
  'db-query',
];

/** 每条能力自动捆绑的技能 id（i18n 文案键为 `skill_<id>`，`-` 换成 `_`）。 */
export const CAPABILITY_SKILLS: Record<Capability, string[]> = {
  design: ['design-draft', 'design-preview', 'layout', 'palette'],
  code: ['code-rules', 'logic-opt', 'self-review'],
  plain: ['code-rules', 'naming'],
};

/**
 * 连接器只放外部服务（i18n 文案键为 `connector_<id>`）：面板里的顺序就是这一份。
 * 工作区读写 / 设计产物 / 预览 / 源码管理 / 终端这些是客户端自己的工作面，不算连接器。
 */
export const CONNECTOR_IDS: string[] = [
  'wecom',
  'feishu',
  'dingtalk',
  'gitlab',
  'github',
  'jira',
];

/** 一个已连接的外部服务：连到哪（地址 / 群 / 实例）+ 凭据（只存在本机 storage）。 */
export interface ConnectorLink {
  target: string;
  secret: string;
}

/** 一个会话能力（界面用）：文案键 + 自动捆绑的技能。连接器不跟能力走。 */
export interface CapabilityOption {
  id: Capability;
  labelKey: string;
  descKey: string;
  bulletKeys: string[];
  skills: string[];
}

export const CAPABILITIES: CapabilityOption[] = CAPABILITY_IDS.map((id) => ({
  id,
  labelKey: `capability_${id}`,
  descKey: `capability_${id}_desc`,
  bulletKeys: [`capability_${id}_1`, `capability_${id}_2`, `capability_${id}_3`],
  skills: CAPABILITY_SKILLS[id],
}));

export interface ChatSession {
  id: string;
  title: string;
  messages: ChatMessage[];
  created_at: number;
  updated_at: number;
  draft?: ChatDraft | null;
  /** 会话能力：缺字段（老数据）时按 `plain` 处理。 */
  capability?: Capability;
  /** 这条对话捆绑的技能 id；空 = 用能力的默认捆绑。 */
  skills?: string[];
  /** 这条对话挂上的外部服务 id；能力不捆绑连接器，挂上靠用户自己开。 */
  connectors?: string[];
}

export type TabKey = 'desktop' | 'store' | 'settings' | 'chat';

/** Ordering of the app list: popular / rising / personalized. */
export type SortMode = 'hot' | 'rising' | 'recommended';

/** Platforms a marketplace app can target (stable ids shared with the backend). */
export const PLATFORM_IDS = [
  'universal',
  'desktop',
  'android',
  'ios',
  'car-denza',
  'car-xiaomi',
] as const;
export type PlatformId = (typeof PLATFORM_IDS)[number];

/** One backend client for the whole app (never re-created, only re-pointed). */
const api = new AiappApi();
/** Backend baked in at build time for private / distributed builds. */
const BUILD_BACKEND = String(import.meta.env.VITE_AIAPP_BACKEND_URL || '')
  .trim()
  .replace(/\/+$/, '');
const TOKEN_KEY = 'aiapp_token';

/**
 * Single source of truth for the web/desktop shell.
 *
 * Layout components only render; all state, persistence and backend calls live here.
 */
export const useAppStore = defineStore('app', () => {
  const lang = ref<Lang>('zh');
  const backendUrl = ref('');
  /** True in the Tauri shell: every app launches in its own native window. */
  const isDesktopShell = ref(isDesktop());
  /** Guest-mode favorites (signed out). Signed in, the server is the source of truth. */
  const installed = ref<InstalledApp[]>([]);
  const storeApps = ref<MarketApp[]>([]);
  /** Deployment capabilities reported by the backend (e.g. org sharing is enterprise-only). */
  const features = ref<{ orgShare: boolean }>({ orgShare: false });
  const myApps = ref<MarketApp[]>([]);
  const myOwned = ref<Set<string>>(new Set());
  /** Favorite ids of the signed-in user (server-backed); guests use `installed`. */
  const favorites = ref<Set<string>>(new Set());
  /** Current platform filter of the app list. */
  const platformFilter = ref<'all' | PlatformId>('all');
  /** Non-null when the running app needs a native client: shows the "open on desktop" prompt. */
  const clientPrompt = ref<{ app: MarketApp; url: string } | null>(null);
  /** Account usage of the personal free tier. */
  const usage = ref<Usage | null>(null);
  /** Version history of the app whose drawer is open. */
  const versions = ref<VersionInfo[]>([]);
  const versionsAppId = ref('');
  /** General-chat panel state. */
  const chatMessages = ref<ChatMessage[]>([]);
  const chatSessions = ref<ChatSession[]>([]);
  const activeChatId = ref('');
  const chatBusy = ref(false);
  /** Conversations with an in-flight chat request (drives the list spinner). */
  const runningSessions = ref<Set<string>>(new Set());
  /** Conversation that started each generation job, so the spinner follows the right row. */
  const jobSessions = ref<Record<string, string>>({});
  const chatError = ref('');
  const skills = ref<string[]>([]);
  const templates = ref<TemplateInfo[]>([]);
  const user = ref<CurrentUser | null>(null);
  /** Standalone mode with no model configured: block generation and point to Settings. */
  const modelReady = ref(true);
  /** Standalone edition: no login UI, the local admin is implicit. */
  const singleUser = ref(false);
  /** Organizations this account joined; `activeOrg` is "" for the personal space. */
  const orgs = ref<Org[]>([]);
  const activeOrg = ref('');
  const loading = ref(false);
  const error = ref('');
  const platform = ref('-');
  const renderer = ref('-');
  const runningApp = ref<RunningApp | null>(null);
  const runnerLoading = ref(false);
  const runnerError = ref('');
  const runnerAppId = ref('');
  /** Legacy embedded renderer URL (template samples without a web build). */
  const runnerFallback = ref('');
  const tab = ref<TabKey>('chat');
  const search = ref('');
  /** How the app list is ordered: popularity / rising / algorithmic picks. */
  const sortMode = ref<SortMode>('recommended');
  const ready = ref(false);
  const generating = ref(false);
  const generateError = ref('');
  const lastGenerated = ref<MarketApp | null>(null);
  const authBusy = ref(false);
  const authError = ref('');
  /** App detail drawer (type / intro / the user message behind it). */
  const detail = ref<AppDetail | null>(null);
  const detailOpen = ref(false);
  const detailBusy = ref(false);
  /** Enterprise SSO capability reported by the backend (drives the login button). */
  const sso = ref<{ enabled: boolean; name: string }>({ enabled: false, name: '' });
  /** Error code returned by the SSO callback (`?sso_error=`). */
  const ssoError = ref('');

  const installedIds = computed(() => new Set(installed.value.map((a) => a.id)));

  /** Favorite ids: server-backed when signed in, device-local for guests. */
  const favoriteIds = computed(() => (user.value ? favorites.value : installedIds.value));

  const filteredStore = computed(() => {
    const q = search.value.trim().toLowerCase();
    const pf = platformFilter.value;
    return storeApps.value.filter((a) => {
      if (pf !== 'all' && !(a.platforms || []).includes(pf)) return false;
      if (!q) return true;
      return (
        (a.name || '').toLowerCase().includes(q) ||
        (a.description || '').toLowerCase().includes(q)
      );
    });
  });

  /** Platforms actually used by the catalog, used to build the filter bar. */
  const availablePlatforms = computed<PlatformId[]>(() => {
    const seen = new Set<string>();
    for (const a of storeApps.value) for (const p of a.platforms || []) seen.add(p);
    return PLATFORM_IDS.filter((p) => seen.has(p));
  });

  function appAgeDays(app: MarketApp): number {
    const ts = Date.parse((app.created_at || '').replace(' ', 'T'));
    if (!Number.isFinite(ts) || ts <= 0) return 365;
    return Math.max(0, (Date.now() - ts) / 86_400_000);
  }

  /** Popularity: launch count is the only signal the catalog records today. */
  function hotScore(app: MarketApp): number {
    return app.launches || 0;
  }

  /** Rising: popularity normalized by age, so new active apps surface. */
  function risingScore(app: MarketApp): number {
    return hotScore(app) / (appAgeDays(app) + 3);
  }

  /** Recommended: popularity + freshness + the user's own favorites. */
  function recommendScore(app: MarketApp): number {
    const favoriteBoost = favoriteIds.value.has(app.id) ? 40 : 0;
    const freshness = Math.max(0, 30 - appAgeDays(app)) * 1.5;
    return hotScore(app) * 1.0 + freshness + favoriteBoost;
  }

  const sortedStore = computed(() => {
    const list = [...filteredStore.value];
    if (sortMode.value === 'hot') return list.sort((a, b) => hotScore(b) - hotScore(a));
    if (sortMode.value === 'rising') return list.sort((a, b) => risingScore(b) - risingScore(a));
    return list.sort((a, b) => recommendScore(b) - recommendScore(a));
  });

  /** Apps I created (manageable) vs apps I favorited. */
  const myCreated = computed(() => myApps.value.filter((a) => myOwned.value.has(a.id)));
  const myFavorites = computed(() => myApps.value.filter((a) => !myOwned.value.has(a.id)));

  function isFavorite(id: string) {
    return favoriteIds.value.has(id);
  }

  function isInstalled(id: string) {
    return isFavorite(id);
  }

  /**
   * Whether this browser shell can run the app. Native-capability apps and non-universal
   * targets must be launched by their own client (desktop / mobile / vehicle) instead.
   */
  function canRunHere(app: { platforms?: string[]; capabilities?: string[] } | null | undefined) {
    if (!app) return true;
    const capabilities = app.capabilities || [];
    // Missing platform metadata means "universal" (apps created before the platform split).
    const platforms = app.platforms && app.platforms.length > 0 ? app.platforms : ['universal'];
    return platforms.includes('universal') && capabilities.length === 0;
  }

  // ---- persistence ----

  async function saveSettings() {
    await bridge.storage_set('settings', JSON.stringify({ lang: lang.value }));
  }

  async function persistInstalled() {
    await bridge.storage_set('installed', JSON.stringify(installed.value));
  }

  // ---- host storage for apps (sandboxed iframes cannot use localStorage directly) ----

  function appDataKey(appId: string) {
    const uid = user.value?.id || 'anon';
    const ctx = activeOrg.value || '';
    // Personal space keeps the legacy key so existing local data is not lost; each
    // organization gets its own namespace.
    return ctx ? `aiapp:data:${uid}:${ctx}:${appId}` : `aiapp:data:${uid}:${appId}`;
  }

  function loadAppData(appId: string): Record<string, string> {
    try {
      const raw = localStorage.getItem(appDataKey(appId));
      return raw ? (JSON.parse(raw) as Record<string, string>) : {};
    } catch {
      return {};
    }
  }

  function persistAppData(appId: string, data: Record<string, string>) {
    try {
      localStorage.setItem(appDataKey(appId), JSON.stringify(data));
    } catch {
      // quota or private mode: app keeps its in-memory state for this session
    }
  }

  // Debounced cloud sync (per app): local cache first, cloud is the source of truth when signed in.
  const cloudTimers = new Map<string, number>();

  /** Keys this app keeps in the cloud; an empty list means "sync everything". */
  function cloudKeysOf(app: { cloud_keys?: string[] } | null | undefined): string[] {
    return (app?.cloud_keys || []).filter(Boolean);
  }

  /** Keep only the cloud-synced subset; the rest stays in the device-local cache. */
  function pickCloudData(data: Record<string, string>, cloudKeys: string[]) {
    if (cloudKeys.length === 0) return data;
    const out: Record<string, string> = {};
    for (const key of cloudKeys) {
      if (key in data) out[key] = data[key];
    }
    return out;
  }

  function scheduleCloudSave(appId: string, cloudKeys: string[]) {
    if (!user.value) return;
    const existing = cloudTimers.get(appId);
    if (existing) window.clearTimeout(existing);
    cloudTimers.set(
      appId,
      window.setTimeout(() => {
        cloudTimers.delete(appId);
        api.saveAppData(appId, pickCloudData(loadAppData(appId), cloudKeys)).catch((e) => {
          console.warn('[aiapp] cloud save failed:', e);
        });
      }, 800),
    );
  }

  /**
   * Resolve the data an app should start with: local cache first, then the cloud copy for the
   * synced keys when signed in (cross-device). Device-local keys never leave the device.
   */
  async function resolveAppData(
    appId: string,
    cloudKeys: string[],
  ): Promise<Record<string, string>> {
    const local = loadAppData(appId);
    if (!user.value) return local;
    try {
      const remote = (await api.appData(appId)).data || {};
      if (Object.keys(remote).length > 0) {
        const merged = { ...local, ...remote };
        persistAppData(appId, merged);
        return merged;
      }
      const seed = pickCloudData(local, cloudKeys);
      if (Object.keys(seed).length > 0) void api.saveAppData(appId, seed).catch(() => {});
    } catch (e) {
      console.warn('[aiapp] cloud load failed, using local data:', e);
    }
    return local;
  }

  /** Apply a storage write forwarded by the app iframe. */
  function applyStorageEvent(op: string, key?: string, value?: string) {
    const app = runningApp.value;
    if (!app) return;
    const data = loadAppData(app.id);
    if (op === 'set' && key) {
      data[key] = value ?? '';
    } else if (op === 'remove' && key) {
      delete data[key];
    } else if (op === 'clear') {
      for (const k of Object.keys(data)) delete data[k];
    } else {
      return;
    }
    persistAppData(app.id, data);
    scheduleCloudSave(app.id, app.cloudKeys);
  }

  function saveToken(token: string | null) {
    try {
      if (token) localStorage.setItem(TOKEN_KEY, token);
      else localStorage.removeItem(TOKEN_KEY);
    } catch {
      // storage may be unavailable (private mode); cookie auth still works
    }
    api.setToken(token);
  }

  // ---- backend ----

  /**
   * One backend for every target:
   *   1. an explicit choice saved in settings wins;
   *   2. desktop shell: the backend its launcher handed in (`AIAPP_BACKEND_URL`), else :8080;
   *   3. web: if the UI is served by aiapp-server itself, use the same origin;
   *   4. otherwise (static host) use the local development backend.
   */
  async function resolveBackendUrl(): Promise<string> {
    // Distribution / private deployment decides the backend; users never configure it.
    if (isDesktop()) {
      const fromLauncher = await defaultBackend();
      if (fromLauncher) return fromLauncher;
    }
    if (BUILD_BACKEND) return BUILD_BACKEND;
    if (location.protocol === 'http:' || location.protocol === 'https:') {
      try {
        const res = await fetch(`${location.origin}/api/market`, { method: 'HEAD' });
        if (res.ok) return location.origin;
      } catch {
        // not served by the backend
      }
    }
    return 'http://localhost:8080';
  }

  async function loadStore() {
    loading.value = true;
    error.value = '';
    try {
      const data = await api.market();
      storeApps.value = data.apps || [];
      features.value = { orgShare: !!data.features?.org_share };
    } catch (e) {
      storeApps.value = [];
      error.value = e instanceof Error ? e.message : String(e);
    } finally {
      loading.value = false;
    }
  }

  async function loadTemplates() {
    try {
      const data = await api.templates();
      templates.value = data.templates || [];
    } catch {
      templates.value = [];
    }
  }

  async function refreshMyApps() {
    if (!user.value) {
      myApps.value = [];
      myOwned.value = new Set();
      favorites.value = new Set();
      return;
    }
    try {
      const [data, fav] = await Promise.all([api.myApps(), api.favorites()]);
      myApps.value = data.apps || [];
      myOwned.value = new Set((data.apps || []).filter((_, i) => data.mine?.[i]).map((a) => a.id));
      favorites.value = new Set(fav.ids || []);
      void loadUsage();
    } catch (e) {
      error.value = e instanceof Error ? e.message : String(e);
    }
  }

  /** Account usage of the signed-in user (personal free tier). */
  async function loadUsage() {
    if (!user.value) {
      usage.value = null;
      return;
    }
    try {
      const res = await api.usage();
      usage.value = res.usage;
    } catch {
      // keep the previous snapshot on a transient failure
    }
  }

  /** Watch an ad → one extra app slot (free plan only). */
  async function claimAdBonus() {
    try {
      const res = await api.claimAdBonus();
      if (res.usage) usage.value = res.usage;
      return res.ok;
    } catch {
      return false;
    }
  }

  /** Load the version history of one app. */
  async function loadVersions(appId: string) {
    versionsAppId.value = appId;
    try {
      const res = await api.versions(appId);
      versions.value = res.versions || [];
    } catch {
      versions.value = [];
    }
  }

  /** Roll one app back to a stored version (creates a new version). */
  async function rollbackVersion(appId: string, version: string) {
    try {
      const res = await api.rollback(appId, version);
      if (!res.ok || !res.app) {
        error.value = res.error || 'rollback failed';
        return false;
      }
      await Promise.all([refreshMyApps(), loadVersions(appId), loadUsage()]);
      return true;
    } catch (e) {
      error.value = e instanceof Error ? e.message : String(e);
      return false;
    }
  }

  /** Open the detail drawer for one app (type, intro, the user message that produced it). */
  async function showAppDetail(id: string) {
    detailOpen.value = true;
    detailBusy.value = true;
    detail.value = null;
    try {
      const res = await api.app(id, lang.value);
      detail.value = res.ok ? res : null;
      if (!res.ok) error.value = res.error || 'detail_failed';
    } catch (e) {
      detail.value = null;
      error.value = e instanceof Error ? e.message : String(e);
    } finally {
      detailBusy.value = false;
    }
  }

  /** Register an app that runs on the user's own server (domain + database). */
  async function createExternal(req: {    name: string;
    description?: string;
    url: string;
    platforms?: string[];
    category?: string;
    share?: string;
  }) {
    try {
      const res = await api.createExternal(req);
      if (!res.ok || !res.app) {
        error.value = res.message || res.error || 'create failed';
        return null;
      }
      await Promise.all([refreshMyApps(), loadUsage()]);
      return res.app;
    } catch (e) {
      error.value = e instanceof Error ? e.message : String(e);
      return null;
    }
  }

  /**
   * Submit an app for publication. This never publishes directly: the app goes to the review
   * queue (`status = reviewing`) and becomes visible to others only after admin approval.
   */
  async function publishApp(app: MarketApp, share: string): Promise<boolean> {
    try {
      const res = await api.publish(app, share);
      if (!res.ok || !res.app) {
        error.value = res.error || 'publish_failed';
        return false;
      }
      const updated = res.app;
      const patch = (list: MarketApp[]) =>
        list.map((a) => (a.id === updated.id ? updated : a));
      myApps.value = patch(myApps.value);
      storeApps.value = patch(storeApps.value);
      if (lastGenerated.value?.id === updated.id) lastGenerated.value = updated;
      // Re-read from the server: status may have advanced (e.g. reviewing) and the
      // "publish" action must disappear immediately.
      await refreshMyApps();
      return true;
    } catch (e) {
      error.value = e instanceof Error ? e.message : String(e);
      return false;
    }
  }

  /** Native capabilities this shell can report (drives automatic skill enablement). */
  function clientCapabilities(): string[] {
    const caps = ['storage', 'notification'];
    if (typeof navigator !== 'undefined' && 'geolocation' in navigator) caps.push('location');
    return caps;
  }

  /** General chat: ask the AI; it may propose opening one of the user's apps. */
  const CHAT_KEY = 'aiapp:chats';
  const LEGACY_CHAT_KEY = 'aiapp:chat';

  /** Chat history is per account and per workspace (personal / organization). */
  function chatScopeKey() {
    const uid = user.value?.id || 'anon';
    const ctx = activeOrg.value || '';
    return ctx ? `${uid}:${ctx}` : `${uid}`;
  }
  function chatStorageKey() {
    return `${CHAT_KEY}:${chatScopeKey()}`;
  }
  function legacyChatStorageKey() {
    return `${LEGACY_CHAT_KEY}:${chatScopeKey()}`;
  }

  /** 连接器的连接信息（连到哪 + 凭据）按账号 / 工作区隔离，只存本机 storage。 */
  const CONNECTOR_KEY = 'aiapp:connectors';
  const connectorLinks = ref<Record<string, ConnectorLink>>({});
  function connectorStorageKey() {
    return `${CONNECTOR_KEY}:${chatScopeKey()}`;
  }

  async function loadConnectorLinks() {
    const next: Record<string, ConnectorLink> = {};
    try {
      const saved = await bridge.storage_get(connectorStorageKey());
      const parsed = saved ? JSON.parse(new TextDecoder().decode(saved)) : null;
      if (parsed && typeof parsed === 'object') {
        for (const id of CONNECTOR_IDS) {
          const raw = (parsed as Record<string, unknown>)[id];
          if (!raw || typeof raw !== 'object') continue;
          const link = raw as Record<string, unknown>;
          const target = String(link.target || '').trim();
          if (!target) continue;
          next[id] = { target, secret: String(link.secret || '') };
        }
      }
    } catch {
      // 读不出来就当一个都没连（连接信息是 best-effort）
    }
    connectorLinks.value = next;
  }

  async function saveConnectorLinks() {
    try {
      await bridge.storage_set(connectorStorageKey(), JSON.stringify(connectorLinks.value));
    } catch {
      // 同上：写不进去下次再填
    }
  }

  /** 这个连接器连到了哪（没连上是 `null`）。 */
  function connectorLink(id: string): ConnectorLink | null {
    return connectorLinks.value[id] || null;
  }

  /** 这个连接器是不是已经连上了。 */
  function connectorConnected(id: string): boolean {
    return !!connectorLinks.value[id];
  }

  /**
   * 连上一个外部服务：目标和凭据都要填（已经连着的再连一次 = 换目标 / 换凭据）。
   * 成功返回空串，失败返回 i18n 文案键（`connector_unknown` / `connector_need_target` /
   * `connector_need_secret`）。
   */
  async function connectConnector(id: string, target: string, secret: string): Promise<string> {
    if (!CONNECTOR_IDS.includes(id)) return 'connector_unknown';
    const cleanTarget = target.trim();
    if (!cleanTarget) return 'connector_need_target';
    const existing = connectorLinks.value[id];
    const cleanSecret = secret.trim();
    if (!cleanSecret && !existing?.secret) return 'connector_need_secret';
    connectorLinks.value = {
      ...connectorLinks.value,
      [id]: { target: cleanTarget, secret: cleanSecret || existing?.secret || '' },
    };
    await saveConnectorLinks();
    return '';
  }

  /** 断开一个外部服务：删掉连接信息，并把它从所有对话上摘掉。 */
  async function disconnectConnector(id: string) {
    if (!connectorLinks.value[id]) return;
    const next = { ...connectorLinks.value };
    delete next[id];
    connectorLinks.value = next;
    await saveConnectorLinks();
    let changed = false;
    for (const session of chatSessions.value) {
      const list = session.connectors || [];
      if (!list.includes(id)) continue;
      session.connectors = list.filter((connector) => connector !== id);
      changed = true;
    }
    if (changed) await saveChatHistory();
  }

  function newChatSession(): ChatSession {
    const now = Date.now();
    return {
      id: `chat_${now}_${Math.random().toString(36).slice(2, 7)}`,
      title: '',
      messages: [],
      created_at: now,
      updated_at: now,
      draft: null,
      capability: 'plain',
      skills: [],
      connectors: [],
    };
  }

  function activeChatSession(): ChatSession | null {
    return chatSessions.value.find((s) => s.id === activeChatId.value) || null;
  }

  function syncActiveMessages() {
    const s = activeChatSession();
    chatMessages.value = s ? s.messages : [];
  }

  function titleFromMessages(messages: ChatMessage[]): string {
    const first = messages.find((m) => m.role === 'user' && m.content.trim());
    return first ? Array.from(first.content.trim()).slice(0, 30).join('') : '';
  }

  function normalizeDraft(raw: any): ChatDraft | null {
    if (!raw || typeof raw !== 'object') return null;
    return {
      idea: String(raw.idea || ''),
      stage: raw.stage === 'options' ? 'options' : 'idle',
      category: String(raw.category || ''),
      features: Array.isArray(raw.features) ? raw.features.map(String).slice(0, 20) : [],
      share: String(raw.share || 'private'),
      standalone: !!raw.standalone,
      deployDomain: String(raw.deployDomain || ''),
      deployDatabase: String(raw.deployDatabase || ''),
    };
  }

  function normalizeSession(raw: any): ChatSession {
    const now = Date.now();
    return {
      id: String(raw?.id || `chat_${now}_${Math.random().toString(36).slice(2, 7)}`),
      title: String(raw?.title || ''),
      messages: Array.isArray(raw?.messages) ? raw.messages.slice(-200) : [],
      created_at: Number(raw?.created_at) || now,
      updated_at: Number(raw?.updated_at) || now,
      draft: normalizeDraft(raw?.draft),
      capability: normalizeCapability(raw?.capability),
      skills: Array.isArray(raw?.skills) ? raw.skills.map(String).slice(0, 20) : [],
      connectors: Array.isArray(raw?.connectors) ? raw.connectors.map(String).slice(0, 20) : [],
    };
  }

  /** 老数据缺字段 / 未知取值时按 `plain`（普通）处理。 */
  function normalizeCapability(raw: any): Capability {
    return CAPABILITY_IDS.includes(raw) ? (raw as Capability) : 'plain';
  }

  function getActiveDraft(): ChatDraft | null {
    return activeChatSession()?.draft || null;
  }

  function setActiveDraft(draft: ChatDraft | null) {
    const session = activeChatSession();
    if (!session) return;
    session.draft = draft;
    void saveChatHistory();
  }

  function ensureChatSession() {
    if (!chatSessions.value.length) {
      const s = newChatSession();
      chatSessions.value = [s];
      activeChatId.value = s.id;
    } else if (!activeChatSession()) {
      activeChatId.value = chatSessions.value[0].id;
    }
    syncActiveMessages();
  }

  async function loadChatHistory() {
    try {
      const saved = await bridge.storage_get(chatStorageKey());
      if (saved) {
        const parsed = JSON.parse(new TextDecoder().decode(saved));
        if (parsed && Array.isArray(parsed.sessions)) {
          chatSessions.value = parsed.sessions.map(normalizeSession).slice(0, 50);
          activeChatId.value = String(parsed.activeId || '');
        }
      }
      if (!chatSessions.value.length) {
        // Migrate the previous single-history format into one conversation.
        const legacy = await bridge.storage_get(legacyChatStorageKey());
        if (legacy) {
          const messages = JSON.parse(new TextDecoder().decode(legacy));
          if (Array.isArray(messages) && messages.length) {
            const s = newChatSession();
            s.messages = messages.slice(-200).map((m: any) => ({ ...m }));
            s.title = titleFromMessages(s.messages);
            s.updated_at = Date.now();
            chatSessions.value = [s];
            activeChatId.value = s.id;
          }
        }
      }
    } catch {
      chatSessions.value = [];
      activeChatId.value = '';
    }
    ensureChatSession();
    await saveChatHistory();
    // 连接信息跟着账号 / 工作区走，和对话一起重新读一遍。
    await loadConnectorLinks();
  }

  async function saveChatHistory() {
    try {
      const payload = JSON.stringify({
        sessions: chatSessions.value.slice(0, 50),
        activeId: activeChatId.value,
      });
      await bridge.storage_set(chatStorageKey(), payload);
    } catch {
      // chat history is best-effort
    }
  }

  function pushChatMessage(message: ChatMessage, sessionId?: string) {
    // An explicit session id keeps late replies in the conversation that asked for them.
    let session = sessionId
      ? chatSessions.value.find((s) => s.id === sessionId) || null
      : activeChatSession();
    if (!session) {
      if (sessionId) return; // the target conversation was deleted while in flight
      ensureChatSession();
      session = activeChatSession();
    }
    if (!session) return;
    session.messages.push(message);
    if (session.messages.length > 200) session.messages = session.messages.slice(-200);
    if (session.id === activeChatId.value) chatMessages.value = session.messages;
    if (!session.title && message.role === 'user') session.title = titleFromMessages(session.messages);
    session.updated_at = Date.now();
    void saveChatHistory();
  }

  /** Mark / unmark a conversation as having an in-flight chat request. */
  function markSessionRunning(id: string, on: boolean) {
    if (!id) return;
    const next = new Set(runningSessions.value);
    if (on) next.add(id);
    else next.delete(id);
    runningSessions.value = next;
  }

  /** True while a conversation is executing (chat reply or app generation in flight). */
  function isChatSessionBusy(id: string) {
    if (!id) return false;
    if (runningSessions.value.has(id)) return true;
    const owners = jobSessions.value;
    return jobs.value.some(
      (j) =>
        owners[j.id] === id && (j.status === 'pending' || j.status === 'generating'),
    );
  }

  function newChat() {
    const current = activeChatSession();
    if (current && current.messages.length === 0 && !current.title) {
      syncActiveMessages();
      return current;
    }
    const session = newChatSession();
    chatSessions.value = [session, ...chatSessions.value].slice(0, 50);
    activeChatId.value = session.id;
    chatMessages.value = session.messages;
    chatError.value = '';
    void saveChatHistory();
    return session;
  }

  function selectChat(id: string) {
    const session = chatSessions.value.find((s) => s.id === id);
    if (!session) return;
    activeChatId.value = id;
    chatMessages.value = session.messages;
    chatError.value = '';
    void saveChatHistory();
  }

  function deleteChat(id: string) {
    const session = chatSessions.value.find((s) => s.id === id);
    if (!session) return;
    if (chatSessions.value.length === 1) {
      // Keep one empty conversation instead of leaving the list empty.
      session.messages = [];
      session.title = '';
      session.draft = null;
      session.updated_at = Date.now();
      chatMessages.value = session.messages;
      void saveChatHistory();
      return;
    }
    chatSessions.value = chatSessions.value.filter((s) => s.id !== id);
    if (activeChatId.value === id) {
      activeChatId.value = chatSessions.value[0]?.id || '';
      syncActiveMessages();
    }
    void saveChatHistory();
  }

  /** 当前对话的能力（没有对话 / 缺字段时按普通）。 */
  const activeCapability = computed<Capability>(
    () => activeChatSession()?.capability || 'plain',
  );

  /** 当前对话生效的技能 id：勾过的按勾的来，没勾过的用能力的默认捆绑。 */
  const activeSkills = computed<string[]>(() => {
    const session = activeChatSession();
    if (!session) return [];
    const picked = session.skills || [];
    return picked.length ? picked : CAPABILITY_SKILLS[activeCapability.value];
  });

  /** 当前对话挂上的外部服务 id：能力不捆绑连接器，只有用户自己开的才算。 */
  const activeConnectors = computed<string[]>(() => {
    const session = activeChatSession();
    if (!session) return [];
    return (session.connectors || []).filter((id) => CONNECTOR_IDS.includes(id));
  });

  /** 选择这条对话的能力（新对话空态的三张卡 / 输入框上方的能力切换）。 */
  function setChatCapability(capability: Capability) {
    const session = activeChatSession();
    if (!session) return;
    session.capability = capability;
    // 换能力只重新捆绑技能；连接器（外部服务）不跟能力走。
    session.skills = [...CAPABILITY_SKILLS[capability]];
    session.updated_at = Date.now();
    void saveChatHistory();
  }

  /** 勾选 / 取消一项技能（返回切换后是否勾上）。 */
  function toggleChatSkill(id: string): boolean {
    const session = activeChatSession();
    if (!session) return false;
    if (!session.skills || !session.skills.length) {
      session.skills = [...activeSkills.value];
    }
    const index = session.skills.indexOf(id);
    if (index >= 0) {
      session.skills.splice(index, 1);
    } else {
      session.skills.push(id);
    }
    session.updated_at = Date.now();
    void saveChatHistory();
    return index < 0;
  }

  /** 挂上 / 摘掉一个外部服务（返回切换后是否挂上）；没连上的挂不上。 */
  function toggleChatConnector(id: string): boolean {
    const session = activeChatSession();
    if (!session || !CONNECTOR_IDS.includes(id) || !connectorConnected(id)) return false;
    if (!session.connectors) session.connectors = [];
    const index = session.connectors.indexOf(id);
    if (index >= 0) {
      session.connectors.splice(index, 1);
    } else {
      session.connectors.push(id);
    }
    session.updated_at = Date.now();
    void saveChatHistory();
    return index < 0;
  }

  async function sendChat(text: string, referencedSkills: string[] = []) {
    const message = text.trim();
    if (!message || chatBusy.value) return;
    if (!user.value) {
      await restoreSession();
    }
    if (!user.value) {
      chatError.value = 'login_required';
      return;
    }
    if (!modelReady.value) {
      chatError.value = 'model_setup_required';
      return;
    }
    ensureChatSession();
    const sessionId = activeChatId.value;
    const history = chatMessages.value
      .slice(-10)
      .map((m) => ({ role: m.role, content: m.content }));
    // 这条消息里用 `/技能名` 引用的技能：随消息一起记下来，气泡里按芯片显示。
    pushChatMessage(
      { role: 'user', content: message, skills: referencedSkills },
      sessionId,
    );
    chatBusy.value = true;
    markSessionRunning(sessionId, true);
    chatError.value = '';
    try {
      const res = await api.chat(message, history, clientCapabilities(), {
        capability: activeCapability.value,
        // 能力默认捆绑的技能 + 这条消息用 `/` 引用的技能（去重）。
        skills: [...new Set([...activeSkills.value, ...referencedSkills])],
        connectors: activeConnectors.value,
      });
      if (!res.ok) {
        chatError.value = res.error || 'chat failed';
        return;
      }
      skills.value = res.skills || [];
      pushChatMessage(
        {
          role: 'assistant',
          content: res.reply || '',
          action: res.action || null,
          skills: res.skills || [],
        },
        sessionId,
      );
    } catch (e) {
      chatError.value = e instanceof Error ? e.message : String(e);
    } finally {
      chatBusy.value = false;
      markSessionRunning(sessionId, false);
    }
  }

  async function restoreSession() {    try {
      const me = await api.me();
      if (me.ok && me.user) {
        user.value = me.user;
        await Promise.all([refreshMyApps(), refreshJobs()]);
      }
    } catch {
      user.value = null;
    }
  }

  async function checkModelSetup() {
    try {
      const res = await api.settings();
      singleUser.value = !!res.server?.single_user;
      modelReady.value = !(res.ok && res.server?.single_user && !res.settings.has_key);
    } catch {
      modelReady.value = true;
    }
  }

  // ---- lifecycle ----

  // Entering a list refreshes it: users expect the catalog to be current, not to press "query".
  watch(tab, (value) => {
    if (value === 'store') void loadStore();
    else if (value === 'desktop' && user.value) void refreshMyApps();
  });

  /** Read language / backend URL / favorites from device storage (shell and app windows). */
  async function loadSettings() {
    try {
      const saved = await bridge.storage_get('settings');
      if (saved) {
        const parsed = JSON.parse(new TextDecoder().decode(saved)) as {
          lang?: Lang;
          backendUrl?: string;
        };
        if (parsed.lang) lang.value = parsed.lang;
      }
      backendUrl.value = await resolveBackendUrl();

      const stored = await bridge.storage_get('installed');
      if (stored) {
        installed.value = JSON.parse(new TextDecoder().decode(stored)) || [];
      }
    } catch (e) {
      console.warn('[aiapp] init failed, using defaults:', e);
      backendUrl.value = await resolveBackendUrl();
    }
  }

  async function init() {
    await loadSettings();

    api.setBaseUrl(backendUrl.value);
    try {
      api.setToken(localStorage.getItem(TOKEN_KEY));
    } catch {
      // ignore storage errors
    }
    setLocale(lang.value);
    platform.value = await bridge.platform();
    renderer.value = await bridge.renderer_mode();
    ready.value = true;

    await Promise.all([loadStore(), loadTemplates(), restoreSession(), loadProviders()]);
    await checkModelSetup();
    await loadContext();
    await loadChatHistory();

    // SSO round-trip result: keep the code for the login dialog, then clean the URL.
    const params = new URLSearchParams(location.search);
    const ssoErr = params.get('sso_error');
    if (ssoErr) ssoError.value = ssoErr;
    if (ssoErr || params.get('sso') === 'ok') {
      params.delete('sso');
      params.delete('sso_error');
      const qs = params.toString();
      history.replaceState(null, '', `${location.pathname}${qs ? `?${qs}` : ''}${location.hash}`);
    }

    // Share links / deep links: `?app=<id>` opens the app straight away.
    const shareId = new URLSearchParams(location.search).get('app');
    if (shareId) {
      tab.value = 'desktop';
      void run(shareId);
    }
  }

  /**
   * Boot one app window (`app-<id>`): settings only, no market, then the app itself.
   * `opts.backend` / `opts.lang` come from the window boot payload, so the window keeps
   * talking to the same backend as the shell that opened it.
   */
  async function initStandalone(
    appId: string,
    opts: { backend?: string; lang?: string } = {},
  ) {
    await loadSettings();
    if (opts.lang === 'zh' || opts.lang === 'en') lang.value = opts.lang;
    if (opts.backend) backendUrl.value = opts.backend;

    api.setBaseUrl(backendUrl.value);
    try {
      api.setToken(localStorage.getItem(TOKEN_KEY));
    } catch {
      // ignore storage errors
    }
    setLocale(lang.value);
    platform.value = await bridge.platform();
    renderer.value = await bridge.renderer_mode();
    ready.value = true;

    // Cloud data is per user; without a session the window uses the device-local copy.
    try {
      const me = await api.me();
      if (me.ok && me.user) user.value = me.user;
    } catch {
      // stay signed out
    }
    // The active workspace decides which data set this window reads/writes.
    if (user.value) await loadContext();

    await openById(appId);
  }

  // ---- actions ----

  function setLang(next: Lang) {
    lang.value = next;
    setLocale(next);
    void saveSettings();
  }

  /** Backend is fixed by the deployment; no user-facing setter. */

  /**
   * Favorite / unfavorite an app. Signed in the list lives on the server (cross-device);
   * as a guest it stays in device storage. Returns the resulting state.
   */
  async function toggleFavorite(app: MarketApp): Promise<boolean> {
    if (user.value) {
      const next = !favorites.value.has(app.id);
      const set = new Set(favorites.value);
      if (next) set.add(app.id);
      else set.delete(app.id);
      favorites.value = set;
      try {
        const res = await api.favorite(app.id, next);
        const synced = new Set(favorites.value);
        if (res.favorited) synced.add(app.id);
        else synced.delete(app.id);
        favorites.value = synced;
        await refreshMyApps();
        return res.favorited;
      } catch (e) {
        // Roll back the optimistic update.
        const rolled = new Set(favorites.value);
        if (next) rolled.delete(app.id);
        else rolled.add(app.id);
        favorites.value = rolled;
        error.value = e instanceof Error ? e.message : String(e);
        return !next;
      }
    }
    if (installedIds.value.has(app.id)) {
      installed.value = installed.value.filter((a) => a.id !== app.id);
      void persistInstalled();
      return false;
    }
    installed.value.push({
      id: app.id,
      name: app.name,
      description: app.description,
      category: app.category,
    });
    void persistInstalled();
    return true;
  }

  /** Remove one favorite (kept under the old name for existing call sites). */
  function uninstall(id: string) {
    if (user.value) {
      void api
        .favorite(id, false)
        .then(async () => {
          const set = new Set(favorites.value);
          set.delete(id);
          favorites.value = set;
          await refreshMyApps();
        })
        .catch(() => {});
      return;
    }
    installed.value = installed.value.filter((a) => a.id !== id);
    void persistInstalled();
  }

  /** Irreversibly delete one of my apps: record, versions, favorites and artifacts. */
  async function deleteApp(id: string): Promise<boolean> {
    try {
      const res = await api.deleteApp(id);
      if (!res.ok) {
        error.value = res.error || 'delete_failed';
        return false;
      }
      myApps.value = myApps.value.filter((a) => a.id !== id);
      const owned = new Set(myOwned.value);
      owned.delete(id);
      myOwned.value = owned;
      storeApps.value = storeApps.value.filter((a) => a.id !== id);
      favorites.value = new Set([...favorites.value].filter((x) => x !== id));
      installed.value = installed.value.filter((a) => a.id !== id);
      if (lastGenerated.value?.id === id) lastGenerated.value = null;
      if (detail.value?.app?.id === id) {
        detail.value = null;
        detailOpen.value = false;
      }
      if (versionsAppId.value === id) {
        versions.value = [];
        versionsAppId.value = '';
      }
      if (runningApp.value?.id === id) close();
      void persistInstalled();
      void refreshJobs();
      return true;
    } catch (e) {
      error.value = e instanceof Error ? e.message : String(e);
      return false;
    }
  }

  /** Load favorite ids from the server (signed in) — merged into "My Apps". */
  async function refreshFavorites() {
    if (!user.value) {
      favorites.value = new Set();
      return;
    }
    try {
      const res = await api.favorites();
      favorites.value = new Set(res.ids || []);
    } catch {
      favorites.value = new Set();
    }
  }

  async function clearAll() {
    installed.value = [];
    await bridge.storage_delete('installed');
    await bridge.storage_delete('settings');
    chatSessions.value = [];
    activeChatId.value = '';
    ensureChatSession();
    await saveChatHistory();
    lang.value = 'zh';
    setLocale('zh');
    backendUrl.value = await resolveBackendUrl();
    api.setBaseUrl(backendUrl.value);
    await loadStore();
  }

  // ---- auth ----

  async function login(username: string, password: string) {
    authBusy.value = true;
    authError.value = '';
    try {
      const res = await api.login(username.trim(), password);
      if (res.token) saveToken(res.token);
      const me = await api.me();
      user.value = me.user;
      await refreshMyApps();
      await loadContext();
      await loadChatHistory();
      return true;
    } catch (e) {
      authError.value = e instanceof Error ? e.message : String(e);
      return false;
    } finally {
      authBusy.value = false;
    }
  }

  async function register(username: string, password: string) {
    authBusy.value = true;
    authError.value = '';
    try {
      const res = await api.register(username.trim(), password);
      if (res.token) saveToken(res.token);
      const me = await api.me();
      user.value = me.user;
      await refreshMyApps();
      await loadContext();
      await loadChatHistory();
      return true;
    } catch (e) {
      authError.value = e instanceof Error ? e.message : String(e);
      return false;
    } finally {
      authBusy.value = false;
    }
  }

  /** Which login methods this deployment offers (password always, SSO when configured). */
  async function loadProviders() {
    try {
      const res = await api.request<{ ok: boolean; sso?: { enabled: boolean; name: string } }>(
        '/api/auth/providers',
      );
      sso.value = {
        enabled: !!res.sso?.enabled,
        name: res.sso?.name || '',
      };
    } catch {
      sso.value = { enabled: false, name: '' };
    }
  }

  /**
   * Start the enterprise login (OIDC). The backend redirects to the IdP and back to `/`;
   * the session cookie is installed by the callback, so no token ever reaches the URL.
   */
  function loginWithSso() {
    if (!sso.value.enabled) return;
    const redirect = `${location.pathname}${location.search}`.split('?sso')[0] || '/';
    location.href = api.url(
      `/api/auth/sso/start?redirect=${encodeURIComponent(redirect || '/')}`,
    );
  }

  function clearSsoError() {
    ssoError.value = '';
  }

  // ---- contexts: personal space + organizations ----

  /** Load the account's organizations and the currently active context. */
  async function loadContext() {
    if (!user.value) {
      orgs.value = [];
      activeOrg.value = '';
      return;
    }
    try {
      const res = await api.context();
      if (res.ok) {
        orgs.value = res.orgs || [];
        activeOrg.value = res.active || '';
      }
    } catch {
      // keep the previous snapshot on a transient failure
    }
  }

  /** Switch between the personal space ("") and one organization. */
  async function switchOrg(org: string): Promise<boolean> {
    if (org === activeOrg.value) return true;
    try {
      const res = await api.switchContext(org);
      if (!res.ok || !res.token) {
        error.value = res.error || 'switch_failed';
        return false;
      }
      saveToken(res.token);
      activeOrg.value = org;
      // Leave the previous identity's running app and transient UI behind.
      close();
      detail.value = null;
      detailOpen.value = false;
      versions.value = [];
      versionsAppId.value = '';
      void closeAppWindows();
      await loadChatHistory();
      await Promise.all([loadStore(), refreshMyApps(), refreshJobs()]);
      return true;
    } catch (e) {
      error.value = e instanceof Error ? e.message : String(e);
      return false;
    }
  }

  /** Create an organization; returns "" on success, otherwise an error code. */
  async function createOrganization(name: string): Promise<string> {
    try {
      const res = await api.createOrg(name);
      if (!res.ok) return res.error || 'create_failed';
      await loadContext();
      return '';
    } catch (e) {
      return e instanceof Error ? e.message : String(e);
    }
  }

  /** Join an organization with its invite code; returns "" on success. */
  async function joinOrganization(code: string): Promise<string> {
    try {
      const res = await api.joinOrg(code);
      if (!res.ok) return res.error || 'join_failed';
      await loadContext();
      return '';
    } catch (e) {
      return e instanceof Error ? e.message : String(e);
    }
  }

  async function logout() {
    try {
      await api.logout();
    } catch {
      // token may already be invalid
    }
    saveToken(null);
    user.value = null;
    orgs.value = [];
    activeOrg.value = '';
    myApps.value = [];
    myOwned.value = new Set();
    favorites.value = new Set();
    lastGenerated.value = null;
    jobs.value = [];
    hadActiveJob = false;
    stopPolling();
    chatSessions.value = [];
    activeChatId.value = '';
    await loadChatHistory();
  }

  // ---- generation jobs ----

  /** One generation request per row; polled while a job is active so progress survives reloads. */
  const jobs = ref<GenJob[]>([]);
  const jobsLoading = ref(false);
  const activeJob = computed(
    () => jobs.value.find((j) => j.status === 'pending' || j.status === 'generating') || null,
  );

  let pollTimer: number | null = null;
  let hadActiveJob = false;

  function startPolling() {
    if (pollTimer != null) return;
    pollTimer = window.setInterval(() => {
      void refreshJobs();
    }, 2000);
  }

  function stopPolling() {
    if (pollTimer != null) {
      window.clearInterval(pollTimer);
      pollTimer = null;
    }
  }

  async function refreshJobs() {
    if (!user.value) {
      jobs.value = [];
      stopPolling();
      return;
    }
    jobsLoading.value = true;
    try {
      const res = await api.jobs();
      jobs.value = res.jobs || [];
    } catch {
      // keep the previous list on a transient failure
    } finally {
      jobsLoading.value = false;
    }
    const running = !!activeJob.value;
    if (running) {
      hadActiveJob = true;
      startPolling();
    } else {
      stopPolling();
      if (hadActiveJob) {
        hadActiveJob = false;
        await refreshMyApps();
      }
    }
  }

  /**
   * Start a generation job. The user never picks a template or category: the model decides
   * the category and the server infers it when the model does not.
   */
  async function startGenerate(
    description: string,
    opts: {
      share?: string;
      standalone?: boolean;
      deployDomain?: string;
      deployDatabase?: string;
    } = {},
  ) {
    const text = description.trim();
    generateError.value = '';
    if (!text) {
      generateError.value = 'describe_first';
      return null;
    }
    if (!user.value) {
      await restoreSession();
    }
    if (!user.value) {
      generateError.value = 'login_required';
      return null;
    }
    if (!modelReady.value) {
      generateError.value = 'model_setup_required';
      return null;
    }
    generating.value = true;
    lastGenerated.value = null;
    const sessionId = activeChatId.value;
    markSessionRunning(sessionId, true);
    try {
      const res = await api.startGenerate(text, opts.share || 'private', {
        standalone: opts.standalone,
        deployDomain: opts.deployDomain,
        deployDatabase: opts.deployDatabase,
      });
      if (!res.ok) {
        if (res.error === 'job_in_progress') generateError.value = 'job_in_progress';
        else if (res.error === 'needs_detail') generateError.value = 'needs_detail';
        else if (res.error === 'rejected') generateError.value = res.message || 'rejected';
        else generateError.value = res.message || res.error || 'generation failed';
        if (res.job) {
          jobs.value = [res.job, ...jobs.value.filter((j) => j.id !== res.job!.id)];
          if (sessionId) jobSessions.value = { ...jobSessions.value, [res.job.id]: sessionId };
        }
        return null;
      }
      if (res.job) {
        jobs.value = [res.job, ...jobs.value.filter((j) => j.id !== res.job!.id)];
        // Keep the spinner on the conversation that asked for the app.
        if (sessionId) jobSessions.value = { ...jobSessions.value, [res.job.id]: sessionId };
        hadActiveJob = true;
        startPolling();
      }
      return res.job || null;
    } catch (e) {
      generateError.value = e instanceof Error ? e.message : String(e);
      return null;
    } finally {
      generating.value = false;
      markSessionRunning(sessionId, false);
    }
  }

  async function cancelJob(id: string) {
    try {
      const res = await api.cancelJob(id);
      if (res.job) jobs.value = jobs.value.map((j) => (j.id === id ? res.job! : j));
      await refreshJobs();
    } catch (e) {
      error.value = e instanceof Error ? e.message : String(e);
    }
  }

  async function deleteJob(id: string) {
    try {
      const res = await api.deleteJob(id);
      if (res.job) jobs.value = jobs.value.map((j) => (j.id === id ? res.job! : j));
    } catch (e) {
      error.value = e instanceof Error ? e.message : String(e);
    }
  }

  /** Edit the description of a stopped / rejected / incomplete job and run it again. */
  async function retryJob(id: string, description: string) {
    const res = await api.retryJob(id, description.trim());
    if (!res.ok) {
      if (res.error === 'needs_detail') generateError.value = 'needs_detail';
      else if (res.error === 'rejected') generateError.value = res.message || 'rejected';
      else generateError.value = res.message || res.error || 'generation failed';
      return false;
    }
    if (res.job) jobs.value = jobs.value.map((j) => (j.id === id ? res.job! : j));
    hadActiveJob = true;
    startPolling();
    return true;
  }

  // ---- runtime ----

  function findCached(id: string): MarketApp | undefined {
    return (
      lastGenerated.value?.id === id ? lastGenerated.value : undefined
    ) || myApps.value.find((a) => a.id === id) || storeApps.value.find((a) => a.id === id);
  }

  /**
   * Open an app in the built-in runner.
   *   html bundle  → sandboxed iframe (self-contained page)
   *   wasm view ABI → execute `main.wasm` in the browser (html track)
   *   otherwise    → classic renderer (built-in template samples / tree-only apps)
   */
  async function open(app: {
    id: string;
    name: string;
    html?: string | null;
    cloud_keys?: string[];
    deployment?: string;
    external_url?: string;
  }) {
    runnerError.value = '';
    runnerFallback.value = '';
    runnerAppId.value = app.id;
    clearActiveRunner();
    const cloudKeys = cloudKeysOf(app);
    // External app: runs on the user's own server; only its entry URL is registered here.
    if (app.deployment === 'external' && app.external_url) {
      runningApp.value = {
        id: app.id,
        name: app.name,
        html: '',
        mode: 'external',
        url: app.external_url,
        cloudKeys: [],
      };
      return;
    }
    if (app.html) {
      const data = await resolveAppData(app.id, cloudKeys);
      runningApp.value = {
        id: app.id,
        name: app.name,
        html: prepareHtml(app.html, data),
        mode: 'html',
        cloudKeys,
      };
      return;
    }
    runnerLoading.value = true;
    try {
      const detail = await api.app(app.id, lang.value);
      if (!detail.ok || !detail.app) throw new Error(detail.error || 'app not found');
      const target = detail.app;
      const targetCloudKeys = cloudKeysOf(target);
      if (target.html) {
        const data = await resolveAppData(target.id, targetCloudKeys);
        runningApp.value = {
          id: target.id,
          name: target.name,
          html: prepareHtml(target.html, data),
          mode: 'html',
          cloudKeys: targetCloudKeys,
        };
        return;
      }
      try {
        const wasm = await WasmViewRunner.load(api.wasmUrl(target.id));
        setActiveRunner(target.id, wasm);
        runningApp.value = {
          id: target.id,
          name: target.name,
          html: wrapFragment(
            wasm.mount(),
            await resolveAppData(target.id, targetCloudKeys),
          ),
          mode: 'wasm',
          cloudKeys: targetCloudKeys,
        };
        return;
      } catch (e) {
        // No view ABI (legacy console build / template sample): hand it to the classic renderer.
        console.info('[aiapp] wasm has no view ABI, falling back to the classic renderer:', e);
        openLegacy(target.id);
        return;
      }
    } catch (e) {
      runnerError.value = e instanceof Error ? e.message : String(e);
    } finally {
      runnerLoading.value = false;
    }
  }

  /** Forward a `data-action` click from the app iframe into the running wasm instance. */
  function dispatchAction(name: string, args: Record<string, unknown>) {
    const app = runningApp.value;
    if (!app || app.mode !== 'wasm') return;
    const runner = activeRunner(app.id);
    if (!runner) return;
    try {
      runningApp.value = {
        ...app,
        html: wrapFragment(runner.dispatch({ name, args }), loadAppData(app.id)),
      };
    } catch (e) {
      runnerError.value = e instanceof Error ? e.message : String(e);
    }
  }

  /** Fall back to the legacy embedded renderer (template samples, no generated HTML). */
  function openLegacy(id: string) {
    runningApp.value = null;
    runnerError.value = '';
    runnerAppId.value = id;
    runnerFallback.value = api.renderUrl(id, lang.value);
  }

  /** Deep link the desktop client handles: `aiapp://open?app=<id>&backend=<url>`. */
  function desktopDeepLink(id: string) {
    return deepLink(id, { backend: backendUrl.value, lang: lang.value });
  }

  /**
   * Start an app.
   *   desktop shell → always a dedicated native window (`app-<id>`), one window per app;
   *   browser       → run it inline when it targets `universal` and needs no native capability,
   *                   otherwise hand it to the desktop client through `aiapp://`.
   */
  async function launch(app: MarketApp) {
    if (isDesktopShell.value) {
      try {
        await openAppWindow(app.id, {
          title: app.name,
          backend: backendUrl.value,
          lang: lang.value,
        });
        return;
      } catch (e) {
        // Window creation is the only path on desktop; fall back to the in-shell runner.
        console.warn('[aiapp] failed to open the app window, running it in the shell:', e);
        await open(app);
        return;
      }
    }
    if (canRunHere(app)) {
      await open(app);
      return;
    }
    await openOnDesktop(app);
  }

  /**
   * Web → desktop hand-off. Fires `aiapp://open?app=<id>`; when the browser found no handler
   * the copy-link prompt is shown instead of pretending the client started.
   */
  async function openOnDesktop(app: MarketApp) {
    const url = desktopDeepLink(app.id);
    try {
      const started = await launchApp(app.id, {
        backend: backendUrl.value,
        lang: lang.value,
      });
      if (started) return;
    } catch {
      // fall through to the prompt
    }
    clientPrompt.value = { app, url };
  }

  function closeClientPrompt() {
    clientPrompt.value = null;
  }

  async function run(id: string) {
    const cached = findCached(id);
    if (cached) {
      await launch(cached);
      return;
    }
    // Desktop: open the dedicated window right away; it resolves its own metadata.
    if (isDesktopShell.value) {
      try {
        await openAppWindow(id, { backend: backendUrl.value, lang: lang.value });
        return;
      } catch {
        // fall through to the in-shell loader
      }
    }
    // Full metadata is required to decide where the app runs (platforms / capabilities).
    try {
      const detail = await api.app(id, lang.value);
      if (detail.ok && detail.app) {
        await launch(detail.app);
        return;
      }
    } catch {
      // fall through to a plain open
    }
    const local = installed.value.find((a) => a.id === id);
    await open({ id, name: local?.name || id });
  }

  /** Load one app by id and render it (app windows and deep links). */
  async function openById(id: string) {
    runnerError.value = '';
    runnerFallback.value = '';
    runnerLoading.value = true;
    try {
      const detail = await api.app(id, lang.value);
      if (detail.ok && detail.app) {
        await open(detail.app);
        return;
      }
      runnerError.value = detail.error || 'app not found';
    } catch (e) {
      runnerError.value = e instanceof Error ? e.message : String(e);
    } finally {
      runnerLoading.value = false;
    }
  }

  function close() {
    runningApp.value = null;
    runnerError.value = '';
    runnerFallback.value = '';
    clearActiveRunner();
  }

  function renderUrl(id: string) {
    return api.renderUrl(id, lang.value);
  }

  return {
    // state
    lang,
    backendUrl,
    isDesktopShell,
    installed,
    storeApps,
    features,
    myApps,
    myOwned,
    favorites,
    platformFilter,
    clientPrompt,
    usage,
    versions,
    versionsAppId,
    chatMessages,
    chatBusy,
    chatError,
    skills,
    templates,
    user,
    modelReady,
    singleUser,
    checkModelSetup,
    orgs,
    activeOrg,
    loading,
    error,
    platform,
    renderer,
    runningApp,
    runnerLoading,
    runnerError,
    runnerAppId,
    runnerFallback,
    tab,
    search,
    sortMode,
    ready,
    generating,
    generateError,
    lastGenerated,
    jobs,
    jobsLoading,
    activeJob,
    authBusy,
    authError,
    detail,
    detailOpen,
    detailBusy,
    sso,
    ssoError,
    // derived
    installedIds,
    favoriteIds,
    filteredStore,
    sortedStore,
    availablePlatforms,
    myCreated,
    myFavorites,
    // actions
    init,
    initStandalone,
    openById,
    openOnDesktop,
    loadStore,
    loadTemplates,
    refreshMyApps,
    refreshFavorites,
    setLang,
    toggleFavorite,
    uninstall,
    deleteApp,
    clearAll,
    isFavorite,
    isInstalled,
    canRunHere,
    desktopDeepLink,
    launch,
    closeClientPrompt,
    login,
    register,
    logout,
    loadContext,
    switchOrg,
    createOrganization,
    joinOrganization,
    loadProviders,
    loginWithSso,
    clearSsoError,
    startGenerate,
    refreshJobs,
    cancelJob,
    deleteJob,
    retryJob,
    loadUsage,
    claimAdBonus,
    loadVersions,
    rollbackVersion,
    createExternal,
    publishApp,
    showAppDetail,
    sendChat,
    pushChatMessage,
    isChatSessionBusy,
    chatSessions,
    activeChatId,
    newChat,
    selectChat,
    deleteChat,
    activeCapability,
    activeSkills,
    activeConnectors,
    connectorLinks,
    connectorLink,
    connectorConnected,
    connectConnector,
    disconnectConnector,
    setChatCapability,
    toggleChatSkill,
    toggleChatConnector,
    getActiveDraft,
    setActiveDraft,
    open,
    openLegacy,
    dispatchAction,
    applyStorageEvent,
    run,
    close,
    renderUrl,
  };
});
