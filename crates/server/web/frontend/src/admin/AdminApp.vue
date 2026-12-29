<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue';
import {
  ElButton,
  ElCheckbox,
  ElDialog,
  ElForm,
  ElFormItem,
  ElInput,
  ElMessage,
  ElMessageBox,
  ElOption,
  ElSelect,
  ElTable,
  ElTableColumn,
  ElTag,
} from 'element-plus';
import { errorToast } from '../shared/copy';
import CopyChip from '../components/CopyChip.vue';

interface AdminUser {
  id: string;
  name: string;
  role: string;
  status: string;
  apps_generated: number;
  launches: number;
  incentive: number;
}
interface AdminApp {
  id: string;
  name: string;
  description: string;
  owner: string;
  category: string;
  share: string;
  status: string;
  kind: string;
  version: string;
  pending_version?: string;
  platforms: string[];
  tags: string[];
  launches: number;
  report: string;
  review_note: string;
  created_at: string;
}
interface Stats {
  total_apps: number;
  published: number;
  reviewing: number;
  disabled: number;
  total_launches: number;
  total_users: number;
  active_users: number;
  total_incentive: number;
  top_apps: AdminApp[];
  users: AdminUser[];
}
interface Alert {
  id: string;
  source: string;
  ref_id: string;
  user_id: string;
  text: string;
  terms: string;
  status: string;
  created_at: string;
}
interface SsoConfig {
  enabled: boolean;
  display_name: string;
  issuer: string;
  client_id: string;
  scopes: string;
  allowed_domains: string[];
  admin_groups: string[];
  default_role: string;
  auto_create: boolean;
  org: string;
  plan: string;
  secret_set?: boolean;
  redirect_uri?: string;
}

const CATEGORIES: [string, string][] = [
  ['tool', '工具'],
  ['office', '办公'],
  ['entertainment', '娱乐'],
  ['game', '游戏'],
  ['family', '家庭'],
  ['life', '生活'],
  ['industry', '行业'],
  ['other', '其他'],
];

type StaffRole = 'admin' | 'ops' | 'finance' | 'support';

const STAFF_ROLES: StaffRole[] = ['admin', 'ops', 'finance', 'support'];

interface MenuItem {
  key: 'stats' | 'subscribe' | 'users' | 'apps' | 'alerts' | 'prompt' | 'sso' | 'license';
  label: string;
  roles: StaffRole[];
}

/** 菜单即权限：每个角色只看到自己职责内的入口。 */
const menus: MenuItem[] = [
  { key: 'stats', label: '概览', roles: ['admin', 'ops', 'finance', 'support'] },
  { key: 'subscribe', label: '订阅', roles: ['admin', 'finance'] },
  { key: 'users', label: '人员管理', roles: ['admin', 'ops'] },
  { key: 'apps', label: '应用审核', roles: ['admin', 'ops'] },
  { key: 'alerts', label: '内容预警', roles: ['admin', 'ops'] },
  { key: 'prompt', label: '生成提示词', roles: ['admin'] },
  { key: 'sso', label: '企业登录', roles: ['admin'] },
  { key: 'license', label: '授权', roles: ['admin', 'finance'] },
];

const me = ref<AdminUser | null>(null);
const loginOpen = ref(false);
const loginBusy = ref(false);
const loginError = ref('');
const loginForm = reactive({ username: '', password: '' });

const panel = ref<(typeof menus)[number]['key']>('stats');

const myRole = computed<StaffRole>(() => {
  const r = (me.value?.role || 'admin') as StaffRole;
  return STAFF_ROLES.includes(r) ? r : 'support';
});

const visibleMenus = computed(() => menus.filter((m) => m.roles.includes(myRole.value)));

/** 订阅入口：指向商业化站点（开源版不包含计价与签发逻辑）。 */
const SUBSCRIBE_URL =
  (import.meta as any).env?.VITE_SUBSCRIBE_URL || 'http://127.0.0.1:8090/pricing';

function openSubscribe() {
  window.open(SUBSCRIBE_URL, '_blank');
}

function ensurePanelVisible() {
  if (!visibleMenus.value.some((m) => m.key === panel.value)) {
    panel.value = visibleMenus.value[0]?.key || 'stats';
  }
}

const stats = ref<Stats | null>(null);
const apps = ref<AdminApp[]>([]);
const users = ref<AdminUser[]>([]);
const alerts = ref<Alert[]>([]);
const openAlerts = ref(0);

const appStatus = ref('all');
const appCategory = ref('');
const appSearch = ref('');

const promptText = ref('');
const promptVersion = ref('');

const sso = ref<SsoConfig>({
  enabled: false,
  display_name: '',
  issuer: '',
  client_id: '',
  scopes: '',
  allowed_domains: [],
  admin_groups: [],
  default_role: 'user',
  auto_create: true,
  org: 'main',
  plan: 'free',
  secret_set: false,
  redirect_uri: '',
});
const ssoSecret = ref('');
const ssoDomains = ref('');
const ssoGroups = ref('');

const detailOpen = ref(false);
const detailApp = ref<AdminApp | null>(null);
const detailMessages = ref<string[]>([]);
const detailAlerts = ref<Alert[]>([]);

const editOpen = ref(false);
const editForm = reactive({ id: '', name: '', description: '', tags: '', platforms: '' });

async function api<T = any>(path: string, method = 'GET', body?: unknown): Promise<T> {
  const res = await fetch(path, {
    method,
    credentials: 'include',
    headers: body === undefined ? undefined : { 'Content-Type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const data = await res.json().catch(() => null);
  if (!res.ok || (data && data.ok === false)) {
    throw new Error(data?.error || data?.message || `HTTP ${res.status}`);
  }
  return data as T;
}

function errText(e: unknown) {
  return e instanceof Error ? e.message : String(e);
}

function catLabel(id: string) {
  return CATEGORIES.find(([k]) => k === id)?.[1] || id || '其他';
}
function statusLabel(status: string) {
  return ({ draft: '草稿', reviewing: '审核中', published: '已发布', disabled: '已停用' } as Record<string, string>)[status] || status;
}
function statusType(status: string) {
  return ({ draft: 'info', reviewing: 'warning', published: 'success', disabled: 'danger' } as Record<string, string>)[status] || 'info';
}
function shareLabel(share: string) {
  return ({ private: '个人', org: '企业内', public: '公开' } as Record<string, string>)[share] || share;
}
function ownerName(id: string) {
  return users.value.find((u) => u.id === id)?.name || id;
}
function risk(id: string) {
  return alerts.value.some((a) => a.status === 'open' && a.ref_id === id);
}

const statCards = computed(() => [
  { label: '应用总数', value: stats.value?.total_apps ?? 0 },
  { label: '审核中', value: stats.value?.reviewing ?? 0 },
  { label: '用户总数', value: stats.value?.total_users ?? 0 },
  { label: '总启动次数', value: stats.value?.total_launches ?? 0 },
]);

const filteredApps = computed(() => {
  const q = appSearch.value.trim().toLowerCase();
  return apps.value.filter((a) => {
    if (appStatus.value !== 'all' && a.status !== appStatus.value) return false;
    if (appCategory.value && a.category !== appCategory.value) return false;
    if (q && !(`${a.name} ${a.description || ''}`.toLowerCase().includes(q))) return false;
    return true;
  });
});

async function loadStats() {
  stats.value = await api<Stats>('/api/admin/stats');
}
async function loadApps() {
  const [a, u, al] = await Promise.all([
    api<{ apps: AdminApp[] }>('/api/admin/apps'),
    api<{ users: AdminUser[] }>('/api/admin/users'),
    api<{ alerts: Alert[]; open_count: number }>('/api/admin/alerts'),
  ]);
  apps.value = a.apps || [];
  users.value = u.users || [];
  alerts.value = al.alerts || [];
  openAlerts.value = al.open_count || 0;
}
async function loadUsers() {
  users.value = (await api<{ users: AdminUser[] }>('/api/admin/users')).users || [];
}
async function loadAlerts() {
  const d = await api<{ alerts: Alert[]; open_count: number }>('/api/admin/alerts');
  alerts.value = d.alerts || [];
  openAlerts.value = d.open_count || 0;
}
async function loadPrompt() {
  const d = await api<{ prompt: string; version: string }>('/api/admin/prompt');
  promptText.value = d.prompt || '';
  promptVersion.value = d.version || '';
}
function assignSso(cfg: SsoConfig) {
  sso.value = { ...sso.value, ...cfg };
  ssoDomains.value = (cfg.allowed_domains || []).join(', ');
  ssoGroups.value = (cfg.admin_groups || []).join(', ');
  ssoSecret.value = '';
}
async function loadSso() {
  const d = await api<{ config: SsoConfig }>('/api/admin/sso');
  assignSso(d.config);
}

async function setRole(row: AdminUser, role: string) {
  const d = await api<{ ok: boolean; error?: string }>('/api/admin/user/role', 'POST', {
    id: row.id,
    role,
  });
  if (!d.ok) {
    errorToast(d.error || '修改失败');
    return;
  }
  row.role = role;
  ElMessage.success('角色已更新');
}

async function loadPanel() {
  try {
    if (panel.value === 'stats') await loadStats();
    else if (panel.value === 'apps') await loadApps();
    else if (panel.value === 'users') await loadUsers();
    else if (panel.value === 'alerts') await loadAlerts();
    else if (panel.value === 'prompt') await loadPrompt();
    else if (panel.value === 'sso') await loadSso();
    else if (panel.value === 'license') await loadLicense();
  } catch (e) {
    errorToast(errText(e));
  }
}

function setPanel(key: (typeof menus)[number]['key']) {
  panel.value = key;
  void loadPanel();
}

async function init() {
  try {
    const d = await api<{ ok: boolean; user?: AdminUser }>('/api/auth/me');
    if (d.user && STAFF_ROLES.includes(d.user.role as StaffRole)) {
      me.value = d.user;
      loginOpen.value = false;
      ensurePanelVisible();
      await loadPanel();
      return;
    }
  } catch {
    // not logged in
  }
  loginOpen.value = true;
}

async function doLogin() {
  loginError.value = '';
  if (!loginForm.username.trim() || !loginForm.password) {
    loginError.value = '请输入用户名和密码';
    return;
  }
  loginBusy.value = true;
  try {
    const d = await api<{ user?: AdminUser }>('/api/auth/login', 'POST', {
      username: loginForm.username.trim(),
      password: loginForm.password,
    });
    if (!d.user || !STAFF_ROLES.includes(d.user.role as StaffRole)) {
      throw new Error('需要管理权限');
    }
    me.value = d.user;
    loginOpen.value = false;
    loginForm.password = '';
    ensurePanelVisible();
    await loadPanel();
  } catch (e) {
    loginError.value = errText(e);
  } finally {
    loginBusy.value = false;
  }
}

async function logout() {
  try {
    await api('/api/auth/logout', 'POST');
  } catch {
    // ignore
  }
  me.value = null;
  loginOpen.value = true;
}

async function review(app: AdminApp, action: 'approve' | 'reject') {
  let note = '';
  if (action === 'reject') {
    try {
      const r = await ElMessageBox.prompt('请填写驳回原因（可留空）', '驳回应用', {
        inputPlaceholder: '原因',
        confirmButtonText: '确定',
        cancelButtonText: '取消',
      });
      note = r.value || '';
    } catch {
      return;
    }
  }
  try {
    await api('/api/admin/app/review', 'POST', { id: app.id, action, note });
    ElMessage.success('操作成功');
    await Promise.all([loadApps(), loadStats()]);
  } catch (e) {
    errorToast(errText(e));
  }
}

async function changeStatus(app: AdminApp, action: 'unpublish' | 'disable' | 'enable' | 'publish') {
  let note = '';
  if (action === 'unpublish') {
    try {
      const r = await ElMessageBox.prompt('下架原因会展示给应用所有者', '下架应用', {
        inputPlaceholder: '原因',
        confirmButtonText: '确定',
        cancelButtonText: '取消',
      });
      note = r.value || '';
    } catch {
      return;
    }
    if (!note.trim()) {
      ElMessage.warning('下架必须填写原因');
      return;
    }
  }
  try {
    await api('/api/admin/app/status', 'POST', { id: app.id, action, note });
    ElMessage.success('操作成功');
    await Promise.all([loadApps(), loadStats()]);
  } catch (e) {
    errorToast(errText(e));
  }
}

async function removeApp(app: AdminApp) {
  try {
    await ElMessageBox.confirm(`确定删除「${app.name}」？该操作不可恢复。`, '删除应用', {
      type: 'warning',
      confirmButtonText: '删除',
      cancelButtonText: '取消',
    });
  } catch {
    return;
  }
  try {
    await api('/api/admin/app/delete', 'POST', { id: app.id });
    ElMessage.success('已删除');
    await Promise.all([loadApps(), loadStats()]);
  } catch (e) {
    errorToast(errText(e));
  }
}

function openEdit(app: AdminApp) {
  editForm.id = app.id;
  editForm.name = app.name;
  editForm.description = app.description || '';
  editForm.tags = (app.tags || []).join(', ');
  editForm.platforms = (app.platforms || []).join(', ');
  editOpen.value = true;
}
async function submitEdit() {
  try {
    await api('/api/admin/app/edit', 'POST', {
      id: editForm.id,
      name: editForm.name,
      description: editForm.description,
      tags: editForm.tags.split(',').map((s) => s.trim()).filter(Boolean),
      platforms: editForm.platforms.split(',').map((s) => s.trim()).filter(Boolean),
    });
    editOpen.value = false;
    ElMessage.success('已保存');
    await loadApps();
  } catch (e) {
    errorToast(errText(e));
  }
}

async function openDetail(app: AdminApp) {
  try {
    if (!alerts.value.length) await loadAlerts();
    const d = await api<{ app?: AdminApp; messages?: string[]; source_prompt?: string }>(
      `/api/app/${encodeURIComponent(app.id)}`,
    );
    detailApp.value = d.app || app;
    detailMessages.value =
      d.messages && d.messages.length ? d.messages : d.source_prompt ? [d.source_prompt] : [];
    detailAlerts.value = alerts.value.filter((a) => a.ref_id === app.id);
    detailOpen.value = true;
  } catch (e) {
    errorToast(errText(e));
  }
}

async function toggleUser(user: AdminUser) {
  try {
    await api('/api/admin/user/toggle', 'POST', {
      id: user.id,
      action: user.status === 'active' ? 'disable' : 'enable',
    });
    ElMessage.success('操作成功');
    await loadUsers();
    if (panel.value === 'stats') await loadStats();
  } catch (e) {
    errorToast(errText(e));
  }
}

async function resolveAlert(alert: Alert) {
  try {
    await api('/api/admin/alert/resolve', 'POST', { id: alert.id });
    ElMessage.success('已处理');
    await loadAlerts();
  } catch (e) {
    errorToast(errText(e));
  }
}

async function savePrompt() {
  try {
    const d = await api<{ prompt: string }>('/api/admin/prompt', 'POST', { prompt: promptText.value });
    promptText.value = d.prompt || promptText.value;
    ElMessage.success('已保存并生效');
    await loadPrompt();
  } catch (e) {
    errorToast(errText(e));
  }
}
async function resetPrompt() {
  try {
    await ElMessageBox.confirm('恢复内置默认提示词？当前编辑会被覆盖。', '恢复默认', {
      type: 'warning',
      confirmButtonText: '恢复',
      cancelButtonText: '取消',
    });
  } catch {
    return;
  }
  try {
    const d = await api<{ prompt: string }>('/api/admin/prompt/reset', 'POST');
    promptText.value = d.prompt || '';
    ElMessage.success('已恢复默认');
    await loadPrompt();
  } catch (e) {
    errorToast(errText(e));
  }
}

async function saveSso() {
  try {
    const d = await api<{ config: SsoConfig }>('/api/admin/sso', 'POST', {
      enabled: sso.value.enabled,
      display_name: sso.value.display_name,
      issuer: sso.value.issuer,
      client_id: sso.value.client_id,
      client_secret: ssoSecret.value,
      scopes: sso.value.scopes,
      allowed_domains: ssoDomains.value.split(',').map((s) => s.trim()).filter(Boolean),
      admin_groups: ssoGroups.value.split(',').map((s) => s.trim()).filter(Boolean),
      default_role: sso.value.default_role,
      auto_create: sso.value.auto_create,
      org: sso.value.org,
      plan: sso.value.plan,
    });
    assignSso(d.config);
    ElMessage.success('已保存');
  } catch (e) {
    errorToast(errText(e));
  }
}
async function testSso() {
  try {
    const d = await api<{ ok: boolean; authorization_endpoint?: string; error?: string }>(
      '/api/admin/sso/test',
      'POST',
      { issuer: sso.value.issuer },
    );
    if (d.ok) ElMessage.success(`连接成功：${d.authorization_endpoint || ''}`);
    else errorToast(d.error || '连接失败');
  } catch (e) {
    errorToast(errText(e));
  }
}

// ---- 授权（在线校验 / 续期） ----
interface LicenseInfo {
  valid: boolean;
  reason: string;
  state: string;
  days_left: number;
  read_only: boolean;
  company: string;
  sku: string;
  seats: number;
  expire_at: number;
  features: string[];
}
interface LicenseOnline {
  enabled: boolean;
  pro_url: string;
  license_no: string;
  instance_id: string;
  heartbeat_secs: number;
  last_check_at: number;
  last_ok: boolean;
  last_message: string;
  next_check_at: number;
  /** 是否已凭匹配码绑定组织（未绑定时界面显示绑定表单）。 */
  bound: boolean;
  code_masked: string;
  org_name: string;
  bound_at: number;
}
interface LicenseEventRow {
  ts: number;
  kind: string;
  actor: string;
  detail: string;
  expire_at: number;
}

const lic = ref<LicenseInfo | null>(null);
const licOnline = ref<LicenseOnline | null>(null);
const licEvents = ref<LicenseEventRow[]>([]);
const licEnforced = ref(false);
const licBusy = ref(false);
const licMessage = ref('');
const licImportToken = ref('');

const LIC_KIND: Record<string, string> = {
  activate: '在线激活',
  bind: '匹配码绑定',
  unbind: '解绑组织',
  refresh: '在线校验',
  renew: '在线续期',
  import: '离线码导入',
  error: '校验失败',
};

/** 绑定组织表单：授权服务地址 + 匹配码（运营后台新建组织时生成）。 */
const bindForm = reactive({
  pro_url: '',
  code: '',
  name: '',
  base_url: '',
  busy: false,
  error: '',
});

async function bindOrg() {
  if (bindForm.busy) return;
  if (!bindForm.pro_url.trim() || !bindForm.code.trim()) {
    ElMessage.warning('授权服务地址与匹配码必填');
    return;
  }
  bindForm.busy = true;
  bindForm.error = '';
  try {
    const d = await api<{ ok: boolean; message?: string }>('/api/license/bind', 'POST', {
      pro_url: bindForm.pro_url.trim(),
      code: bindForm.code.trim(),
      name: bindForm.name.trim(),
      base_url: bindForm.base_url.trim(),
    });
    bindForm.code = '';
    ElMessage.success(d.message || '组织绑定成功');
    await loadLicense();
  } catch (e) {
    bindForm.error = errText(e);
  } finally {
    bindForm.busy = false;
  }
}

/** 解绑组织：`confirmed` 为假时先弹确认框（更换匹配码那条路已经确认过了）。 */
async function unbindOrg(confirmed = false) {
  if (!confirmed) {
    try {
      await ElMessageBox.confirm('解绑后本服务不再向授权服务校验，已导入的授权文件保留。', '解绑组织', {
        type: 'warning',
      });
    } catch {
      return;
    }
  }
  try {
    await api('/api/license/unbind', 'POST', {});
    ElMessage.success('已解绑组织');
    await loadLicense();
  } catch (e) {
    ElMessage.error(errText(e));
  }
}

/** 更换匹配码：解绑当前组织并回到绑定表单，授权服务地址沿用已填的。 */
async function rebindOrg() {
  try {
    await ElMessageBox.confirm('更换匹配码会解绑当前组织，需要重新填新的匹配码。', '更换匹配码', {
      type: 'warning',
    });
  } catch {
    return;
  }
  const proUrl = licOnline.value?.pro_url || '';
  await unbindOrg(true);
  bindForm.pro_url = proUrl;
}

async function loadLicense() {
  const d = await api<{
    license: LicenseInfo;
    online: LicenseOnline;
    events: LicenseEventRow[];
    enforced: boolean;
  }>('/api/admin/license');
  lic.value = d.license;
  licOnline.value = d.online;
  licEvents.value = d.events || [];
  licEnforced.value = !!d.enforced;
}

/** 立即向授权服务校验：续期后点它就能马上拿到新到期日，不必等心跳。 */
async function refreshLicense() {
  if (licBusy.value) return;
  licBusy.value = true;
  licMessage.value = '';
  try {
    const d = await api<{ ok: boolean; message?: string; renewed?: boolean }>(
      '/api/license/refresh',
      'POST',
      {},
    );
    licMessage.value = d.message || '';
    if (d.renewed) ElMessage.success('续期已生效');
    await loadLicense();
  } catch (e) {
    licMessage.value = errText(e);
  } finally {
    licBusy.value = false;
  }
}

/** 离线兜底：粘贴授权服务签发的 token。 */
async function importLicense() {
  if (licBusy.value || !licImportToken.value.trim()) return;
  licBusy.value = true;
  licMessage.value = '';
  try {
    const d = await api<{ ok: boolean; expire_at?: number }>('/api/license/import', 'POST', {
      token: licImportToken.value.trim(),
    });
    licImportToken.value = '';
    ElMessage.success(`已导入离线码，有效期至 ${fmtDate(d.expire_at || 0)}`);
    await loadLicense();
  } catch (e) {
    licMessage.value = errText(e);
  } finally {
    licBusy.value = false;
  }
}

function fmtTime(ts: number) {
  if (!ts) return '—';
  const d = new Date(ts * 1000);
  const p = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}
function fmtDate(ts: number) {
  if (!ts) return '长期';
  const d = new Date(ts * 1000);
  const p = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}
function licStateLabel(info: LicenseInfo | null) {
  if (!info) return '未知';
  if (info.valid) return '生效中';
  return ({ expired: '已到期', bad_signature: '签名无效', bad_format: '格式错误', missing: '未导入授权' } as Record<string, string>)[
    info.reason
  ] || info.reason;
}
function relativeTime(ts: number) {
  if (!ts) return '尚未校验';
  const diff = Math.max(0, Math.floor(Date.now() / 1000) - ts);
  if (diff < 60) return '刚刚';
  if (diff < 3600) return `${Math.floor(diff / 60)} 分钟前`;
  if (diff < 86400) return `${Math.floor(diff / 3600)} 小时前`;
  return `${Math.floor(diff / 86400)} 天前`;
}
function countdown(ts: number) {
  if (!ts) return '—';
  const diff = ts - Math.floor(Date.now() / 1000);
  if (diff <= 0) return '即将校验';
  if (diff < 3600) return `${Math.ceil(diff / 60)} 分钟后`;
  return `${Math.floor(diff / 3600)} 小时 ${Math.floor((diff % 3600) / 60)} 分后`;
}
function heartbeatText(secs: number) {
  if (!secs) return '—';
  return secs >= 3600 ? `每 ${Math.round(secs / 3600)} 小时自动一次` : `每 ${Math.round(secs / 60)} 分钟自动一次`;
}

onMounted(init);
</script>

<template>
  <div class="admin-shell">
    <header class="admin-header">
      <div class="brand">aiapp 管理后台</div>
      <div class="header-right">
        <span v-if="me" class="who">{{ me.name }}</span>
        <el-button v-if="me" size="small" text @click="logout">退出</el-button>
      </div>
    </header>

    <div class="admin-body">
      <aside class="admin-menu">
        <button
          v-for="m in visibleMenus"
          :key="m.key"
          type="button"
          class="menu-item"
          :class="{ on: panel === m.key }"
          @click="setPanel(m.key)"
        >
          {{ m.label }}
          <span v-if="m.key === 'alerts' && openAlerts" class="badge">{{ openAlerts }}</span>
        </button>
      </aside>

      <main class="admin-main">
        <template v-if="panel === 'stats'">
          <div class="stats-grid">
            <div v-for="s in statCards" :key="s.label" class="stat">
              <div class="num">{{ s.value }}</div>
              <div class="label">{{ s.label }}</div>
            </div>
          </div>
          <div class="card">
            <h3>热门应用</h3>
            <el-table :data="stats?.top_apps || []" size="small">
              <el-table-column prop="name" label="应用" min-width="160" />
              <el-table-column label="状态" width="100">
                <template #default="{ row }">
                  <el-tag size="small" :type="statusType(row.status)">{{ statusLabel(row.status) }}</el-tag>
                </template>
              </el-table-column>
              <el-table-column prop="launches" label="启动" width="90" />
            </el-table>
          </div>
          <div class="card">
            <h3>用户</h3>
            <el-table :data="stats?.users || []" size="small">
              <el-table-column prop="name" label="用户" min-width="140" />
              <el-table-column prop="role" label="角色" width="90" />
              <el-table-column prop="status" label="状态" width="90" />
              <el-table-column prop="apps_generated" label="生成应用" width="110" />
              <el-table-column prop="launches" label="启动" width="90" />
            </el-table>
          </div>
        </template>

        <template v-else-if="panel === 'subscribe'">
          <div class="card">
            <h3>订阅</h3>
            <p class="muted">
              团队多人协作、私有化部署与技术支持由商业化服务提供。
            </p>
            <p class="muted">
              当前为开源版，仅包含客户端、运行时与市场基础能力；订单、授权与计费在运营后台完成。
            </p>
            <el-button type="primary" size="small" @click="openSubscribe">查看订阅方案</el-button>
            <p class="muted" style="margin-top: 12px">
              地址：{{ SUBSCRIBE_URL }}
            </p>
          </div>
        </template>

        <template v-else-if="panel === 'apps'">
          <div class="card">
            <div class="toolbar">
              <el-select v-model="appStatus" size="small" style="width: 130px">
                <el-option label="全部状态" value="all" />
                <el-option label="审核中" value="reviewing" />
                <el-option label="已发布" value="published" />
                <el-option label="草稿" value="draft" />
                <el-option label="已停用" value="disabled" />
              </el-select>
              <el-select v-model="appCategory" size="small" style="width: 130px">
                <el-option label="全部类型" value="" />
                <el-option v-for="[k, l] in CATEGORIES" :key="k" :label="l" :value="k" />
              </el-select>
              <el-input v-model="appSearch" size="small" placeholder="搜索应用名 / 描述" style="width: 220px" clearable />
              <el-button size="small" @click="loadApps">刷新</el-button>
              <span class="muted">{{ filteredApps.length }}/{{ apps.length }}</span>
            </div>

            <el-table :data="filteredApps" size="small">
              <el-table-column label="应用" min-width="220">
                <template #default="{ row }">
                  <div class="app-name">{{ row.name }}</div>
                  <div class="muted">{{ row.id }} · {{ ownerName(row.owner) }}</div>
                  <div class="muted ellipsis">{{ row.description }}</div>
                </template>
              </el-table-column>
              <el-table-column label="状态" width="130">
                <template #default="{ row }">
                  <el-tag size="small" :type="statusType(row.status)">{{ statusLabel(row.status) }}</el-tag>
                  <div class="muted">
                    v{{ row.version }}<span v-if="row.pending_version"> → v{{ row.pending_version }}</span>
                  </div>
                  <div v-if="risk(row.id)" class="risk">⚠ 内容风险</div>
                </template>
              </el-table-column>
              <el-table-column label="类型 / 共享" width="120">
                <template #default="{ row }">
                  <el-tag size="small" type="info">{{ catLabel(row.category) }}</el-tag>
                  <div class="muted">{{ shareLabel(row.share) }}</div>
                </template>
              </el-table-column>
              <el-table-column label="平台" width="120">
                <template #default="{ row }">
                  <span class="muted">{{ (row.platforms || []).join(' / ') || '—' }}</span>
                </template>
              </el-table-column>
              <el-table-column prop="launches" label="启动" width="80" />
              <el-table-column prop="review_note" label="审核意见" width="140" show-overflow-tooltip />
              <el-table-column label="操作" width="320" fixed="right">
                <template #default="{ row }">
                  <div class="actions">
                    <el-button size="small" @click="openDetail(row)">详情</el-button>
                    <el-button v-if="row.status === 'reviewing'" size="small" type="success" @click="review(row, 'approve')">
                      通过
                    </el-button>
                    <el-button v-if="row.status === 'reviewing'" size="small" type="danger" @click="review(row, 'reject')">
                      驳回
                    </el-button>
                    <el-button v-if="row.status === 'published'" size="small" type="warning" @click="changeStatus(row, 'unpublish')">
                      下架
                    </el-button>
                    <el-button v-if="row.status === 'published'" size="small" @click="changeStatus(row, 'disable')">
                      停用
                    </el-button>
                    <el-button v-if="row.status === 'disabled'" size="small" type="success" @click="changeStatus(row, 'enable')">
                      恢复
                    </el-button>
                    <el-button v-if="row.status === 'draft'" size="small" type="success" @click="changeStatus(row, 'publish')">
                      上架
                    </el-button>
                    <el-button size="small" @click="openEdit(row)">编辑</el-button>
                    <el-button size="small" type="danger" plain @click="removeApp(row)">删除</el-button>
                  </div>
                </template>
              </el-table-column>
            </el-table>
          </div>
        </template>

        <template v-else-if="panel === 'users'">
          <div class="card">
            <el-table :data="users" size="small">
              <el-table-column prop="name" label="用户" min-width="140" />
              <el-table-column label="角色" width="150">
                <template #default="{ row }">
                  <el-select
                    :model-value="row.role"
                    size="small"
                    :disabled="row.id === 'u_admin'"
                    @change="(v) => setRole(row, v)"
                  >
                    <el-option label="管理员" value="admin" />
                    <el-option label="运营" value="ops" />
                    <el-option label="财务" value="finance" />
                    <el-option label="客服" value="support" />
                    <el-option label="普通用户" value="user" />
                  </el-select>
                </template>
              </el-table-column>
              <el-table-column prop="status" label="状态" width="90" />
              <el-table-column prop="apps_generated" label="生成应用" width="110" />
              <el-table-column prop="launches" label="启动" width="90" />
              <el-table-column prop="incentive" label="激励" width="90" />
              <el-table-column label="操作" width="110">
                <template #default="{ row }">
                  <el-button
                    size="small"
                    :type="row.status === 'active' ? 'danger' : 'success'"
                    @click="toggleUser(row)"
                  >
                    {{ row.status === 'active' ? '停用' : '启用' }}
                  </el-button>
                </template>
              </el-table-column>
            </el-table>
          </div>
        </template>

        <template v-else-if="panel === 'alerts'">
          <div class="card">
            <div class="toolbar">
              <span>未处理：{{ openAlerts }}</span>
              <el-button size="small" @click="loadAlerts">刷新</el-button>
            </div>
            <el-table :data="alerts" size="small">
              <el-table-column prop="created_at" label="时间" width="170" />
              <el-table-column prop="source" label="来源" width="100" />
              <el-table-column label="命中词" width="140">
                <template #default="{ row }">
                  <el-tag size="small" type="danger">{{ row.terms }}</el-tag>
                </template>
              </el-table-column>
              <el-table-column label="文本" min-width="260">
                <template #default="{ row }">
                  <div class="alert-text">{{ row.text }}</div>
                </template>
              </el-table-column>
              <el-table-column prop="ref_id" label="关联" width="120" />
              <el-table-column label="状态" width="100">
                <template #default="{ row }">
                  <el-tag size="small" :type="row.status === 'open' ? 'danger' : 'success'">
                    {{ row.status === 'open' ? '未处理' : '已处理' }}
                  </el-tag>
                </template>
              </el-table-column>
              <el-table-column label="操作" width="90">
                <template #default="{ row }">
                  <el-button v-if="row.status === 'open'" size="small" @click="resolveAlert(row)">处理</el-button>
                </template>
              </el-table-column>
            </el-table>
          </div>
        </template>

        <template v-else-if="panel === 'prompt'">
          <div class="card">
            <div class="toolbar">
              <el-tag size="small" type="info">版本 {{ promptVersion }}</el-tag>
              <el-button size="small" @click="loadPrompt">刷新</el-button>
            </div>
            <el-input v-model="promptText" type="textarea" :rows="18" />
            <div class="toolbar" style="margin-top: 10px">
              <el-button size="small" type="primary" @click="savePrompt">保存并生效</el-button>
              <el-button size="small" @click="resetPrompt">恢复默认</el-button>
            </div>
          </div>
        </template>

        <template v-else-if="panel === 'sso'">
          <div class="card">
            <el-form label-width="150px" label-position="left">
              <el-form-item label="启用企业登录"><el-checkbox v-model="sso.enabled" /></el-form-item>
              <el-form-item label="显示名称"><el-input v-model="sso.display_name" /></el-form-item>
              <el-form-item label="Issuer"><el-input v-model="sso.issuer" placeholder="https://idp.example.com" /></el-form-item>
              <el-form-item label="Client ID"><el-input v-model="sso.client_id" /></el-form-item>
              <el-form-item label="Client Secret">
                <el-input
                  v-model="ssoSecret"
                  type="password"
                  :placeholder="sso.secret_set ? '已设置，留空表示不修改' : '未设置'"
                />
              </el-form-item>
              <el-form-item label="Scopes"><el-input v-model="sso.scopes" /></el-form-item>
              <el-form-item label="允许邮箱域"><el-input v-model="ssoDomains" placeholder="example.com, foo.com" /></el-form-item>
              <el-form-item label="管理员组"><el-input v-model="ssoGroups" placeholder="aiapp-admins" /></el-form-item>
              <el-form-item label="默认角色"><el-input v-model="sso.default_role" /></el-form-item>
              <el-form-item label="自动创建账号"><el-checkbox v-model="sso.auto_create" /></el-form-item>
              <el-form-item label="归属组织"><el-input v-model="sso.org" /></el-form-item>
              <el-form-item label="默认套餐"><el-input v-model="sso.plan" /></el-form-item>
              <el-form-item v-if="sso.redirect_uri" label="回调地址">
                <span class="muted">{{ sso.redirect_uri }}</span>
              </el-form-item>
            </el-form>
            <div class="toolbar">
              <el-button size="small" type="primary" @click="saveSso">保存</el-button>
              <el-button size="small" @click="testSso">测试连接</el-button>
              <el-button size="small" @click="loadSso">刷新</el-button>
            </div>
          </div>
        </template>

        <template v-else-if="panel === 'license'">
          <div v-if="licOnline && !licOnline.enabled && !licOnline.bound" class="lic-banner bad">
            <span class="lic-dot bad"></span>
            <span class="grow">尚未绑定组织：当前没有来自授权服务的授权，写操作按只读处理。</span>
          </div>
          <div v-else-if="lic && !lic.valid && lic.reason === 'expired'" class="lic-banner bad">
            <span class="lic-dot bad"></span>
            <span class="grow">
              授权已到期（{{ fmtDate(lic.expire_at) }}），写操作已进入只读。登录、查看与导出仍可用。
            </span>
            <el-button size="small" type="primary" :loading="licBusy" @click="refreshLicense">立即校验</el-button>
          </div>
          <div v-else-if="lic && lic.valid && lic.days_left <= 30" class="lic-banner warn">
            <span class="lic-dot warn"></span>
            <span class="grow">
              授权 {{ lic.days_left }} 天后到期（{{ fmtDate(lic.expire_at) }}）。到期后写操作进入只读，续期后自动恢复。
            </span>
            <el-button size="small" :loading="licBusy" @click="refreshLicense">立即校验</el-button>
          </div>

          <div class="stats-grid">
            <div class="stat">
              <div class="num">
                <span class="lic-dot" :class="lic?.valid ? 'ok' : 'bad'"></span>
                {{ licStateLabel(lic) }}
              </div>
              <div class="label">{{ lic?.sku || '—' }} · 席位 {{ lic?.seats ?? 0 }}</div>
            </div>
            <div class="stat">
              <div class="num">{{ lic && lic.expire_at ? `${lic.days_left} 天` : '长期' }}</div>
              <div class="label">到期日 {{ fmtDate(lic?.expire_at || 0) }}</div>
            </div>
            <div class="stat">
              <div class="num">{{ relativeTime(licOnline?.last_check_at || 0) }}</div>
              <div class="label">
                {{ licOnline?.last_check_at ? fmtTime(licOnline?.last_check_at || 0) : '在线校验未启用' }}
              </div>
            </div>
            <div class="stat">
              <div class="num">{{ licOnline?.enabled ? countdown(licOnline?.next_check_at || 0) : '—' }}</div>
              <div class="label">{{ licOnline?.enabled ? heartbeatText(licOnline?.heartbeat_secs || 0) : '沿用本地 license.txt' }}</div>
            </div>
          </div>

          <!-- 未绑定组织：填授权服务地址 + 匹配码 -->
          <div v-if="licOnline && !licOnline.bound" class="card">
            <h3>绑定组织</h3>
            <el-form label-width="150px" label-position="left" size="small">
              <el-form-item label="授权服务地址" required>
                <el-input
                  v-model="bindForm.pro_url"
                  placeholder="http://pro.aiapp.example.com:8090"
                  class="mono"
                />
              </el-form-item>
              <el-form-item label="匹配码" required>
                <el-input v-model="bindForm.code" placeholder="AORG-XXXX-XXXX-XXXX" class="mono" />
              </el-form-item>
              <el-form-item label="本服务名称">
                <el-input v-model="bindForm.name" placeholder="选填，授权服务后台显示用" />
              </el-form-item>
              <el-form-item label="本服务地址">
                <el-input v-model="bindForm.base_url" placeholder="选填，https://ai.example.com" />
              </el-form-item>
              <el-form-item label="实例 ID">
                <span class="mono">{{ licOnline?.instance_id || '—' }}</span>
              </el-form-item>
            </el-form>
            <div class="toolbar">
              <el-button size="small" type="primary" :loading="bindForm.busy" @click="bindOrg">
                绑定并激活
              </el-button>
              <el-button size="small" @click="loadLicense">刷新</el-button>
              <span v-if="bindForm.error" class="lic-err">{{ bindForm.error }}</span>
              <span v-else class="muted">绑定后服务启动自动校验，每 6 小时心跳一次</span>
            </div>
            <div v-if="licMessage" class="muted">{{ licMessage }}</div>
          </div>

          <!-- 已绑定组织：展示绑定关系与校验状态 -->
          <div v-else class="card">
            <h3>
              组织绑定
              <span class="lic-tag ok">已绑定</span>
            </h3>
            <el-form label-width="150px" label-position="left" size="small">
              <el-form-item label="组织">
                <span>{{ licOnline?.org_name || lic?.company || '—' }}</span>
              </el-form-item>
              <el-form-item label="匹配码">
                <span class="mono">{{ licOnline?.code_masked || '—' }}</span>
              </el-form-item>
              <el-form-item label="实例 ID">
                <span class="mono">{{ licOnline?.instance_id || '—' }}</span>
              </el-form-item>
              <el-form-item label="授权服务">
                <span class="mono">{{ licOnline?.pro_url || '—' }}</span>
              </el-form-item>
              <el-form-item label="授权号">
                <span class="mono">{{ licOnline?.license_no || '—' }}</span>
              </el-form-item>
              <el-form-item label="绑定时间">{{ fmtTime(licOnline?.bound_at || 0) }}</el-form-item>
              <el-form-item label="上次结果">
                {{ licOnline?.last_message || '尚未校验' }}
              </el-form-item>
              <el-form-item label="上次时间">{{ fmtTime(licOnline?.last_check_at || 0) }}</el-form-item>
            </el-form>
            <div class="toolbar">
              <el-button size="small" type="primary" :loading="licBusy" @click="refreshLicense">
                立即校验
              </el-button>
              <el-button size="small" @click="rebindOrg">更换匹配码</el-button>
              <el-button size="small" text @click="unbindOrg()">解绑组织</el-button>
              <span v-if="licMessage" class="muted">{{ licMessage }}</span>
              <span v-else class="muted">续期由授权服务下发，无需手工替换 license.txt</span>
            </div>
          </div>

          <div class="card">
            <h3>授权明细</h3>
            <el-form label-width="150px" label-position="left" size="small">
              <el-form-item label="客户"><span>{{ lic?.company || '—' }}</span></el-form-item>
              <el-form-item label="套餐">
                <span>{{ lic?.sku || '—' }}</span>
                <span class="muted" style="margin-left: 12px">席位 {{ lic?.seats ?? 0 }}</span>
              </el-form-item>
              <el-form-item label="到期时间">{{ fmtDate(lic?.expire_at || 0) }}</el-form-item>
              <el-form-item label="功能位">
                <span class="muted">{{ (lic?.features || []).join(' · ') || '—' }}</span>
              </el-form-item>
              <el-form-item label="强制校验">
                <span class="muted">{{ licEnforced ? '已开启（AIAPP_ENFORCE_LICENSE）' : '未开启' }}</span>
              </el-form-item>
              <el-form-item label="当前只读">
                <span class="muted">{{ lic?.read_only ? '是（写操作已拦截）' : '否' }}</span>
              </el-form-item>
            </el-form>
          </div>

          <div class="card">
            <h3>离线码导入</h3>
            <el-input
              v-model="licImportToken"
              type="textarea"
              :rows="3"
              placeholder="AIL2.eyJjb21wYW55Ijoi... 粘贴运营后台生成的离线码"
            />
            <div class="toolbar" style="margin-top: 10px">
              <el-button size="small" :loading="licBusy" @click="importLicense">导入离线码</el-button>
              <span class="muted">
                连不上授权服务时使用（固定期限，最长半年）；在线校验成功后以授权服务签发为准
              </span>
            </div>
          </div>

          <div class="card">
            <h3>绑定与续期记录</h3>
            <el-table :data="licEvents" size="small">
              <el-table-column label="时间" width="170">
                <template #default="{ row }">{{ fmtTime(row.ts) }}</template>
              </el-table-column>
              <el-table-column label="方式" width="110">
                <template #default="{ row }">{{ LIC_KIND[row.kind] || row.kind }}</template>
              </el-table-column>
              <el-table-column prop="detail" label="详情" min-width="240" />
              <el-table-column prop="actor" label="操作人" width="180" />
            </el-table>
            <div v-if="!licEvents.length" class="muted" style="padding: 12px 0">暂无记录</div>
          </div>
        </template>
      </main>
    </div>

    <el-dialog v-model="loginOpen" title="管理员登录" width="380px" :close-on-click-modal="false" :show-close="false">
      <el-form label-position="top" @submit.prevent>
        <el-form-item label="用户名"><el-input v-model="loginForm.username" autocomplete="username" /></el-form-item>
        <el-form-item label="密码">
          <el-input
            v-model="loginForm.password"
            type="password"
            show-password
            autocomplete="current-password"
            @keyup.enter="doLogin"
          />
        </el-form-item>
      </el-form>
      <div v-if="loginError" class="error-row">
        <p class="error">{{ loginError }}</p>
        <CopyChip :text="loginError" />
      </div>
      <template #footer>
        <el-button type="primary" :loading="loginBusy" @click="doLogin">登录</el-button>
      </template>
    </el-dialog>

    <el-dialog v-model="detailOpen" title="应用详情" width="720px">
      <div v-if="detailApp" class="detail">
        <div class="detail-row"><span>应用</span><b>{{ detailApp.name }}</b></div>
        <div class="detail-row"><span>类型</span><b>{{ catLabel(detailApp.category) }} · {{ detailApp.kind }}</b></div>
        <div class="detail-row"><span>状态</span><b>{{ statusLabel(detailApp.status) }} · v{{ detailApp.version }}</b></div>
        <div class="detail-row"><span>共享</span><b>{{ shareLabel(detailApp.share) }}</b></div>
        <div class="detail-row"><span>所有者</span><b>{{ ownerName(detailApp.owner) }}</b></div>
        <div class="detail-row"><span>介绍</span><p>{{ detailApp.description || '—' }}</p></div>
        <h4>用户消息</h4>
        <ol class="msgs">
          <li v-for="(m, i) in detailMessages" :key="i">{{ m }}</li>
          <li v-if="!detailMessages.length" class="muted">暂无</li>
        </ol>
        <h4>内容预警</h4>
        <ul class="alerts">
          <li v-for="a in detailAlerts" :key="a.id">
            <el-tag size="small" type="danger">{{ a.terms }}</el-tag> {{ a.text }}
          </li>
          <li v-if="!detailAlerts.length" class="muted">暂无</li>
        </ul>
      </div>
    </el-dialog>

    <el-dialog v-model="editOpen" title="编辑应用" width="520px">
      <el-form label-position="top">
        <el-form-item label="名称"><el-input v-model="editForm.name" /></el-form-item>
        <el-form-item label="介绍"><el-input v-model="editForm.description" type="textarea" :rows="3" /></el-form-item>
        <el-form-item label="标签（逗号分隔）"><el-input v-model="editForm.tags" /></el-form-item>
        <el-form-item label="平台（逗号分隔）"><el-input v-model="editForm.platforms" /></el-form-item>
      </el-form>
      <template #footer>
        <el-button @click="editOpen = false">取消</el-button>
        <el-button type="primary" @click="submitEdit">保存</el-button>
      </template>
    </el-dialog>
  </div>
</template>

<style scoped>
.admin-shell {
  min-height: 100vh;
  background: #f5f7fa;
}
.admin-header {
  position: sticky;
  top: 0;
  z-index: 20;
  height: 56px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 0 20px;
  background: #111827;
  color: #fff;
}
.brand {
  font-size: 17px;
  font-weight: 700;
  letter-spacing: 0.02em;
}
.header-right {
  display: flex;
  align-items: center;
  gap: 10px;
}
.who {
  font-size: 13px;
  color: #d1d5db;
}
.admin-body {
  display: flex;
  gap: 16px;
  max-width: 1360px;
  margin: 0 auto;
  padding: 16px;
}
.admin-menu {
  width: 190px;
  flex: 0 0 auto;
  height: fit-content;
  position: sticky;
  top: 72px;
  padding: 8px;
  background: #fff;
  border: 1px solid #e5e7eb;
  border-radius: 10px;
}
.menu-item {
  width: 100%;
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 10px 12px;
  border: 0;
  border-radius: 8px;
  background: transparent;
  color: #374151;
  font-size: 13px;
  text-align: left;
  cursor: pointer;
}
.menu-item:hover {
  background: #f3f4f6;
}
.menu-item.on {
  background: #2563eb;
  color: #fff;
}
.badge {
  min-width: 18px;
  height: 18px;
  padding: 0 5px;
  border-radius: 9px;
  background: #ef4444;
  color: #fff;
  font-size: 11px;
  line-height: 18px;
  text-align: center;
}
.admin-main {
  flex: 1;
  min-width: 0;
}
.stats-grid {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 12px;
  margin-bottom: 16px;
}
.stat {
  padding: 16px;
  background: #fff;
  border: 1px solid #e5e7eb;
  border-radius: 10px;
}
.stat .num {
  font-size: 24px;
  font-weight: 700;
  color: #111827;
}
.stat .label {
  margin-top: 4px;
  color: #6b7280;
  font-size: 12px;
}
.card {
  padding: 16px;
  margin-bottom: 16px;
  background: #fff;
  border: 1px solid #e5e7eb;
  border-radius: 10px;
}
.card h3 {
  margin: 0 0 12px;
  font-size: 15px;
}
.toolbar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 10px;
  margin-bottom: 12px;
}
.muted {
  color: #6b7280;
  font-size: 12px;
}
.app-name {
  font-weight: 600;
  font-size: 13px;
}
.ellipsis {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  max-width: 220px;
}
.actions {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}
.risk {
  margin-top: 4px;
  color: #dc2626;
  font-size: 12px;
}
.alert-text {
  max-height: 70px;
  overflow: auto;
  word-break: break-word;
  font-size: 12px;
  color: #374151;
}
.detail-row {
  display: flex;
  gap: 12px;
  padding: 6px 0;
  border-bottom: 1px solid #f3f4f6;
  font-size: 13px;
}
.detail-row > span {
  width: 70px;
  flex: 0 0 auto;
  color: #6b7280;
}
.detail-row p {
  margin: 0;
}
.detail h4 {
  margin: 16px 0 6px;
  font-size: 13px;
}
.msgs {
  margin: 0;
  padding-left: 20px;
  font-size: 13px;
  line-height: 1.6;
  max-height: 200px;
  overflow: auto;
}
.alerts {
  margin: 0;
  padding-left: 0;
  list-style: none;
  font-size: 13px;
  max-height: 180px;
  overflow: auto;
}
.alerts li {
  margin: 6px 0;
}
.error-row {
  display: flex;
  align-items: flex-start;
  gap: 6px;
  margin: 8px 0 0;
}
.error {
  margin: 0;
  flex: 1;
  min-width: 0;
  color: #dc2626;
  font-size: 13px;
  word-break: break-word;
}
@media (max-width: 900px) {
  .stats-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
  .admin-body {
    flex-direction: column;
  }
  .admin-menu {
    width: 100%;
    position: static;
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .menu-item {
    width: auto;
  }
}
  .form-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 12px;
    margin: 12px 0 16px;
  }
  .form-grid label {
    display: block;
    font-size: 12px;
    color: #8a93a3;
    margin-bottom: 4px;
  }
  .mono {
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
  }
  .plans {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 14px;
    margin: 16px 0;
  }
  .plan {
    border: 1px solid #2a2f3a;
    border-radius: 12px;
    padding: 18px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .plan.featured {
    border-color: #4f8cff;
  }
  .plan h4 {
    margin: 0;
    font-size: 15px;
  }
  .plan-price {
    font-size: 22px;
    font-weight: 700;
    color: #4f8cff;
  }
  .plan ul {
    list-style: none;
    padding: 0;
    margin: 0 0 8px;
    font-size: 12.5px;
    color: #9aa3b2;
    display: flex;
    flex-direction: column;
    gap: 5px;
  }
  .plan .el-button {
    margin-top: auto;
  }
  @media (max-width: 900px) {
    .plans {
      grid-template-columns: 1fr;
    }
  }

/* —— 授权页 —— */
.lic-banner {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 10px 14px;
  border-radius: 9px;
  font-size: 13px;
  margin-bottom: 12px;
  border: 1px solid #f59e0b;
  background: rgba(245, 158, 11, 0.1);
}
.lic-banner.bad {
  border-color: #dc2626;
  background: rgba(220, 38, 38, 0.1);
}
.lic-banner .grow { flex: 1; }
.lic-dot {
  display: inline-block;
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: #9ca3af;
  margin-right: 6px;
  vertical-align: middle;
}
.lic-tag {
  font-size: 11px;
  font-weight: 400;
  padding: 1px 8px;
  border-radius: 6px;
  border: 1px solid #d1d5db;
  color: #6b7280;
}
.lic-tag.ok {
  color: #16a34a;
  border-color: rgba(22, 163, 74, 0.45);
}
.lic-err { color: #dc2626; font-size: 12px; }
.lic-dot.ok { background: #16a34a; }
.lic-dot.warn { background: #d97706; }
.lic-dot.bad { background: #dc2626; }
.mono {
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
  font-size: 12px;
}
</style>
