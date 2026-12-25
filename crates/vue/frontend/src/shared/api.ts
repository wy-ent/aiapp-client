/**
 * Unified backend interface client.
 *
 * `aiapp-server` is the single HTTP interface for every client (web shell, desktop shell,
 * Tauri mobile shell, native host App through http_request). This module is the only place
 * that knows route paths, so a backend route change is a one-line edit here.
 *
 * Route map (aiapp-server):
 *   GET  /api/market                → { apps, tags, platforms }
 *   GET  /api/app/:id               → { ok, app, mock_content, error }
 *   GET  /api/app/:id/wasm          → wasm bytes
 *   GET  /                          → web market frontend (also the app renderer, `?app=<id>`)
 *   POST /api/auth/login|logout     → JWT cookie
 *   GET  /api/auth/me               → { ok, user }
 *   POST /api/uninstall             → remove one app from "My Apps"
 */

export interface MarketApp {
  id: string;
  name: string;
  description: string;
  tags: string[];
  /** Target platforms (stable ids): universal / desktop / android / ios / car-denza / car-xiaomi. */
  platforms: string[];
  /** Native capabilities the app depends on; non-empty usually means a browser cannot run it. */
  capabilities?: string[];
  /** Data keys that must be cloud-synced; empty = every key is synced. */
  cloud_keys?: string[];
  template: string;
  version: string;
  owner: string;
  category: string;
  share: string;
  status: string;
  kind: string;
  net: string;
  /** Self-contained HTML produced by the web-experience generator; present = runnable in the browser. */
  html?: string | null;
  /** Launch count (popularity signal for the app list). */
  launches?: number;
  /** Creation timestamp, used by the "rising" sort. */
  created_at?: string;
  /** Review / takedown note from the admin (visible to the owner). */
  review_note?: string;
  /** `hosted` runs on the platform; `external` is the user's own server + domain + database. */
  deployment?: 'hosted' | 'external';
  /** Entry URL of an external app (opened in an isolated iframe). */
  external_url?: string;
  /** Newer version staged for review; the live `version` stays visible until approval. */
  pending_version?: string;
  /** User message that produced the staged version. */
  pending_prompt?: string;
}

/** Account usage of the personal free tier (0 limit = unlimited / paid). */
export interface Usage {
  plan: string;
  apps_used: number;
  apps_limit: number;
  disk_used: number;
  disk_limit: number;
  db_used: number;
  db_limit: number;
  /** Deployment points for public apps (1 point per MB). */
  points: number;
  ad_bonus: number;
}

export interface VersionInfo {
  version: string;
  changelog: string;
  created_at: string;
  bytes: number;
  /** User message to the AI that produced this version. */
  prompt?: string;
  /** Coarse summary of what changed against the previous snapshot. */
  change?: string;
}

export interface ChatAction {
  type: string;
  app_id?: string;
}

export interface ChatResponse {
  ok: boolean;
  reply?: string;
  action?: ChatAction | null;
  skills?: string[];
  error?: string;
}

export interface MarketResponse {
  apps: MarketApp[];
  tags: string[];
  platforms: string[];
  /** Deployment capability flags; hide options the server does not offer. */
  features?: {
    /** "Shared with organization" scope (enterprise / private deployment only). */
    org_share?: boolean;
  };
}

export interface TemplateInfo {
  name: string;
  description: string;
  image: string;
}

export interface GenerateRequest {
  description: string;
  template?: string;
  category?: string;
  share?: string;
  /** Web experience mode: the backend returns a self-contained HTML app runnable in an iframe. */
  experience?: boolean;
  mode?: 'new' | 'update';
  target_id?: string;
}

export interface GenerateResponse {
  ok: boolean;
  app: MarketApp | null;
  error?: string | null;
  build_result?: string | null;
}

/** Lifecycle of one generation request. */
export type JobStatus =
  | 'pending'
  | 'generating'
  | 'completed'
  | 'needs_detail'
  | 'rejected'
  | 'failed'
  | 'canceled'
  | 'deleted';

export interface GenJob {
  id: string;
  user_id: string;
  description: string;
  status: JobStatus;
  /** Reason shown to the user (rejection / failure / what to add to the description). */
  message: string;
  /** Category chosen for the app once the job is completed. */
  category: string;
  /** App produced by this job. */
  app_id: string;
  created_at: string;
  updated_at: string;
  /** Pipeline stage: queued / generating_code / validating / deploying / done. */
  stage?: string;
  /** 0–100 progress while running. */
  percent?: number;
  /** Estimated seconds remaining (0 = unknown). */
  eta_seconds?: number;
}

export interface MyAppsResponse {
  apps: MarketApp[];
  /** Parallel to `apps`: true = owned (manageable), false = only launched. */
  mine: boolean[];
}

export interface AppDetail {
  ok: boolean;
  app: MarketApp | null;
  mock_content?: string | null;
  /** Owner / admin only: the user message that produced this app. */
  source_prompt?: string | null;
  /** Owner / admin only: every user message that touched this app, oldest first. */
  messages?: string[];
  /** True when the stored description is literally a chat message (older generated apps). */
  description_is_prompt?: boolean;
  error?: string | null;
}

export interface CurrentUser {
  id: string;
  name: string;
  role: string;
}

/** An organization the account belongs to (one account, many workspaces). */
export interface Org {
  id: string;
  name: string;
  join_code: string;
  owner_id: string;
  created_at: string;
  /** Role of the current user in this org: owner / admin / member. */
  role: string;
}

const ROUTES = {
  market: '/api/market',
  app: (id: string, lang?: string) =>
    `/api/app/${encodeURIComponent(id)}${lang ? `?lang=${encodeURIComponent(lang)}` : ''}`,
  wasm: (id: string) => `/api/app/${encodeURIComponent(id)}/wasm`,
  data: (id: string) => `/api/app/${encodeURIComponent(id)}/data`,
  myApps: '/api/my-apps',
  favorites: '/api/favorites',
  favorite: '/api/favorite',
  generate: '/api/generate',
  jobs: '/api/jobs',
  jobCancel: '/api/job/cancel',
  jobDelete: '/api/job/delete',
  jobRetry: '/api/job/retry',
  usage: '/api/account/usage',
  settings: '/api/settings',
  settingsTest: '/api/settings/test',
  settingsModels: '/api/settings/models',
  settingsConfig: '/api/settings/config',
  adBonus: '/api/quota/ad-bonus',
  versions: (id: string) => `/api/app/${encodeURIComponent(id)}/versions`,
  rollback: (id: string) => `/api/app/${encodeURIComponent(id)}/rollback`,
  externalApp: '/api/app/external',
  publish: '/api/publish',
  chat: '/api/chat',
  // Classic embedded renderer (template samples / apps without an HTML artifact).
  // `/` is the Vue UI, so the fallback must point at `/legacy` explicitly.
  render: (id: string, lang?: string) =>
    `/legacy?app=${encodeURIComponent(id)}${lang ? `&lang=${encodeURIComponent(lang)}` : ''}`,
  login: '/api/auth/login',
  register: '/api/auth/register',
  logout: '/api/auth/logout',
  me: '/api/auth/me',
  context: '/api/context',
  orgs: '/api/orgs',
  orgJoin: '/api/org/join',
  uninstall: '/api/uninstall',
  delete: '/api/delete',
};

interface RequestOptions {
  method?: string;
  body?: unknown;
  headers?: Record<string, string>;
}

export class AiappApi {
  baseUrl = '';
  /** JWT for cross-origin shells (cookie is used when the UI is served by the backend itself). */
  token = '';

  constructor(baseUrl = '') {
    this.setBaseUrl(baseUrl);
  }

  setBaseUrl(baseUrl: string): this {
    this.baseUrl = String(baseUrl || '').replace(/\/+$/, '');
    return this;
  }

  setToken(token: string | null): this {
    this.token = token || '';
    return this;
  }

  url(path: string): string {
    return `${this.baseUrl}${path}`;
  }

  async request<T = unknown>(path: string, options: RequestOptions = {}): Promise<T> {
    const { method = 'GET', body, headers = {} } = options;
    const auth: Record<string, string> = this.token
      ? { Authorization: `Bearer ${this.token}` }
      : {};
    const init: RequestInit = { method, headers: { ...headers, ...auth }, credentials: 'include' };
    if (body !== undefined) {
      init.headers = { ...headers, ...auth, 'Content-Type': 'application/json' };
      init.body = JSON.stringify(body);
    }
    const res = await fetch(this.url(path), init);
    const text = await res.text();
    let json: unknown = null;
    try {
      json = text ? JSON.parse(text) : null;
    } catch {
      json = null;
    }
    if (!res.ok) {
      const payload = json as { error?: string; message?: string } | null;
      throw new Error(payload?.error || payload?.message || `HTTP ${res.status}`);
    }
    return json as T;
  }

  // ---- catalog ----
  market(): Promise<MarketResponse> {
    return this.request<MarketResponse>(ROUTES.market);
  }

  app(id: string, lang?: string): Promise<AppDetail> {
    return this.request<AppDetail>(ROUTES.app(id, lang));
  }

  templates(): Promise<{ templates: TemplateInfo[] }> {
    return this.request(ROUTES.templates);
  }

  myApps(): Promise<MyAppsResponse> {
    return this.request(ROUTES.myApps);
  }

  /** Ids of apps the signed-in user favorited (requires login). */
  favorites(): Promise<{ ok: boolean; ids: string[] }> {
    return this.request(ROUTES.favorites);
  }

  /** Add / remove one favorite; omit `favorited` to toggle. */
  favorite(id: string, favorited?: boolean): Promise<{ ok: boolean; favorited: boolean }> {
    return this.request(ROUTES.favorite, { method: 'POST', body: { id, favorited } });
  }

  // ---- generation ----
  /** Create a generation job; the server runs it in the background. */
  startGenerate(
    description: string,
    share: string,
    extra: { standalone?: boolean; deployDomain?: string; deployDatabase?: string } = {},
  ): Promise<{
    ok: boolean;
    job?: GenJob;
    error?: string;
    message?: string;
  }> {
    return this.request(ROUTES.generate, {
      method: 'POST',
      body: {
        description,
        experience: true,
        share,
        template: '',
        category: '',
        mode: 'new',
        standalone: extra.standalone ?? false,
        deploy_domain: extra.deployDomain ?? '',
        deploy_database: extra.deployDatabase ?? '',
      },
    });
  }

  /** Generation jobs of the signed-in user, newest first. */
  jobs(): Promise<{ ok: boolean; jobs: GenJob[] }> {
    return this.request(ROUTES.jobs);
  }

  cancelJob(id: string): Promise<{ ok: boolean; job?: GenJob; error?: string }> {
    return this.request(ROUTES.jobCancel, { method: 'POST', body: { id } });
  }

  deleteJob(id: string): Promise<{ ok: boolean; job?: GenJob; error?: string }> {
    return this.request(ROUTES.jobDelete, { method: 'POST', body: { id } });
  }

  retryJob(id: string, description: string): Promise<{
    ok: boolean;
    job?: GenJob;
    error?: string;
    message?: string;
  }> {
    return this.request(ROUTES.jobRetry, { method: 'POST', body: { id, description } });
  }

  /** Synchronous generation (kept for IDE imports and internal flows). */
  generate(req: GenerateRequest): Promise<GenerateResponse> {
    return this.request(ROUTES.generate, { method: 'POST', body: req });
  }

  // ---- settings ----
  settings(): Promise<{
    ok: boolean;
    settings: { ai_api_key: string; ai_base_url: string; ai_model: string; has_key: boolean };
    server?: { backend: string; base_url: string; model: string; single_user?: boolean };
  }> {
    return this.request(ROUTES.settings);
  }

  saveSettings(req: {
    ai_api_key?: string;
    ai_base_url?: string;
    ai_model?: string;
  }): Promise<{ ok: boolean; error?: string }> {
    return this.request(ROUTES.settings, { method: 'POST', body: req });
  }

  testSettings(req: {
    ai_api_key?: string;
    ai_base_url?: string;
    ai_model?: string;
  }): Promise<{ ok: boolean; error?: string }> {
    return this.request(ROUTES.settingsTest, { method: 'POST', body: req });
  }

  listModels(req: {
    ai_api_key?: string;
    ai_base_url?: string;
  }): Promise<{ ok: boolean; models: string[]; error?: string }> {
    return this.request(ROUTES.settingsModels, { method: 'POST', body: req });
  }

  license(): Promise<{
    ok: boolean;
    enforced: boolean;
    license: {
      valid: boolean;
      reason: string;
      state?: string;
      days_left?: number;
      read_only?: boolean;
      company?: string;
      expire_at?: number;
    };
  }> {
    return this.request('/api/license');
  }

  exportMigration(): Promise<{ ok: boolean; schema_version: number; apps: unknown[] }> {
    return this.request('/api/export/migration');
  }

  importMigration(pkg: unknown): Promise<{
    ok: boolean;
    imported: number;
    skipped: number;
    failed: number;
    error?: string;
  }> {
    return this.request('/api/import/migration', { method: 'POST', body: pkg });
  }

  configFile(): Promise<{ ok: boolean; path: string; content: string; error?: string }> {
    return this.request(ROUTES.settingsConfig);
  }

  saveConfigFile(content: string): Promise<{ ok: boolean; path?: string; error?: string }> {
    return this.request(ROUTES.settingsConfig, { method: 'PUT', body: { content } });
  }

  // ---- account usage / quota ----
  usage(): Promise<{ ok: boolean; usage: Usage }> {
    return this.request(ROUTES.usage);
  }

  /** Watch-an-ad reward: one extra app slot. */
  claimAdBonus(): Promise<{ ok: boolean; usage?: Usage; error?: string }> {
    return this.request(ROUTES.adBonus, { method: 'POST' });
  }

  // ---- versions ----
  versions(id: string): Promise<{ ok: boolean; versions: VersionInfo[]; error?: string }> {
    return this.request(ROUTES.versions(id));
  }

  rollback(id: string, version: string): Promise<{ ok: boolean; app?: MarketApp; error?: string }> {
    return this.request(ROUTES.rollback(id), { method: 'POST', body: { version } });
  }

  // ---- external app ----
  createExternal(req: {    name: string;
    description?: string;
    url: string;
    platforms?: string[];
    category?: string;
    share?: string;
  }): Promise<{ ok: boolean; app?: MarketApp; error?: string; message?: string }> {
    return this.request(ROUTES.externalApp, { method: 'POST', body: req });
  }

  /**
   * Submit an app for publishing. The server never publishes directly: the request goes to the
   * review queue and becomes visible only after an admin approves it.
   */
  publish(
    app: MarketApp,
    share: string,
  ): Promise<{ ok: boolean; app?: MarketApp; error?: string }> {
    return this.request(ROUTES.publish, {
      method: 'POST',
      body: {
        id: app.id,
        name: app.name,
        description: app.description,
        tags: app.tags,
        platforms: app.platforms,
        category: app.category,
        share,
        kind: app.kind,
        hide_branding: false,
      },
    });
  }

  // ---- general chat ----
  chat(
    message: string,
    history: { role: string; content: string }[],
    capabilities: string[],
    /** 会话能力与它捆绑的技能 / 连接器（老服务端会忽略这些字段）。 */
    options?: { capability?: string; skills?: string[]; connectors?: string[] },
  ): Promise<ChatResponse> {
    return this.request(ROUTES.chat, {
      method: 'POST',
      body: {
        message,
        history,
        capabilities,
        capability: options?.capability || 'plain',
        skills: options?.skills || [],
        connectors: options?.connectors || [],
      },
    });
  }

  // ---- artifacts / runtime ----
  wasmUrl(id: string): string {
    return this.url(ROUTES.wasm(id));
  }

  /** Cloud data of one app (requires a signed-in user). */
  appData(id: string): Promise<{ ok: boolean; data: Record<string, string> }> {
    return this.request(ROUTES.data(id));
  }

  saveAppData(id: string, data: Record<string, string>): Promise<{ ok: boolean }> {
    return this.request(ROUTES.data(id), { method: 'PUT', body: { data } });
  }

  renderUrl(id: string, lang?: string): string {
    return this.url(ROUTES.render(id, lang));
  }

  // ---- account / library ----
  me(): Promise<{ ok: boolean; user: CurrentUser }> {
    return this.request(ROUTES.me);
  }

  login(username: string, password: string): Promise<{ ok: boolean; token?: string; user?: CurrentUser }> {
    return this.request(ROUTES.login, { method: 'POST', body: { username, password } });
  }

  register(username: string, password: string): Promise<{ ok: boolean; token?: string; user?: CurrentUser }> {
    return this.request(ROUTES.register, { method: 'POST', body: { username, password } });
  }

  logout(): Promise<{ ok: boolean }> {
    return this.request(ROUTES.logout, { method: 'POST' });
  }

  // ---- contexts: personal space + organizations ----

  /** Active context and every organization this account belongs to. */
  context(): Promise<{ ok: boolean; active: string; orgs: Org[] }> {
    return this.request(ROUTES.context);
  }

  /** Switch context ("" = personal); returns a fresh token carrying the new `ctx`. */
  switchContext(org: string): Promise<{
    ok: boolean;
    token?: string;
    active?: string;
    error?: string;
  }> {
    return this.request(ROUTES.context, { method: 'POST', body: { org } });
  }

  createOrg(name: string): Promise<{ ok: boolean; org?: Org; error?: string }> {
    return this.request(ROUTES.orgs, { method: 'POST', body: { name } });
  }

  joinOrg(code: string): Promise<{ ok: boolean; org?: Org; error?: string }> {
    return this.request(ROUTES.orgJoin, { method: 'POST', body: { code } });
  }

  uninstall(id: string): Promise<{ ok: boolean }> {
    return this.request(ROUTES.uninstall, { method: 'POST', body: { id } });
  }

  /** Irreversibly delete one of my apps (record, versions, favorites, artifacts). */
  deleteApp(id: string): Promise<{ ok: boolean; app?: MarketApp; error?: string }> {
    return this.request(ROUTES.delete, { method: 'POST', body: { id } });
  }
}
