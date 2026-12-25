<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue';
import { useI18n } from 'vue-i18n';
import {
  ElAlert,
  ElAside,
  ElButton,
  ElCard,
  ElCheckbox,
  ElContainer,
  ElDialog,
  ElDivider,
  ElDrawer,
  ElEmpty,
  ElForm,
  ElFormItem,
  ElHeader,
  ElInput,
  ElMain,
  ElMenu,
  ElMenuItem,
  ElMessage,
  ElMessageBox,
  ElOption,
  ElPopover,
  ElProgress,
  ElRadio,
  ElRadioGroup,
  ElSelect,
  ElSwitch,
  ElTag,
} from 'element-plus';
import 'element-plus/dist/index.css';
import {
  CAPABILITIES,
  CONNECTOR_IDS,
  SKILL_IDS,
  useAppStore,
  type Capability,
  type ChatDraft,
  type SortMode,
  type TabKey,
} from '../stores/app';
import { AiappApi, type GenJob, type MarketApp } from '../shared/api';
import type { Lang } from '../i18n';
import { openLocalPath, resetAppDockIcon } from '../shared/desktop';
import ModelSettings from '../components/ModelSettings.vue';
import CopyChip from '../components/CopyChip.vue';
import { errorToast } from '../shared/copy';
import { useRunnerHost } from './runnerHost';

// PC / Web layout — Element Plus. Mobile is native (`mobile/ios`, `mobile/android`).
const store = useAppStore();
const { t } = useI18n();
const api = new AiappApi();

/** Labels for the stable platform ids shared with the backend. */
const platformLabels = computed<Record<string, string>>(() => ({
  universal: t('platform_universal'),
  desktop: t('platform_desktop'),
  android: t('platform_android'),
  ios: t('platform_ios'),
  'car-denza': t('platform_car_denza'),
  'car-xiaomi': t('platform_car_xiaomi'),
}));

function platformLabel(id: string) {
  return platformLabels.value[id] || id;
}

const platformOptions = computed(() => [
  { value: 'all', label: t('platform_all') },
  ...store.availablePlatforms.map((p) => ({ value: p, label: platformLabel(p) })),
]);

/** App-list orderings: algorithm first, then the two explicit user choices. */
const sortOptions: { value: SortMode; label: string }[] = [
  { value: 'recommended', label: 'sort_recommended' },
  { value: 'hot', label: 'sort_hot' },
  { value: 'rising', label: 'sort_rising' },
];

function setPlatform(value: string) {
  store.platformFilter = value as typeof store.platformFilter;
}

const nav = computed<{ key: TabKey; label: string; icon: string }[]>(() => [
  { key: 'chat', label: t('chat'), icon: 'chat' },
  { key: 'desktop', label: t('my_apps'), icon: 'apps' },
  { key: 'store', label: t('app_store'), icon: 'store' },
]);

const settingsItem = computed(() => ({ key: 'settings' as TabKey, label: t('settings'), icon: 'settings' }));
const tabTitle = computed(() => nav.value.find((n) => n.key === tab.value)?.label || t('settings'));

const tab = computed({
  get: () => store.tab,
  set: (value: string) => {
    store.tab = value as TabKey;
  },
});

const langDraft = computed<Lang>({
  get: () => store.lang,
  set: (value: string) => store.setLang(value as Lang),
});

// ---- create (merged into the chat surface) ----
const createIdea = ref('');
const createStage = ref<'idle' | 'options'>('idle');
const createCategory = ref('');
const createFeatures = ref<string[]>([]);
const chatLogEl = ref<HTMLElement | null>(null);
const standalone = ref(false);
const deployDomain = ref('');
const deployDatabase = ref('');
const share = ref('private');

const CATEGORY_IDS = [
  'tool',
  'office',
  'entertainment',
  'game',
  'family',
  'life',
  'industry',
  'other',
] as const;

function categoryLabel(id?: string) {
  return id && (CATEGORY_IDS as readonly string[]).includes(id) ? t(`cat_${id}`) : id || t('cat_other');
}

/** Broad intent detection for app creation. */
const CREATE_INTENT =
  /(做|创建|生成|开发|写|帮我|想要|需要|应用|小程序|app|工具|系统|页面|助手|计算器|记账|账单|待办|清单|打卡|游戏|播放|管理|统计|提醒|图片|照片)/i;

/** Operating an existing app (open / use / list / favorite), not creating a new one. */
const OPERATE_INTENT =
  /(打开|运行|启动|使用|查看|列出|显示|收藏|取消收藏|删除|卸载|切换到|进入|记一笔|打卡|记录一下|看看|我的应用|我收藏)/;

function looksLikeOperateIntent(text: string) {
  const value = text.trim();
  // A creation request can contain words like “打开/查看”; the create verb wins.
  return OPERATE_INTENT.test(value) && !/(做|创建|生成|开发|写一)/.test(value);
}

/** Feature options derived from the idea text and the chosen category. */
const FEATURE_RULES: { test: RegExp; options: string[] }[] = [
  { test: /图片|照片|裁剪|滤镜/, options: ['图片裁剪', '滤镜效果', '批量处理', '导出图片'] },
  { test: /记账|账单|花销|收支/, options: ['分类统计', '月度图表', '导出 CSV', '预算提醒'] },
  { test: /待办|任务|清单|todo/i, options: ['优先级', '截止时间', '分类标签', '完成统计'] },
  { test: /打卡|习惯|坚持/, options: ['连续打卡', '日历视图', '完成率图表', '提醒'] },
  { test: /番茄|专注|计时/, options: ['番茄钟', '专注统计', '白噪音', '任务记录'] },
  { test: /游戏|消除|闯关|迷宫/, options: ['关卡设计', '计分排行', '音效', '难度选择'] },
  { test: /数据|报表|统计|sql/i, options: ['图表展示', '筛选条件', '导出数据', '权限控制'] },
];

const featureSuggestions = computed(() => {
  const text = createIdea.value;
  const out: string[] = [];
  for (const rule of FEATURE_RULES) {
    if (rule.test.test(text)) out.push(...rule.options);
  }
  if (createCategory.value === 'office') out.push('任务状态流转', '数据导出');
  else if (createCategory.value === 'life') out.push('数据本地保存', '提醒');
  else if (createCategory.value === 'family') out.push('儿童友好界面', '家长控制');
  else if (createCategory.value === 'industry') out.push('角色权限', '操作日志');
  if (out.length === 0) out.push('简洁界面', '数据自动保存', '移动端适配');
  return [...new Set(out)].slice(0, 8);
});

/** The final generation prompt: the user's words + the selected refinements. */
const composedDescription = computed(() => {
  const parts = [createIdea.value.trim()];
  if (createCategory.value) parts.push(`应用类型：${categoryLabel(createCategory.value)}`);
  if (createFeatures.value.length) parts.push(`需要功能：${createFeatures.value.join('、')}`);
  if (standalone.value) parts.push('独立部署：使用自己的服务器、数据库和域名');
  return parts.filter(Boolean).join('\n');
});

function looksLikeCreateIntent(text: string) {
  return CREATE_INTENT.test(text.trim());
}

/**
 * The chat log is destroyed when the chat tab unmounts, so its scroll offset is
 * kept here and replayed when the tab (or window) comes back.
 */
let chatScrollTop = 0;
/** Previous scrollTop, used to tell a deliberate upward scroll from content growth. */
let chatLastScrollTop = 0;
/** True while the log is pinned to the newest message. */
const chatStickBottom = ref(true);
/** Distance from the bottom still counted as "at the latest message". */
const CHAT_BOTTOM_SLACK = 32;

/** Whether the log is currently showing its newest content. */
function isChatAtBottom(el: HTMLElement) {
  return el.scrollHeight - el.scrollTop - el.clientHeight <= CHAT_BOTTOM_SLACK;
}

/** Record where the log currently sits (offset + whether it is pinned to the bottom). */
function snapshotChatScroll() {
  const el = chatLogEl.value;
  if (!el) return;
  chatScrollTop = el.scrollTop;
  chatLastScrollTop = el.scrollTop;
  chatStickBottom.value = isChatAtBottom(el);
}

/**
 * Only a deliberate upward scroll (scrollTop shrinking) unpins the log.
 * Content growing underneath — streaming text, job progress, inline options —
 * never shrinks scrollTop, so the log keeps following the newest output.
 */
function onChatScroll() {
  const el = chatLogEl.value;
  if (!el) return;
  const st = el.scrollTop;
  if (isChatAtBottom(el)) chatStickBottom.value = true;
  else if (st < chatLastScrollTop - 1) chatStickBottom.value = false;
  chatLastScrollTop = st;
  chatScrollTop = st;
}

/** Jump to the newest message (and stay pinned there). */
function scrollChat() {
  chatStickBottom.value = true;
  void nextTick(() => {
    requestAnimationFrame(() => {
      const el = chatLogEl.value;
      if (!el) return;
      el.scrollTop = el.scrollHeight;
      chatScrollTop = el.scrollTop;
      chatLastScrollTop = el.scrollTop;
    });
  });
}

/** Re-apply the saved offset after the log is re-mounted (tab switch / refocus). */
function restoreChatScroll() {
  if (tab.value !== 'chat') return;
  void nextTick(() => {
    requestAnimationFrame(() => {
      const el = chatLogEl.value;
      if (!el) return;
      // Pinned conversations land on the latest message; scrolled-up readers keep their place.
      el.scrollTop = chatStickBottom.value ? el.scrollHeight : chatScrollTop;
      chatScrollTop = el.scrollTop;
      chatLastScrollTop = el.scrollTop;
    });
  });
}

/**
 * The log grows without new messages too (streaming output, job cards, inline
 * create options), so DOM mutations drive the follow as well.
 */
let chatMutationObserver: MutationObserver | null = null;
let chatResizeObserver: ResizeObserver | null = null;
let chatFollowFrame = 0;

/** Coalesce bursts of DOM changes into one scroll-to-bottom per frame. */
function scheduleChatFollow() {
  if (!chatStickBottom.value || chatFollowFrame) return;
  chatFollowFrame = requestAnimationFrame(() => {
    chatFollowFrame = 0;
    if (!chatStickBottom.value) return;
    const el = chatLogEl.value;
    if (!el) return;
    if (el.scrollHeight - el.scrollTop - el.clientHeight <= 1) return;
    el.scrollTop = el.scrollHeight;
    chatScrollTop = el.scrollTop;
    chatLastScrollTop = el.scrollTop;
  });
}

function stopChatObservers() {
  chatMutationObserver?.disconnect();
  chatMutationObserver = null;
  chatResizeObserver?.disconnect();
  chatResizeObserver = null;
  if (chatFollowFrame) {
    cancelAnimationFrame(chatFollowFrame);
    chatFollowFrame = 0;
  }
}

/** Watch the mounted log for content growth and viewport changes. */
function observeChatLog(el: HTMLElement | null) {
  stopChatObservers();
  if (!el) return;
  chatMutationObserver = new MutationObserver(() => scheduleChatFollow());
  chatMutationObserver.observe(el, {
    childList: true,
    subtree: true,
    characterData: true,
  });
  if (typeof ResizeObserver !== 'undefined') {
    chatResizeObserver = new ResizeObserver(() => scheduleChatFollow());
    chatResizeObserver.observe(el);
  }
}

function resetCreate() {
  createStage.value = 'idle';
  createIdea.value = '';
  createCategory.value = '';
  createFeatures.value = [];
  standalone.value = false;
  deployDomain.value = '';
  deployDatabase.value = '';
}

/** Save the in-progress create options with the active conversation. */
function persistCreateDraft() {
  if (createStage.value !== 'options') {
    store.setActiveDraft(null);
    return;
  }
  const draft: ChatDraft = {
    idea: createIdea.value,
    stage: 'options',
    category: createCategory.value,
    features: [...createFeatures.value],
    share: share.value,
    standalone: standalone.value,
    deployDomain: deployDomain.value,
    deployDatabase: deployDatabase.value,
  };
  store.setActiveDraft(draft);
}

/** Restore the create options that belong to the active conversation. */
function restoreCreateDraft() {
  const draft = store.getActiveDraft() as ChatDraft | null;
  if (!draft || draft.stage !== 'options') {
    resetCreate();
    return;
  }
  createIdea.value = draft.idea || '';
  createStage.value = 'options';
  createCategory.value = draft.category || '';
  createFeatures.value = [...(draft.features || [])];
  share.value = draft.share || 'private';
  standalone.value = !!draft.standalone;
  deployDomain.value = draft.deployDomain || '';
  deployDatabase.value = draft.deployDatabase || '';
}

/** Leave create mode and clear its saved draft. */
function cancelCreate() {
  resetCreate();
  store.setActiveDraft(null);
}

watch(
  () => [
    createStage.value,
    createIdea.value,
    createCategory.value,
    createFeatures.value.slice(),
    share.value,
    standalone.value,
    deployDomain.value,
    deployDatabase.value,
  ],
  () => persistCreateDraft(),
  { deep: true },
);

watch(
  () => store.activeChatId,
  () => {
    restoreCreateDraft();
    scrollChat();
  },
);

// Coming back to the chat tab re-mounts the log: put the reader back at the latest message.
watch(
  () => tab.value,
  (next, prev) => {
    // The watcher runs before the DOM update, so the log is still live when leaving.
    if (prev === 'chat' && next !== 'chat') snapshotChatScroll();
    if (next === 'chat' && prev !== 'chat') restoreChatScroll();
  },
);

// The log element appears/disappears with the tab: follow its content while mounted.
watch(
  chatLogEl,
  (el) => {
    observeChatLog(el);
    if (el) {
      restoreChatScroll();
      scheduleChatFollow();
    }
  },
  { flush: 'post' },
);

// New bubbles keep the log pinned to the bottom, unless the reader scrolled up.
watch(
  () => store.chatMessages.length,
  () => {
    if (chatStickBottom.value) scrollChat();
  },
);

function toggleFeature(feature: string) {
  const set = new Set(createFeatures.value);
  if (set.has(feature)) set.delete(feature);
  else set.add(feature);
  createFeatures.value = [...set];
}

function chooseCategory(id: string) {
  createCategory.value = createCategory.value === id ? '' : id;
}

// Org sharing needs an active organization: never leave "org" selected in the personal space.
watch(
  () => store.activeOrg,
  (org) => {
    if (!org && share.value === 'org') share.value = 'private';
  },
  { immediate: true },
);

const chatErrorText = computed(() => {
  if (!store.chatError) return '';
  if (store.chatError === 'login_required') return t('login_required');
  if (store.chatError === 'model_setup_required') return t('model_setup_required');
  return store.chatError;
});

const generateHint = computed(() => {
  const err = store.generateError;
  if (!err) return '';
  if (err === 'login_required') return t('login_required');
  if (err === 'model_setup_required') return t('model_setup_required');
  if (err === 'describe_first') return t('describe_first');
  if (err === 'job_in_progress') return t('job_in_progress');
  if (err === 'needs_detail') return t('needs_detail');
  if (err === 'rejected') return t('job_rejected_hint');
  return t('generate_failed', { msg: err });
});

async function submitGenerate() {
  const description = composedDescription.value.trim();
  if (!description) {
    ElMessage.warning(t('create_need_detail'));
    return;
  }
  const job = await store.startGenerate(description, {
    share: share.value,
    standalone: standalone.value,
    deployDomain: deployDomain.value,
    deployDatabase: deployDatabase.value,
  });
  if (!job) {
    if (store.generateError === 'login_required' && !store.singleUser) {
      authMode.value = 'login';
      loginOpen.value = true;
    } else if (store.generateError === 'model_setup_required') {
      tab.value = 'settings';
    }
    return;
  }
  if (job) {
    store.pushChatMessage({ role: 'assistant', content: t('create_started') });
    deployDomain.value = '';
    deployDatabase.value = '';
    cancelCreate();
    scrollChat();
  }
}

// ---- generation jobs ----
const JOB_TAG_TYPE: Record<string, string> = {
  pending: 'info',
  generating: 'primary',
  completed: 'success',
  needs_detail: 'warning',
  rejected: 'danger',
  failed: 'danger',
  canceled: 'info',
  deleted: 'info',
};

function jobStatusLabel(status: string) {
  return t(`job_${status}`);
}

const editOpen = ref(false);
const editJob = ref<GenJob | null>(null);
const editText = ref('');

function openEdit(job: GenJob) {
  editJob.value = job;
  editText.value = job.description;
  editOpen.value = true;
}

async function submitEdit() {
  if (!editJob.value) return;
  const ok = await store.retryJob(editJob.value.id, editText.value);
  if (ok) {
    editOpen.value = false;
    editJob.value = null;
  }
}

function startCompleted(job: GenJob) {
  if (job.app_id) void store.run(job.app_id);
}

// ---- create: AI generation, with an optional standalone deployment ----

function fmtSize(bytes: number) {
  if (!bytes) return '0 B';
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(2)} MB`;
}

// ---- version history ----
const versionsOpen = ref(false);
const versionsTitle = computed(() => {
  const app =
    store.myApps.find((a) => a.id === store.versionsAppId) ||
    store.storeApps.find((a) => a.id === store.versionsAppId);
  return app ? `${t('versions')} · ${app.name}` : t('versions');
});
function showVersions(app: MarketApp) {
  versionsOpen.value = true;
  void store.loadVersions(app.id);
}
async function doRollback(version: string) {
  const ok = await store.rollbackVersion(store.versionsAppId, version);
  if (ok) ElMessage.success(t('rollback_done'));
}

/** Delete one of my apps: irreversible, so confirm with an explicit warning first. */
async function confirmDelete(app: MarketApp) {
  try {
    await ElMessageBox.confirm(
      t('delete_app_confirm', { name: app.name }),
      t('delete_app_title'),
      {
        type: 'warning',
        confirmButtonText: t('delete'),
        cancelButtonText: t('close'),
      },
    );
  } catch {
    return; // cancelled
  }
  const ok = await store.deleteApp(app.id);
  if (ok) ElMessage.success(t('app_deleted'));
  else errorToast(t('delete_app_failed', { msg: store.error || '' }));
}

// ---- chat (also the create surface) ----
const chatText = ref('');
function submitChat() {
  const text = chatText.value.trim();
  if (!text) return;
  chatText.value = '';
  skillPicker.value = null;
  // 正文里用 `/技能名` 引用的技能：随这条消息记下来，并由服务端写进提示。
  const referenced = extractSkillRefs(text);

  const operate = looksLikeOperateIntent(text);
  if (operate) cancelCreate();

  // Already refining an app idea: every further message extends the description.
  if (!operate && createStage.value === 'options') {
    createIdea.value = [createIdea.value, text].filter(Boolean).join('\n');
    store.pushChatMessage({ role: 'user', content: text, skills: referenced });
    store.pushChatMessage({ role: 'assistant', content: t('create_refine_ack') });
    scrollChat();
    return;
  }

  if (!operate && looksLikeCreateIntent(text)) {
    createIdea.value = text;
    createStage.value = 'options';
    createCategory.value = '';
    createFeatures.value = [];
    store.pushChatMessage({ role: 'user', content: text, skills: referenced });
    store.pushChatMessage({
      role: 'assistant',
      content: t('create_recognized', { idea: text }),
    });
    scrollChat();
    return;
  }

  void store.sendChat(text, referenced).then(() => {
    if (store.chatError === 'login_required') {
      store.pushChatMessage({ role: 'assistant', content: t('login_to_use') });
    }
    // Only follow the reply if the reader is still pinned to the newest message.
    if (chatStickBottom.value) scrollChat();
  });
  scrollChat();
}
// ---- chat history (one conversation per entry) ----
const sortedChatSessions = computed(() =>
  [...store.chatSessions].sort((a, b) => b.updated_at - a.updated_at),
);

function fmtChatTime(ts: number) {
  if (!ts) return '';
  const d = new Date(ts);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getMonth() + 1}/${d.getDate()} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function startNewChat() {
  persistCreateDraft();
  store.newChat();
  cancelCreate();
  chatText.value = '';
  scrollChat();
}

function openChatSession(id: string) {
  persistCreateDraft();
  store.selectChat(id);
  restoreCreateDraft();
  scrollChat();
}

async function removeChatSession(id: string) {
  try {
    await ElMessageBox.confirm(t('delete_chat_confirm'), t('chat_history'), {
      type: 'warning',
      confirmButtonText: t('delete'),
      cancelButtonText: t('close'),
    });
  } catch {
    return;
  }
  store.deleteChat(id);
  restoreCreateDraft();
}

const chatExamples = computed(() => [
  t('example_tracker'),
  t('example_cropper'),
  t('example_todo'),
]);

/** Hints for using existing apps, not creating new ones. */
const operateExamples = computed(() => {
  const named = store.myApps
    .slice(0, 2)
    .map((a) => a.name)
    .filter(Boolean)
    .map((name) => t('example_open_named', { name }));
  const list = named.length ? named : [t('example_open_any')];
  list.push(t('example_open_list'), t('example_favorites'));
  return [...new Set(list)].slice(0, 4);
});

function useExample(text: string) {
  chatText.value = text;
  submitChat();
}

function openAction(action: { type: string; app_id?: string }) {
  if (action.type === 'open_app' && action.app_id) void store.run(action.app_id);
}
function skillLabel(id: string) {
  // 技能 id 用 `-` 连接（design-draft），i18n 文案键用 `_`（skill_design_draft）。
  return t(`skill_${id.replace(/-/g, '_')}`);
}

/** 连接器标签（connector_<id>）：连接器只放外部服务（企微、飞书、GitLab…）。 */
function connectorLabel(id: string) {
  return t(`connector_${id.replace(/-/g, '_')}`);
}

/** 选择这条对话的能力：自动捆绑该能力的技能（连接器不跟能力走）。 */
function pickCapability(capability: Capability) {
  store.setChatCapability(capability);
}

/** 连接器下拉是否展开。 */
const connectorOpen = ref(false);

/** 连接器下拉折叠态的文案：开 1 个 / 开多个 / 全关。 */
const connectorSummary = computed(() => {
  const active = store.activeConnectors;
  if (!active.length) return t('connectors_off');
  const first = connectorLabel(active[0]);
  if (active.length === 1) return t('connectors_one', { name: first });
  return t('connectors_many', { name: first, n: active.length });
});

function connectorOn(id: string): boolean {
  return store.activeConnectors.includes(id);
}

function connectorDesc(id: string): string {
  return t(`connector_${id.replace(/-/g, '_')}_desc`);
}

/** 这个外部服务是不是已经在本机连上了（没连上的在面板里是「去连接」）。 */
function connectorConnected(id: string): boolean {
  return store.connectorConnected(id);
}

/** 已连接的连接器连到哪（地址 / 群 / 实例）。 */
function connectorAccount(id: string): string {
  return store.connectorLink(id)?.target || '';
}

/** 设置 → 连接器：正在填连接表单的连接器 id（空 = 没在填）。 */
const connectorDraft = ref('');
const connectorTarget = ref('');
const connectorSecret = ref('');
const connectorError = ref('');

function connectorTargetLabel(id: string): string {
  return t(`connector_${id.replace(/-/g, '_')}_target_label`);
}
function connectorTargetPlaceholder(id: string): string {
  return t(`connector_${id.replace(/-/g, '_')}_target_ph`);
}
function connectorSecretLabel(id: string): string {
  return t(`connector_${id.replace(/-/g, '_')}_secret_label`);
}
function connectorSecretPlaceholder(id: string): string {
  return t(`connector_${id.replace(/-/g, '_')}_secret_ph`);
}

/** 展开一个连接器的连接表单：填回已连上的目标，清空凭据框。 */
function startConnectorDraft(id: string) {
  connectorDraft.value = id;
  connectorTarget.value = store.connectorLink(id)?.target || '';
  connectorSecret.value = '';
  connectorError.value = '';
}

function cancelConnectorDraft() {
  connectorDraft.value = '';
  connectorError.value = '';
}

/** 提交连接表单：成功收起表单，失败把错误留在表单下面。 */
async function submitConnectorDraft() {
  const error = await store.connectConnector(
    connectorDraft.value,
    connectorTarget.value,
    connectorSecret.value,
  );
  connectorError.value = error ? t(error) : '';
  if (!error) {
    connectorDraft.value = '';
    connectorSecret.value = '';
  }
}

async function disconnectConnector(id: string) {
  await store.disconnectConnector(id);
  if (connectorDraft.value === id) connectorDraft.value = '';
}

/** 对话面板里未连接那一行的「去连接」：跳到设置 → 连接器并展开它的连接表单。 */
function goConnect(id: string) {
  connectorOpen.value = false;
  startConnectorDraft(id);
  tab.value = 'settings';
  nextTick(() => {
    document.getElementById('connector-settings')?.scrollIntoView({ behavior: 'smooth' });
  });
}

/** 技能说明（`/` 候选的副行）。 */
function skillDesc(id: string): string {
  return t(`skill_${id.replace(/-/g, '_')}_desc`);
}

/** 正在敲的 `/技能`（输入框以 `/<查询>` 结尾时弹出技能候选）。 */
const skillPicker = ref<{ trigger: number; query: string } | null>(null);
const skillCursor = ref(0);

/** `/` 出现在开头或空白 / 括号 / 逗号之后才算技能触发（`https://…` 不算）。 */
function slashStartsAt(chars: string[], index: number): boolean {
  if (index === 0) return true;
  const prev = chars[index - 1];
  return /\s/.test(prev) || '([（【，,：:、'.includes(prev);
}

/** 输入框里正在敲的那个 `/`：返回触发位置与查询串。 */
function skillRefQuery(text: string): { trigger: number; query: string } | null {
  const chars = [...text];
  let index = chars.length;
  while (index > 0) {
    const ch = chars[index - 1];
    if (ch === '/') {
      const start = index - 1;
      if (!slashStartsAt(chars, start)) return null;
      const query = chars.slice(start + 1).join('');
      if (/\s/.test(query)) return null;
      return { trigger: start, query };
    }
    if (/\s/.test(ch)) return null;
    index -= 1;
  }
  return null;
}

/** `/` 技能候选：按名字 / 说明过滤内置技能列表。 */
const skillCandidates = computed(() => {
  const query = (skillPicker.value?.query || '').trim().toLowerCase();
  const items = SKILL_IDS.map((id) => ({
    id,
    name: skillLabel(id),
    desc: skillDesc(id),
  }));
  if (!query) return items;
  return items.filter(
    (item) =>
      item.name.toLowerCase().includes(query) ||
      item.id.toLowerCase().includes(query) ||
      item.desc.toLowerCase().includes(query),
  );
});

watch(chatText, (text) => {
  const next = skillRefQuery(text);
  if (!next) {
    skillPicker.value = null;
    return;
  }
  const current = skillPicker.value;
  if (!current || current.trigger !== next.trigger || current.query !== next.query) {
    skillPicker.value = next;
    skillCursor.value = 0;
  }
});

/** Enter / 点击候选：把 `/技能名 ` 插进正文（不发送）。 */
function acceptSkill(id: string) {
  const state = skillPicker.value;
  if (!state) return;
  const chars = [...chatText.value];
  const before = chars.slice(0, state.trigger).join('');
  const after = chars.slice(state.trigger + 1 + [...state.query].length).join('');
  chatText.value = `${before}/${skillLabel(id)} ${after}`;
  skillPicker.value = null;
  skillCursor.value = 0;
}

/** 输入框按键：技能候选开着时接管上下键 / Enter / Esc。 */
function onComposerKeydown(event: KeyboardEvent) {
  if (!skillPicker.value) return;
  const items = skillCandidates.value;
  if (event.key === 'ArrowDown') {
    event.preventDefault();
    if (items.length) skillCursor.value = (skillCursor.value + 1) % items.length;
    return;
  }
  if (event.key === 'ArrowUp') {
    event.preventDefault();
    if (items.length) skillCursor.value = (skillCursor.value + items.length - 1) % items.length;
    return;
  }
  if (event.key === 'Escape') {
    event.preventDefault();
    skillPicker.value = null;
    return;
  }
  if (event.key === 'Enter' && !event.shiftKey && !event.metaKey && !event.ctrlKey) {
    event.preventDefault();
    const item = items[skillCursor.value];
    if (item) acceptSkill(item.id);
  }
}

/** 从正文里解析 `/技能名` 引用到的技能 id（去重、按出现顺序）。 */
function extractSkillRefs(text: string): string[] {
  const chars = [...text];
  const out: string[] = [];
  let index = 0;
  while (index < chars.length) {
    if (chars[index] !== '/' || !slashStartsAt(chars, index)) {
      index += 1;
      continue;
    }
    const rest = chars.slice(index + 1).join('');
    let matched = '';
    for (const id of SKILL_IDS) {
      const name = skillLabel(id);
      if (!name || !rest.startsWith(name)) continue;
      const after = rest.slice(name.length).charAt(0);
      // 名字后面得是空白 / 标点 / 结尾，不能是 `代码规则X` 这种半截。
      if (after && /[\p{L}\p{N}_-]/u.test(after)) continue;
      if (name.length > matched.length) matched = name;
    }
    if (matched) {
      const id = SKILL_IDS.find((candidate) => skillLabel(candidate) === matched);
      if (id && !out.includes(id)) out.push(id);
      index += 1 + [...matched].length;
      continue;
    }
    let end = index + 1;
    while (end < chars.length && !/\s/.test(chars[end])) end += 1;
    index = end;
  }
  return out;
}

/** Start button: runs here when supported, otherwise asks for the native client. */
async function start(app: MarketApp) {
  await store.launch(app);
}

async function copyClientLink() {
  const prompt = store.clientPrompt;
  if (!prompt) return;
  try {
    await navigator.clipboard.writeText(prompt.url);
    ElMessage.success(t('copied'));
  } catch {
    ElMessage.info(prompt.url);
  }
}

// ---- auth ----
const loginOpen = ref(false);
const authMode = ref<'login' | 'register'>('login');
const authForm = reactive({ username: '', password: '' });

const authTitle = computed(() => (authMode.value === 'login' ? t('login') : t('register')));

// ---- contexts: personal space / organizations ----
const activeOrgName = computed(
  () => store.orgs.find((o) => o.id === store.activeOrg)?.name || '',
);

/** Feishu-style workspace switch: personal space or one of the joined organizations. */
async function switchWorkspace(id: string) {
  if (id === store.activeOrg) return;
  const ok = await store.switchOrg(id);
  if (!ok) {
    errorToast(t('org_switch_failed'));
    return;
  }
  const name = id ? store.orgs.find((o) => o.id === id)?.name || id : t('personal_space');
  ElMessage.success(t('workspace_switched', { name }));
  restoreCreateDraft();
}

const orgOpen = ref(false);
const orgName = ref('');
const orgCode = ref('');

async function createOrg() {
  const name = orgName.value.trim();
  if (!name) return;
  const err = await store.createOrganization(name);
  if (err) {
    errorToast(t('org_create_failed', { msg: err }));
    return;
  }
  orgName.value = '';
  ElMessage.success(t('org_created'));
}

async function joinOrg() {
  const code = orgCode.value.trim();
  if (!code) return;
  const err = await store.joinOrganization(code);
  if (err) {
    errorToast(t('org_join_failed', { msg: err }));
    return;
  }
  orgCode.value = '';
  ElMessage.success(t('org_joined'));
}

// ---- publishing: submit for review (never publishes directly) ----
const publishOpen = ref(false);
const publishTarget = ref<MarketApp | null>(null);
const publishShare = ref<'public' | 'org'>('public');
const publishBusy = ref(false);

const APP_STATUS_TAG: Record<string, string> = {
  draft: 'info',
  reviewing: 'warning',
  published: 'success',
  disabled: 'danger',
};

function appStatusLabel(status: string) {
  return t(`app_status_${status}`);
}

function canPublish(app: MarketApp) {
  return app.status === 'draft' || app.status === 'disabled';
}

function shareLabel(scope: string) {
  if (scope === 'public') return t('share_public');
  if (scope === 'org') return t('share_org');
  return t('share_private');
}

function openPublish(app: MarketApp) {
  publishTarget.value = app;
  publishShare.value = store.activeOrg ? 'org' : 'public';
  publishOpen.value = true;
}

/** The app record behind a finished generation card (may not be in `myApps` yet). */
function appForJob(job: GenJob): MarketApp | null {
  const id = job.app_id;
  if (!id) return null;
  return (
    store.myApps.find((a) => a.id === id) ||
    (store.lastGenerated?.id === id ? store.lastGenerated : null) ||
    store.storeApps.find((a) => a.id === id) ||
    null
  );
}

/** Show "publish" only while the app can still be submitted (draft / disabled). */
function canPublishJob(job: GenJob) {
  const app = appForJob(job);
  return !!app && canPublish(app);
}

/** Publish straight from a finished generation card (the app is already in "My apps"). */
function publishFromJob(job: GenJob) {
  const app = appForJob(job);
  if (app) openPublish(app);
}

async function submitPublish() {
  if (!publishTarget.value) return;
  publishBusy.value = true;
  try {
    const ok = await store.publishApp(publishTarget.value, publishShare.value);
    if (!ok) {
      errorToast(t('publish_failed', { msg: store.error || '' }));
      return;
    }
    ElMessage.success(t('publish_submitted'));
    publishOpen.value = false;
    publishTarget.value = null;
  } finally {
    publishBusy.value = false;
  }
}

/** Human-readable SSO error returned by the callback (`?sso_error=`). */
const ssoErrorText = computed(() => {
  const code = store.ssoError;
  if (!code) return '';
  const key = `sso_err_${code}`;
  const text = t(key);
  return text === key ? t('sso_failed', { msg: code }) : text;
});

watch(
  () => store.ssoError,
  (code) => {
    if (code) errorToast(ssoErrorText.value);
  },
);

function openAuth(mode: 'login' | 'register' = 'login') {
  if (store.singleUser) return;
  authMode.value = mode;
  loginOpen.value = true;
}

async function submitAuth() {
  const ok =
    authMode.value === 'login'
      ? await store.login(authForm.username, authForm.password)
      : await store.register(authForm.username, authForm.password);
  if (ok) {
    loginOpen.value = false;
    authForm.username = '';
    authForm.password = '';
  }
}

async function doLogout() {
  await store.logout();
}

// ---- runner ----
const runnerOpen = computed({
  get: () => !!store.runningApp || !!store.runnerError || !!store.runnerFallback,
  set: (open: boolean) => {
    if (!open) store.close();
  },
});

const runnerTitle = computed(() => store.runningApp?.name || t('run'));

const runnerErrorText = computed(() =>
  store.runnerError === 'no_web_build'
    ? t('no_web_build')
    : t('runner_failed', { msg: store.runnerError }),
);

// Wasm view apps: `data-action` clicks arrive from the sandboxed iframe as postMessage.
// The same host bridge runs in every app window (see `runnerHost.ts`).
const runnerFrame = ref<HTMLIFrameElement | null>(null);
useRunnerHost(runnerFrame, store);

// ---- model settings (standalone: user-supplied OpenAI-compatible endpoint) ----
const showOnboarding = ref(false);
const isStandalone = ref(false);
const upsellDismissed = ref(localStorage.getItem('aiapp_upsell_dismissed') === '1');
const upsellOpen = ref(false);
const showUpsell = computed(() => isStandalone.value && !upsellDismissed.value);

function dismissUpsell() {
  upsellDismissed.value = true;
  localStorage.setItem('aiapp_upsell_dismissed', '1');
}

async function checkOnboarding() {
  try {
    const res = await api.settings();
    if (!res.ok) return;
    isStandalone.value = !!res.server?.single_user;
    showOnboarding.value =
      !!res.server?.single_user &&
      !res.settings.has_key &&
      localStorage.getItem('aiapp_onboarding_skipped') !== '1';
  } catch {
    // Older backend: no onboarding.
  }
}

function skipOnboarding() {
  localStorage.setItem('aiapp_onboarding_skipped', '1');
  showOnboarding.value = false;
}

// ---- edition switch (standalone local / team server) ----
const edition = ref(localStorage.getItem('aiapp_edition') || 'standalone');

async function switchEdition(value: string) {
  localStorage.setItem('aiapp_edition', value);
  if (value === 'team') {
    authMode.value = 'login';
    loginOpen.value = true;
  } else {
    await store.logout();
    await store.checkModelSetup();
    ElMessage.success(t('edition_switched'));
  }
}

// ---- license banner (team edition expiry) ----
const licenseState = ref('');
const licenseDaysLeft = ref(0);
const licenseReadOnly = ref(false);
const licenseBannerDismissed = ref(false);
const showLicenseBanner = computed(
  () =>
    !licenseBannerDismissed.value &&
    (licenseState.value === 'expired' ||
      (licenseState.value === 'active' && licenseDaysLeft.value <= 30)),
);

async function checkLicense() {
  try {
    const res = await api.license();
    if (!res.ok || !res.license) return;
    licenseState.value = res.license.state || res.license.reason || '';
    licenseDaysLeft.value = res.license.days_left ?? 0;
    licenseReadOnly.value = !!res.license.read_only;
  } catch {
    // Older backend: no banner.
  }
}

function contactSupport() {
  ElMessageBox.alert(t('license_contact_hint'), t('contact_support'), {
    confirmButtonText: t('close'),
  });
}

// ---- migration (standalone → team) ----
const migrationInput = ref<HTMLInputElement | null>(null);
const migrating = ref(false);
const migrationResult = ref('');

async function exportMigration() {
  migrating.value = true;
  try {
    const data = await api.exportMigration();
    const blob = new Blob([JSON.stringify(data, null, 2)], { type: 'application/json' });
    const url = URL.createObjectURL(blob);
    const link = document.createElement('a');
    link.href = url;
    link.download = `aiapp-migration-${new Date().toISOString().slice(0, 10)}.json`;
    link.click();
    URL.revokeObjectURL(url);
    ElMessage.success(t('migration_exported'));
  } finally {
    migrating.value = false;
  }
}

async function importMigration(event: Event) {
  const input = event.target as HTMLInputElement;
  const file = input.files?.[0];
  if (!file) return;
  migrating.value = true;
  migrationResult.value = '';
  try {
    const pkg = JSON.parse(await file.text());
    const res = await api.importMigration(pkg);
    if (res.ok) {
      migrationResult.value = t('migration_done', {
        imported: res.imported,
        skipped: res.skipped,
        failed: res.failed,
      });
      await store.refreshMyApps();
    } else {
      migrationResult.value = res.error || t('save_failed');
    }
  } catch (e) {
    migrationResult.value = e instanceof Error ? e.message : String(e);
  } finally {
    migrating.value = false;
    input.value = '';
  }
}

// ---- editable config file (DATA_DIR/config.toml) ----
const configPath = ref('');
const configText = ref('');
const configSaving = ref(false);

async function loadConfigFile() {
  try {
    const res = await api.configFile();
    if (res.ok) {
      configPath.value = res.path;
      configText.value = res.content;
    }
  } catch {
    // Keep the editor empty when the endpoint is unavailable.
  }
}

async function openConfigFile() {
  if (!configPath.value) return;
  try {
    await openLocalPath(configPath.value);
  } catch {
    ElMessage.info(configPath.value);
  }
}

async function saveConfigFile() {
  configSaving.value = true;
  try {
    const res = await api.saveConfigFile(configText.value);
    if (res.ok) {
      configPath.value = res.path || configPath.value;
      ElMessage.success(t('config_saved'));
    } else {
      errorToast(res.error || t('save_failed'));
    }
  } finally {
    configSaving.value = false;
  }
}

// ---- misc ----

async function clearAll() {
  try {
    await ElMessageBox.confirm(t('confirm_clear'), t('clear_data'), {
      type: 'warning',
      confirmButtonText: t('clear_data'),
      cancelButtonText: t('close'),
    });
  } catch {
    return; // cancelled
  }
  await store.clearAll();
  ElMessage.success(t('cleared'));
}

function initial(name?: string) {
  return (name || '?').charAt(0).toUpperCase();
}

// The shell window restores the default Dock icon; a focused mini app sets its own.
function restoreDockIcon() {
  void resetAppDockIcon();
}

/** Refocusing the window can collapse and reset the chat log's scroll offset. */
function onWindowFocus() {
  restoreDockIcon();
  restoreChatScroll();
}

function onVisibilityChange() {
  if (!document.hidden) restoreChatScroll();
}

onMounted(() => {
  window.addEventListener('focus', onWindowFocus);
  document.addEventListener('visibilitychange', onVisibilityChange);
  restoreDockIcon();
  restoreChatScroll();
  void checkOnboarding();
  void checkLicense();
  void loadConfigFile();
});

onBeforeUnmount(() => {
  window.removeEventListener('focus', onWindowFocus);
  document.removeEventListener('visibilitychange', onVisibilityChange);
  stopChatObservers();
});
</script>

<template>
  <div v-if="showOnboarding" class="onboarding">
    <div class="onboarding-card">
      <h2>{{ t('onboarding_title') }}</h2>
      <p class="onboarding-sub">{{ t('onboarding_sub') }}</p>
      <ModelSettings @saved="showOnboarding = false" />
      <div class="onboarding-actions">
        <el-button text @click="skipOnboarding">{{ t('skip_for_now') }}</el-button>
      </div>
      <p class="onboarding-note">{{ t('onboarding_note') }}</p>
    </div>
  </div>
  <el-container class="shell">
    <el-aside width="80px" class="rail">
      <div class="rail-brand">A</div>
      <div class="rail-nav">
        <button
          v-for="item in nav"
          :key="item.key"
          type="button"
          class="rail-item"
          :class="{ on: tab === item.key }"
          :title="item.label"
          @click="tab = item.key"
        >
          <span class="rail-icon">
            <svg
              v-if="item.icon === 'chat'"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="1.8"
              stroke-linecap="round"
              stroke-linejoin="round"
            >
              <path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z" />
            </svg>
            <svg
              v-else-if="item.icon === 'apps'"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="1.8"
              stroke-linecap="round"
              stroke-linejoin="round"
            >
              <rect x="3" y="3" width="7" height="7" rx="2" />
              <rect x="14" y="3" width="7" height="7" rx="2" />
              <rect x="3" y="14" width="7" height="7" rx="2" />
              <rect x="14" y="14" width="7" height="7" rx="2" />
            </svg>
            <svg
              v-else-if="item.icon === 'store'"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="1.8"
              stroke-linecap="round"
              stroke-linejoin="round"
            >
              <path d="M6 2 3 6v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2V6l-3-4z" />
              <line x1="3" y1="6" x2="21" y2="6" />
              <path d="M16 10a4 4 0 0 1-8 0" />
            </svg>
          </span>
        </button>
      </div>

      <div class="rail-bottom">
        <button
          type="button"
          class="rail-item"
          :class="{ on: tab === 'settings' }"
          :title="settingsItem.label"
          @click="tab = 'settings'"
        >
          <span class="rail-icon">
            <svg
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="1.8"
              stroke-linecap="round"
              stroke-linejoin="round"
            >
              <line x1="4" y1="21" x2="4" y2="14" />
              <line x1="4" y1="10" x2="4" y2="3" />
              <line x1="12" y1="21" x2="12" y2="12" />
              <line x1="12" y1="8" x2="12" y2="3" />
              <line x1="20" y1="21" x2="20" y2="16" />
              <line x1="20" y1="12" x2="20" y2="3" />
              <line x1="1" y1="14" x2="7" y2="14" />
              <line x1="9" y1="8" x2="15" y2="8" />
              <line x1="17" y1="16" x2="23" y2="16" />
            </svg>
          </span>
        </button>

        <!-- Workspace switch (bottom-left icons, Feishu style) -->
        <div v-if="store.user" class="side-footer rail-workspace">
          <el-popover placement="right-end" :width="248" trigger="click" popper-class="workspace-pop">
            <template #reference>
              <button class="workspace-switch" type="button">
                <span class="workspace-avatar">{{ store.activeOrg ? initial(activeOrgName) : '个' }}</span>
              </button>
            </template>
            <div class="workspace-menu">
              <div class="workspace-menu-title">{{ t('switch_workspace') }}</div>
              <button
                class="workspace-item"
                :class="{ active: !store.activeOrg }"
                type="button"
                @click="switchWorkspace('')"
              >
                <span class="workspace-avatar small">个</span>
                <span class="workspace-item-name">{{ t('personal_space') }}</span>
                <span v-if="!store.activeOrg" class="workspace-check">✓</span>
              </button>
              <button
                v-for="o in store.orgs"
                :key="o.id"
                class="workspace-item"
                :class="{ active: store.activeOrg === o.id }"
                type="button"
                @click="switchWorkspace(o.id)"
              >
                <span class="workspace-avatar small">{{ initial(o.name) }}</span>
                <span class="workspace-item-name">{{ o.name }}</span>
                <span v-if="store.activeOrg === o.id" class="workspace-check">✓</span>
              </button>
              <div class="workspace-divider"></div>
              <button class="workspace-item" type="button" @click="orgOpen = true">
                <span class="workspace-avatar small add">＋</span>
                <span class="workspace-item-name">{{ t('org_manage') }}</span>
              </button>
            </div>
          </el-popover>
        </div>
      </div>
    </el-aside>

    <el-aside v-if="tab === 'chat'" width="236px" class="chat-list">
      <div class="chat-list-head">
        <span class="chat-list-title">{{ t('chat_history') }}</span>
        <el-button size="small" type="primary" plain @click="startNewChat">＋ {{ t('new_chat') }}</el-button>
      </div>
      <div class="chat-sessions">
        <div
          v-for="s in sortedChatSessions"
          :key="s.id"
          class="chat-session"
          :class="{ on: s.id === store.activeChatId }"
          @click="openChatSession(s.id)"
        >
          <div class="session-main">
            <div class="session-title">
              <span
                v-if="store.isChatSessionBusy(s.id)"
                class="session-spin"
                :title="t('chat_running')"
                aria-hidden="true"
              ></span>
              <span class="session-title-text">{{ s.title || t('new_chat') }}</span>
            </div>
            <div class="session-time">{{ fmtChatTime(s.updated_at) }}</div>
          </div>
          <button class="session-del" type="button" @click.stop="removeChatSession(s.id)">×</button>
        </div>
      </div>
    </el-aside>

    <el-container>
      <el-header class="topbar">
        <span class="title">{{ tabTitle }}</span>
        <span class="env">
          <template v-if="store.singleUser">
            <el-tag size="small" type="success">{{ t('standalone_mode') }}</el-tag>
          </template>
          <template v-else-if="store.user">
            <el-tag size="small" type="success">
              {{ t('signed_in_as', { name: store.user.name }) }}
            </el-tag>
            <el-button size="small" text @click="doLogout">
              {{ t('logout') }}
            </el-button>
          </template>
          <el-button v-else size="small" type="primary" @click="openAuth('login')">
            {{ t('login') }}
          </el-button>
          <el-tag size="small" type="info">{{ store.platform }}</el-tag>
          <el-tag size="small" type="success">{{ store.renderer }}</el-tag>
        </span>
      </el-header>

      <div v-if="showLicenseBanner" class="license-banner" :class="{ expired: licenseReadOnly }">
        <span>
          {{
            licenseReadOnly
              ? t('license_expired_banner')
              : t('license_expiring_banner', { days: licenseDaysLeft })
          }}
        </span>
        <div class="license-banner-actions">
          <el-button size="small" type="primary" plain @click="contactSupport">
            {{ t('contact_support') }}
          </el-button>
          <button type="button" class="license-close" @click="licenseBannerDismissed = true">×</button>
        </div>
      </div>

      <el-main class="content" :class="{ 'content-chat': tab === 'chat' }">
        <!-- Chat: conversation + inline app creation -->
        <template v-if="tab === 'chat'">
          <div class="chat-page">
            <div v-if="store.usage" class="quota-bar chat-quota">
              <span>{{ t('quota_apps') }} {{ store.usage.apps_used }}/{{ store.usage.apps_limit || '∞' }}</span>
              <span>{{ t('quota_disk') }} {{ fmtSize(store.usage.disk_used) }}/{{ store.usage.disk_limit ? fmtSize(store.usage.disk_limit) : '∞' }}</span>
              <span>{{ t('quota_db') }} {{ fmtSize(store.usage.db_used) }}/{{ store.usage.db_limit ? fmtSize(store.usage.db_limit) : '∞' }}</span>
              <span v-if="store.usage.points">{{ t('quota_points') }} {{ store.usage.points }}</span>
              <el-button v-if="store.usage.plan === 'free'" size="small" text type="primary" @click="store.claimAdBonus()">{{ t('watch_ad') }}</el-button>
              <el-button size="small" text type="warning" @click="ElMessage.info(t('upgrade_hint'))">{{ t('upgrade') }}</el-button>
            </div>

            <div ref="chatLogEl" class="chat-log" @scroll.passive="onChatScroll">
              <div
                v-if="store.chatMessages.length === 0 && createStage !== 'options' && store.jobs.length === 0"
                class="chat-intro"
              >
                <h3>{{ t('chat_intro_title') }}</h3>
                <p>{{ t('chat_intro_sub') }}</p>
                <div class="capability-group">
                  <div class="example-title">{{ t('capability_title') }}</div>
                  <div class="capability-cards">
                    <button
                      v-for="cap in CAPABILITIES"
                      :key="cap.id"
                      type="button"
                      class="capability-card"
                      :class="{ active: store.activeCapability === cap.id }"
                      @click="pickCapability(cap.id)"
                    >
                      <b>{{ t(cap.labelKey) }}</b>
                      <span class="capability-desc">{{ t(cap.descKey) }}</span>
                      <span v-for="key in cap.bulletKeys" :key="key" class="capability-bullet">
                        ✓ {{ t(key) }}
                      </span>
                    </button>
                  </div>
                  <div class="capability-hint">{{ t('capability_hint') }}</div>
                </div>
                <div class="example-group">
                  <div class="example-title">{{ t('example_group_create') }}</div>
                  <div class="chat-examples">
                    <button
                      v-for="ex in chatExamples"
                      :key="ex"
                      type="button"
                      class="example-chip"
                      @click="useExample(ex)"
                    >
                      {{ ex }}
                    </button>
                  </div>
                </div>
                <div class="example-group">
                  <div class="example-title">{{ t('example_group_operate') }}</div>
                  <div class="chat-examples">
                    <button
                      v-for="ex in operateExamples"
                      :key="ex"
                      type="button"
                      class="example-chip"
                      @click="useExample(ex)"
                    >
                      {{ ex }}
                    </button>
                  </div>
                </div>
              </div>
              <div
                v-for="(msg, index) in store.chatMessages"
                :key="index"
                class="bubble-row"
                :class="msg.role"
              >
                <div class="bubble">{{ msg.content }}</div>
                <div v-if="msg.skills && msg.skills.length" class="skill-row">
                  <span class="skill-hint">
                    {{ msg.role === 'user' ? t('skills_referenced') : t('skills_enabled') }}
                  </span>
                  <el-tag v-for="s in msg.skills" :key="s" size="small" type="success" effect="plain">
                    {{ skillLabel(s) }}
                  </el-tag>
                </div>
                <el-button
                  v-if="msg.action && msg.action.type === 'open_app' && msg.action.app_id"
                  size="small"
                  type="primary"
                  class="bubble-action"
                  @click="openAction(msg.action)"
                >
                  {{ t('open_app') }}
                </el-button>
              </div>

              <div v-if="createStage === 'options'" class="create-options">
                <div class="opt-title">{{ t('create_pick_category') }}</div>
                <div class="opt-chips">
                  <el-tag
                    v-for="id in CATEGORY_IDS"
                    :key="id"
                    :type="createCategory === id ? 'success' : 'info'"
                    :effect="createCategory === id ? 'dark' : 'plain'"
                    @click="chooseCategory(id)"
                  >
                    {{ categoryLabel(id) }}
                  </el-tag>
                </div>

                <div class="opt-title">{{ t('create_suggestions') }}</div>
                <div class="opt-chips">
                  <el-tag
                    v-for="f in featureSuggestions"
                    :key="f"
                    :type="createFeatures.includes(f) ? 'success' : 'info'"
                    :effect="createFeatures.includes(f) ? 'dark' : 'plain'"
                    @click="toggleFeature(f)"
                  >
                    {{ f }}
                  </el-tag>
                </div>

                <div class="create-row">
                  <el-radio-group v-model="share" size="small">
                    <el-radio label="private">{{ t('share_private') }}</el-radio>
                    <el-radio v-if="store.activeOrg" label="org">{{ t('share_org') }}</el-radio>
                    <el-radio label="public">{{ t('share_public') }}</el-radio>
                  </el-radio-group>
                  <el-button
                    type="primary"
                    :loading="store.generating"
                    :disabled="!!store.activeJob"
                    class="generate-btn"
                    @click="submitGenerate"
                  >
                    {{ store.activeJob ? t('job_generating') : t('generate') }}
                  </el-button>
                  <el-button size="small" text @click="cancelCreate">{{ t('create_reset') }}</el-button>
                </div>

                <div class="create-row">
                  <el-checkbox v-model="standalone">{{ t('standalone_app') }}</el-checkbox>
                  <span class="create-hint">{{ t('standalone_hint') }}</span>
                </div>
                <div v-if="standalone" class="standalone-fields">
                  <el-input v-model="deployDomain" :placeholder="t('standalone_domain_ph')" />
                  <el-input v-model="deployDatabase" :placeholder="t('standalone_db_ph')" />
                </div>
                <p class="create-hint">{{ t('create_refine_hint') }}</p>
              </div>

              <div v-if="store.jobs.length" class="chat-jobs">
                <h4 class="chat-jobs-title">{{ t('jobs_title') }}</h4>
                <div class="job-list">
                  <el-card
                    v-for="job in store.jobs"
                    :key="job.id"
                    class="job-card"
                    :class="{ 'job-card-muted': job.status === 'deleted' }"
                    shadow="never"
                  >
                    <div class="job-head">
                      <el-tag size="small" :type="JOB_TAG_TYPE[job.status] || 'info'">
                        {{ jobStatusLabel(job.status) }}
                      </el-tag>
                      <el-tag v-if="job.category" size="small" type="success" effect="plain">
                        {{ categoryLabel(job.category) }}
                      </el-tag>
                      <span class="job-time">{{ job.updated_at || job.created_at }}</span>
                    </div>
                    <p class="job-desc">{{ job.description }}</p>
                    <p v-if="job.message" class="job-message">{{ job.message }}</p>
                    <div v-if="job.status === 'pending' || job.status === 'generating'" class="job-progress">
                      <el-progress :percentage="job.percent || 0" :stroke-width="6" :show-text="false" striped striped-flow />
                      <div class="job-progress-meta">
                        <span>{{ t(`stage_${job.stage || 'generating_code'}`) }}</span>
                        <span v-if="job.eta_seconds" class="job-eta">{{ t('eta_seconds', { s: job.eta_seconds }) }}</span>
                      </div>
                    </div>
                    <div class="actions">
                      <el-button v-if="job.status === 'pending' || job.status === 'generating'" size="small" @click="store.cancelJob(job.id)">
                        {{ t('stop') }}
                      </el-button>
                      <el-button v-if="['needs_detail', 'rejected', 'failed', 'canceled'].includes(job.status)" size="small" type="primary" @click="openEdit(job)">
                        {{ t('edit_retry') }}
                      </el-button>
                      <el-button v-if="job.status === 'completed' && job.app_id" size="small" type="primary" @click="startCompleted(job)">
                        {{ t('run') }}
                      </el-button>
                      <el-button v-if="job.status === 'completed' && job.app_id && canPublishJob(job)" size="small" type="success" plain @click="publishFromJob(job)">
                        {{ t('publish') }}
                      </el-button>
                      <el-button v-if="job.status !== 'deleted'" size="small" text type="danger" @click="store.deleteJob(job.id)">
                        {{ t('delete') }}
                      </el-button>
                    </div>
                  </el-card>
                </div>
              </div>

              <el-alert
                v-if="store.chatError"
                :title="chatErrorText"
                type="error"
                :closable="false"
                show-icon
              >
                <CopyChip :text="chatErrorText" />
              </el-alert>
              <el-alert
                v-if="generateHint"
                :title="generateHint"
                type="error"
                :closable="false"
                show-icon
                class="create-alert"
              >
                <CopyChip :text="generateHint" />
              </el-alert>
            </div>

            <div class="chat-composer">
              <div v-if="skillPicker" class="skill-picker">
                <div class="skill-picker-title">
                  {{
                    skillPicker.query
                      ? t('skills_picker_title_query', { query: skillPicker.query })
                      : t('skills_picker_title')
                  }}
                </div>
                <div v-if="!skillCandidates.length" class="skill-picker-empty">
                  {{ t('skills_picker_empty') }}
                </div>
                <div
                  v-for="(item, index) in skillCandidates"
                  :key="item.id"
                  class="skill-picker-row"
                  :class="{ active: index === skillCursor }"
                  @mouseenter="skillCursor = index"
                  @click="acceptSkill(item.id)"
                >
                  <div class="skill-picker-text">
                    <span class="skill-picker-name">{{ item.name }}</span>
                    <span class="skill-picker-desc">{{ item.desc }}</span>
                  </div>
                  <span v-if="index === skillCursor" class="skill-picker-hint">
                    {{ t('skills_picker_hint') }}
                  </span>
                </div>
              </div>

              <div class="chat-input">
                <el-input
                  v-model="chatText"
                  type="textarea"
                  :rows="2"
                  resize="vertical"
                  :placeholder="t('chat_placeholder')"
                  @keydown="onComposerKeydown"
                  @keydown.meta.enter="submitChat"
                  @keydown.ctrl.enter="submitChat"
                />
                <el-button type="primary" :loading="store.chatBusy" @click="submitChat">
                  {{ t('send') }}
                </el-button>
              </div>

              <!-- 连接器在输入框下面那一行：写消息时顺手开关。 -->
              <div class="composer-bar">
                <button
                  type="button"
                  class="connector-trigger"
                  :class="{ open: connectorOpen, off: !store.activeConnectors.length }"
                  @click="connectorOpen = !connectorOpen"
                >
                  <span>{{ connectorSummary }}</span>
                  <span class="connector-caret">▾</span>
                </button>
                <span class="composer-hint">{{ t('chat_placeholder') }}</span>
              </div>

              <div v-if="connectorOpen" class="connector-panel">
                <div class="connector-panel-title">{{ t('connectors_panel_title') }}</div>
                <div
                  v-for="id in CONNECTOR_IDS"
                  :key="id"
                  class="connector-row"
                  :class="{ on: connectorOn(id), off: !connectorConnected(id) }"
                  @click="connectorConnected(id) ? store.toggleChatConnector(id) : goConnect(id)"
                >
                  <div class="connector-text">
                    <span class="connector-name">
                      {{ connectorLabel(id) }}
                      <span v-if="connectorConnected(id)" class="connector-badge">
                        {{ t('connector_connected') }}
                      </span>
                      <span v-else class="connector-badge off">{{ t('connector_not_connected') }}</span>
                    </span>
                    <span class="connector-desc">{{ connectorDesc(id) }}</span>
                    <span v-if="connectorConnected(id)" class="connector-account">
                      {{ connectorAccount(id) }}
                    </span>
                  </div>
                  <el-switch
                    v-if="connectorConnected(id)"
                    :model-value="connectorOn(id)"
                    size="small"
                    @click.stop
                    @change="store.toggleChatConnector(id)"
                  />
                  <el-button v-else size="small" text type="primary" @click.stop="goConnect(id)">
                    {{ t('connector_go_connect') }}
                  </el-button>
                </div>
                <div class="connector-note">{{ t('connectors_panel_note') }}</div>
              </div>
            </div>
          </div>
        </template>



        <!-- My Apps: apps I created + apps I favorited -->
        <template v-else-if="tab === 'desktop'">
          <template v-if="store.user">
            <div v-if="showUpsell" class="upsell-card">
              <div class="upsell-head">
                <div>
                  <h3>{{ t('upsell_title') }}</h3>
                  <p>{{ t('upsell_sub') }}</p>
                </div>
                <button type="button" class="upsell-close" @click="dismissUpsell">×</button>
              </div>
              <div class="upsell-grid">
                <div>
                  <b>{{ t('upsell_org') }}</b>
                  <span>{{ t('upsell_org_desc') }}</span>
                </div>
                <div>
                  <b>{{ t('upsell_share') }}</b>
                  <span>{{ t('upsell_share_desc') }}</span>
                </div>
                <div>
                  <b>{{ t('upsell_publish') }}</b>
                  <span>{{ t('upsell_publish_desc') }}</span>
                </div>
              </div>
              <div class="upsell-actions">
                <el-button type="primary" @click="upsellOpen = true">{{ t('upsell_cta') }}</el-button>
                <el-button text @click="dismissUpsell">{{ t('upsell_dismiss') }}</el-button>
              </div>
            </div>
            <el-empty v-if="store.myApps.length === 0" :description="t('my_apps_empty')" />
            <template v-else>
              <template v-if="store.myCreated.length > 0">
                <h3 class="section-title">{{ t('my_created') }}</h3>
                <div class="grid">
                  <el-card
                    v-for="app in store.myCreated"
                    :key="app.id"
                    class="app-card"
                    shadow="hover"
                  >
                    <div class="card-head">
                      <div class="icon">{{ initial(app.name) }}</div>
                      <div class="meta">
                        <div class="name">{{ app.name }}</div>
                        <div class="tags">
                          <el-tag size="small" type="info">{{ categoryLabel(app.category) }}</el-tag>
                          <el-tag size="small" type="info" effect="plain">v{{ app.version }}</el-tag>
                          <el-tag
                            v-if="app.pending_version"
                            size="small"
                            type="warning"
                            effect="dark"
                          >
                            v{{ app.pending_version }} · {{ t('app_status_reviewing') }}
                          </el-tag>
                          <el-tag
                            v-if="app.status"
                            size="small"
                            :type="APP_STATUS_TAG[app.status] || 'info'"
                            effect="dark"
                          >
                            {{ appStatusLabel(app.status) }}
                          </el-tag>
                          <el-tag
                            v-for="p in app.platforms"
                            :key="p"
                            size="small"
                            type="success"
                            effect="plain"
                          >
                            {{ platformLabel(p) }}
                          </el-tag>
                        </div>
                      </div>
                    </div>
                    <p class="desc">{{ app.description }}</p>
                    <el-alert
                      v-if="app.review_note && (app.status === 'draft' || app.status === 'disabled')"
                      :title="t(`app_note_${app.status}`, { note: app.review_note })"
                      :type="app.status === 'disabled' ? 'error' : 'warning'"
                      :closable="false"
                      show-icon
                      class="review-note"
                    >
                      <CopyChip :text="t(`app_note_${app.status}`, { note: app.review_note })" />
                    </el-alert>
                    <div class="actions">
                      <el-button size="small" type="primary" @click="start(app)">
                        {{ store.canRunHere(app) ? t('run') : t('open_on_desktop') }}
                      </el-button>
                      <el-button size="small" @click="store.showAppDetail(app.id)">
                        {{ t('detail') }}
                      </el-button>
                      <el-button
                        v-if="canPublish(app)"
                        size="small"
                        type="success"
                        plain
                        @click="openPublish(app)"
                      >
                        {{ t('publish') }}
                      </el-button>
                      <el-button
                        v-if="!store.isDesktopShell"
                        size="small"
                        text
                        type="primary"
                        @click="store.openOnDesktop(app)"
                      >
                        {{ t('open_in_desktop') }}
                      </el-button>
                      <el-button
                        v-if="app.deployment !== 'external'"
                        size="small"
                        @click="showVersions(app)"
                      >
                        {{ t('versions') }}
                      </el-button>
                      <el-button size="small" type="danger" plain @click="confirmDelete(app)">
                        {{ t('delete_app_title') }}
                      </el-button>
                    </div>
                  </el-card>
                </div>
              </template>

              <template v-if="store.myFavorites.length > 0">
                <h3 class="section-title">{{ t('my_favorites') }}</h3>
                <div class="grid">
                  <el-card
                    v-for="app in store.myFavorites"
                    :key="app.id"
                    class="app-card"
                    shadow="hover"
                  >
                    <div class="card-head">
                      <div class="icon">{{ initial(app.name) }}</div>
                      <div class="meta">
                        <div class="name">{{ app.name }}</div>
                        <div class="tags">
                          <el-tag size="small" type="info">{{ categoryLabel(app.category) }}</el-tag>
                          <el-tag size="small" type="info" effect="plain">v{{ app.version }}</el-tag>
                          <el-tag
                            v-if="app.pending_version"
                            size="small"
                            type="warning"
                            effect="dark"
                          >
                            v{{ app.pending_version }} · {{ t('app_status_reviewing') }}
                          </el-tag>
                          <el-tag
                            v-for="p in app.platforms"
                            :key="p"
                            size="small"
                            type="success"
                            effect="plain"
                          >
                            {{ platformLabel(p) }}
                          </el-tag>
                        </div>
                      </div>
                    </div>
                    <p class="desc">{{ app.description }}</p>
                    <div class="actions">
                      <el-button size="small" type="primary" @click="start(app)">
                        {{ store.canRunHere(app) ? t('run') : t('open_on_desktop') }}
                      </el-button>
                      <el-button
                        v-if="!store.isDesktopShell"
                        size="small"
                        text
                        type="primary"
                        @click="store.openOnDesktop(app)"
                      >
                        {{ t('open_in_desktop') }}
                      </el-button>
                      <el-button size="small" @click="store.showAppDetail(app.id)">
                        {{ t('detail') }}
                      </el-button>
                      <el-button size="small" @click="store.uninstall(app.id)">
                        {{ t('uninstall') }}
                      </el-button>
                    </div>
                  </el-card>
                </div>
              </template>
            </template>
          </template>
          <template v-else>
            <el-empty v-if="store.installed.length === 0" :description="t('no_apps')" />
            <div v-else class="grid">
              <el-card
                v-for="app in store.installed"
                :key="app.id"
                class="app-card"
                shadow="hover"
              >
                <div class="card-head">
                  <div class="icon">{{ initial(app.name) }}</div>
                  <div class="meta">
                    <div class="name">{{ app.name }}</div>
                    <el-tag size="small" type="info">{{ categoryLabel(app.category) }}</el-tag>
                  </div>
                </div>
                <p class="desc">{{ app.description }}</p>
                <div class="actions">
                  <el-button size="small" type="primary" @click="store.run(app.id)">
                    {{ t('run') }}
                  </el-button>
                  <el-button size="small" @click="store.showAppDetail(app.id)">
                    {{ t('detail') }}
                  </el-button>
                  <el-button size="small" @click="store.uninstall(app.id)">
                    {{ t('uninstall') }}
                  </el-button>
                </div>
              </el-card>
            </div>
          </template>
        </template>

        <!-- App list: browse, filter, sort, favorite, start -->
        <template v-else-if="tab === 'store'">
          <div class="store-head">
            <el-input
              v-model="store.search"
              :placeholder="t('search_placeholder')"
              clearable
              class="search"
            />
            <el-button :loading="store.loading" @click="store.loadStore()">
              {{ t('search') }}
            </el-button>
          </div>

          <div class="sort-bar">
            <el-tag
              v-for="opt in sortOptions"
              :key="opt.value"
              class="platform-chip"
              :type="store.sortMode === opt.value ? 'warning' : 'info'"
              :effect="store.sortMode === opt.value ? 'dark' : 'plain'"
              @click="store.sortMode = opt.value"
            >
              {{ t(opt.label) }}
            </el-tag>
          </div>

          <div class="platform-bar">
            <el-tag
              v-for="opt in platformOptions"
              :key="opt.value"
              class="platform-chip"
              :type="store.platformFilter === opt.value ? 'primary' : 'info'"
              :effect="store.platformFilter === opt.value ? 'dark' : 'plain'"
              @click="setPlatform(opt.value)"
            >
              {{ opt.label }}
            </el-tag>
          </div>

          <el-empty v-if="store.loading" :description="t('loading')" />
          <el-empty
            v-else-if="store.error"
            :description="t('store_failed', { msg: store.error })"
          >
            <template #description>
              <div class="error-copy-row">
                <span>{{ t('store_failed', { msg: store.error }) }}</span>
                <CopyChip :text="t('store_failed', { msg: store.error })" />
              </div>
            </template>
          </el-empty>
          <el-empty
            v-else-if="store.sortedStore.length === 0"
            :description="
              store.search || store.platformFilter !== 'all' ? t('no_result') : t('store_empty')
            "
          />
          <div v-else class="grid">
            <el-card
              v-for="app in store.sortedStore"
              :key="app.id"
              class="app-card"
              shadow="hover"
            >
              <div class="card-head">
                <div class="icon">{{ initial(app.name) }}</div>
                <div class="meta">
                  <div class="name">{{ app.name }}</div>
                  <div class="tags">
                    <el-tag size="small" type="info">{{ categoryLabel(app.category) }}</el-tag>
                    <el-tag size="small" type="info" effect="plain">v{{ app.version }}</el-tag>
                    <el-tag
                      v-if="app.pending_version"
                      size="small"
                      type="warning"
                      effect="dark"
                    >
                      v{{ app.pending_version }} · {{ t('app_status_reviewing') }}
                    </el-tag>
                    <el-tag
                      v-for="p in app.platforms"
                      :key="p"
                      size="small"
                      type="success"
                      effect="plain"
                    >
                      {{ platformLabel(p) }}
                    </el-tag>
                    <el-tag v-if="!store.canRunHere(app)" size="small" type="danger" effect="plain">
                      {{ t('open_on_desktop') }}
                    </el-tag>
                  </div>
                </div>
              </div>
              <p class="desc">{{ app.description }}</p>
              <div class="actions">
                <el-button size="small" type="primary" @click="start(app)">
                  {{ store.canRunHere(app) ? t('open') : t('open_on_desktop') }}
                </el-button>
                <el-button
                  v-if="!store.isDesktopShell"
                  size="small"
                  text
                  type="primary"
                  @click="store.openOnDesktop(app)"
                >
                  {{ t('open_in_desktop') }}
                </el-button>
                <el-button size="small" @click="store.showAppDetail(app.id)">
                  {{ t('detail') }}
                </el-button>
                <el-button
                  size="small"
                  :type="store.isFavorite(app.id) ? 'warning' : 'default'"
                  @click="store.toggleFavorite(app)"
                >
                  {{ store.isFavorite(app.id) ? t('favorited') : t('favorite') }}
                </el-button>
              </div>
            </el-card>
          </div>
        </template>

        <!-- Settings -->
        <template v-else>
          <div class="settings-page">
            <section class="settings-section">
              <h3>{{ t('settings_general') }}</h3>
              <p class="section-desc">{{ t('settings_general_desc') }}</p>
              <el-form label-width="120px" label-position="left">
                <el-form-item :label="t('language')">
                  <el-select v-model="langDraft" style="width: 180px">
                    <el-option label="English" value="en" />
                    <el-option label="中文" value="zh" />
                  </el-select>
                </el-form-item>
                <el-form-item :label="t('edition')">
                  <el-radio-group v-model="edition" @change="switchEdition">
                    <el-radio-button label="standalone">{{ t('edition_standalone') }}</el-radio-button>
                    <el-radio-button label="team">{{ t('edition_team') }}</el-radio-button>
                  </el-radio-group>
                  <div class="edition-hint">{{ t('edition_hint') }}</div>
                </el-form-item>
              </el-form>
            </section>

            <section class="settings-section">
              <h3>{{ t('ai_settings') }}</h3>
              <p class="section-desc">{{ t('settings_model_desc') }}</p>
              <ModelSettings />
            </section>

            <section id="connector-settings" class="settings-section">
              <h3>{{ t('connectors_settings_title') }}</h3>
              <p class="section-desc">{{ t('connectors_settings_desc') }}</p>
              <div class="connector-settings">
                <div v-for="id in CONNECTOR_IDS" :key="id" class="connector-setting">
                  <div class="connector-setting-row">
                    <div class="connector-text">
                      <span class="connector-name">
                        {{ connectorLabel(id) }}
                        <span v-if="connectorConnected(id)" class="connector-badge">
                          {{ t('connector_connected') }}
                        </span>
                        <span v-else class="connector-badge off">
                          {{ t('connector_not_connected') }}
                        </span>
                      </span>
                      <span class="connector-desc">
                        {{ connectorDesc(id) }}
                        <template v-if="connectorConnected(id)">
                          · {{ connectorAccount(id) }}
                        </template>
                      </span>
                    </div>
                    <el-button
                      v-if="connectorConnected(id)"
                      size="small"
                      @click="disconnectConnector(id)"
                    >
                      {{ t('connector_disconnect') }}
                    </el-button>
                    <el-button
                      v-else
                      size="small"
                      type="primary"
                      @click="startConnectorDraft(id)"
                    >
                      {{ t('connector_connecting') }}
                    </el-button>
                  </div>
                  <div v-if="connectorDraft === id" class="connector-form">
                    <el-form label-position="top">
                      <el-form-item :label="connectorTargetLabel(id)">
                        <el-input
                          v-model="connectorTarget"
                          :placeholder="connectorTargetPlaceholder(id)"
                          size="small"
                        />
                      </el-form-item>
                      <el-form-item :label="connectorSecretLabel(id)">
                        <el-input
                          v-model="connectorSecret"
                          type="password"
                          show-password
                          :placeholder="connectorSecretPlaceholder(id)"
                          size="small"
                        />
                      </el-form-item>
                    </el-form>
                    <p v-if="connectorError" class="connector-error">{{ connectorError }}</p>
                    <div class="connector-form-actions">
                      <el-button size="small" type="primary" @click="submitConnectorDraft">
                        {{ t('connector_connecting') }}
                      </el-button>
                      <el-button size="small" @click="cancelConnectorDraft">
                        {{ t('connector_cancel') }}
                      </el-button>
                      <span class="connector-form-hint">{{ t('connectors_settings_hint') }}</span>
                    </div>
                  </div>
                </div>
              </div>
            </section>

            <section class="settings-section">
              <h3>{{ t('config_file') }}</h3>
              <p class="section-desc">{{ t('settings_config_desc') }}</p>
              <div class="config-head">
                <p class="config-path">{{ configPath }}</p>
                <div class="config-head-actions">
                  <el-button size="small" @click="openConfigFile">{{ t('open_config_file') }}</el-button>
                  <el-button size="small" @click="showOnboarding = true">{{ t('restart_guide') }}</el-button>
                </div>
              </div>
              <el-input
                v-model="configText"
                type="textarea"
                :rows="9"
                spellcheck="false"
                class="config-editor"
              />
              <div class="config-actions">
                <el-button type="primary" :loading="configSaving" @click="saveConfigFile">
                  {{ t('save') }}
                </el-button>
              </div>
            </section>

            <section class="settings-section">
              <h3>{{ t('migration') }}</h3>
              <p class="section-desc">{{ t('migration_desc') }}</p>
              <div class="migration-actions">
                <el-button :loading="migrating" @click="exportMigration">
                  {{ t('export_migration') }}
                </el-button>
                <el-button :loading="migrating" @click="migrationInput?.click()">
                  {{ t('import_migration') }}
                </el-button>
                <input
                  ref="migrationInput"
                  type="file"
                  accept="application/json,.json"
                  hidden
                  @change="importMigration"
                />
              </div>
              <div v-if="migrationResult" class="error-copy-row">
                <p class="migration-result">{{ migrationResult }}</p>
                <CopyChip :text="migrationResult" />
              </div>
            </section>

            <section class="settings-section">
              <h3>{{ t('settings_system') }}</h3>
              <p class="section-desc">{{ t('settings_system_desc') }}</p>
              <div class="system-grid">
                <div><span>{{ t('platform') }}</span><b>{{ store.platform }}</b></div>
                <div><span>{{ t('renderer') }}</span><b>{{ store.renderer }}</b></div>
              </div>
              <el-button type="danger" plain @click="clearAll">{{ t('clear_data') }}</el-button>
            </section>
          </div>
        </template>
      </el-main>
    </el-container>

    <!-- Standalone → Team upsell -->
    <el-dialog v-model="upsellOpen" :title="t('upsell_title')" width="480px">
      <p class="upsell-dialog-desc">{{ t('upsell_dialog_desc') }}</p>
      <div class="upsell-dialog-list">
        <div><b>{{ t('upsell_org') }}</b><span>{{ t('upsell_org_desc') }}</span></div>
        <div><b>{{ t('upsell_share') }}</b><span>{{ t('upsell_share_desc') }}</span></div>
        <div><b>{{ t('upsell_publish') }}</b><span>{{ t('upsell_publish_desc') }}</span></div>
      </div>
      <p class="upsell-contact">{{ t('upsell_contact') }}</p>
      <template #footer>
        <el-button @click="upsellOpen = false">{{ t('close') }}</el-button>
        <el-button type="primary" @click="dismissUpsell(); upsellOpen = false">
          {{ t('upsell_dismiss') }}
        </el-button>
      </template>
    </el-dialog>

    <!-- Organizations: create / join (one account, many workspaces) -->
    <el-dialog v-model="orgOpen" :title="t('org_title')" width="440px">
      <p class="org-hint">{{ t('org_hint') }}</p>
      <el-input v-model="orgName" :placeholder="t('org_name_ph')" class="org-input" />
      <el-button type="primary" class="org-action" @click="createOrg">
        {{ t('org_create') }}
      </el-button>
      <el-divider>{{ t('or') }}</el-divider>
      <el-input v-model="orgCode" :placeholder="t('org_code_ph')" class="org-input" />
      <el-button class="org-action" @click="joinOrg">{{ t('org_join') }}</el-button>
      <div v-if="store.orgs.length" class="org-list">
        <div class="org-list-title">{{ t('org_list_title') }}</div>
        <div v-for="o in store.orgs" :key="o.id" class="org-row">
          <span>{{ o.name }}</span>
          <span class="org-code">{{ o.join_code }}</span>
        </div>
      </div>
    </el-dialog>

    <!-- App detail: type, intro, status, and the user message that produced it -->
    <el-drawer v-model="store.detailOpen" :title="t('app_detail')" size="420px">
      <div v-if="store.detailBusy">
        <el-empty :description="t('loading')" />
      </div>
      <el-empty v-else-if="!store.detail?.app" :description="t('detail_failed')" />
      <div v-else class="app-detail">
        <div class="detail-row">
          <span>{{ t('app_name') }}</span>
          <b>{{ store.detail.app.name }}</b>
        </div>
        <div class="detail-row">
          <span>{{ t('app_type') }}</span>
          <b>{{ categoryLabel(store.detail.app.category) }} · {{ store.detail.app.kind }}</b>
        </div>
        <div class="detail-row">
          <span>{{ t('app_intro') }}</span>
          <p v-if="store.detail.app.description">{{ store.detail.app.description }}</p>
          <p v-else class="detail-empty">{{ t('legacy_no_intro') }}</p>
        </div>
        <div class="detail-row">
          <span>{{ t('app_status') }}</span>
          <b>{{ appStatusLabel(store.detail.app.status) }}</b>
        </div>
        <div class="detail-row">
          <span>{{ t('share_scope') }}</span>
          <b>{{ shareLabel(store.detail.app.share) }}</b>
        </div>
        <div class="detail-row">
          <span>{{ t('app_platforms') }}</span>
          <b>{{ (store.detail.app.platforms || []).map(platformLabel).join(' / ') || '—' }}</b>
        </div>
        <div class="detail-row">
          <span>{{ t('app_created') }}</span>
          <b>{{ store.detail.app.created_at }}</b>
        </div>
      </div>
    </el-drawer>

    <!-- Publish: submit for review (reviewed by an admin before it becomes visible) -->
    <el-dialog v-model="publishOpen" :title="t('publish_title')" width="420px">
      <p class="org-hint">{{ t('publish_hint') }}</p>
      <el-radio-group v-model="publishShare">
        <el-radio label="public">{{ t('publish_public') }}</el-radio>
        <el-radio v-if="store.activeOrg" label="org">
          {{ t('publish_org') }} · {{ activeOrgName }}
        </el-radio>
      </el-radio-group>
      <template #footer>
        <el-button @click="publishOpen = false">{{ t('close') }}</el-button>
        <el-button type="primary" :loading="publishBusy" @click="submitPublish">
          {{ t('publish_submit') }}
        </el-button>
      </template>
    </el-dialog>

    <!-- Sign-in / register -->
    <el-dialog v-model="loginOpen" :title="authTitle" width="380px">
      <el-form label-position="top" @submit.prevent>
        <el-form-item :label="t('username')">
          <el-input v-model="authForm.username" autocomplete="username" />
        </el-form-item>
        <el-form-item :label="t('password')">
          <el-input
            v-model="authForm.password"
            type="password"
            show-password
            :placeholder="t('password_hint')"
            autocomplete="current-password"
            @keyup.enter="submitAuth"
          />
        </el-form-item>
        <el-alert
          v-if="store.authError"
          :title="t('auth_failed', { msg: store.authError })"
          type="error"
          :closable="false"
          show-icon
        >
          <CopyChip :text="t('auth_failed', { msg: store.authError })" />
        </el-alert>
      </el-form>
      <el-alert
        v-if="ssoErrorText"
        :title="ssoErrorText"
        type="error"
        :closable="false"
        show-icon
        class="sso-alert"
      >
        <CopyChip :text="ssoErrorText" />
      </el-alert>
      <div v-if="store.sso.enabled" class="sso-block">
        <el-divider>{{ t('or') }}</el-divider>
        <el-button v-if="!store.isDesktopShell" class="sso-btn" @click="store.loginWithSso()">
          {{ store.sso.name || t('enterprise_login') }}
        </el-button>
        <p v-else class="sso-hint">{{ t('sso_desktop_hint') }}</p>
      </div>
      <template #footer>
        <el-button text @click="authMode = authMode === 'login' ? 'register' : 'login'">
          {{ authMode === 'login' ? t('auth_switch_register') : t('auth_switch_login') }}
        </el-button>
        <el-button type="primary" :loading="store.authBusy" @click="submitAuth">
          {{ authTitle }}
        </el-button>
      </template>
    </el-dialog>

    <!-- Version history / rollback: dialog so the list (and the user's message) stays readable -->
    <el-dialog v-model="versionsOpen" :title="versionsTitle" width="640px" class="versions-dialog">
      <el-empty v-if="store.versions.length === 0" :description="t('versions_empty')" />
      <div v-else class="version-list">
        <div v-for="v in store.versions" :key="v.version" class="version-row">
          <div class="version-info">
            <div class="version-name">
              v{{ v.version }}
              <span class="version-time">{{ v.created_at }}</span>
            </div>
            <div v-if="v.changelog" class="version-meta">
              {{ t('version_changelog') }}：{{ v.changelog }}
            </div>
            <div v-if="v.change" class="version-change">
              {{ t('version_change') }}：{{ v.change }}
            </div>
            <div v-if="v.prompt" class="version-prompt">
              <span class="version-prompt-label">{{ t('version_prompt') }}</span>
              <p>{{ v.prompt }}</p>
            </div>
            <div class="version-meta">{{ fmtSize(v.bytes) }}</div>
          </div>
          <el-button size="small" @click="doRollback(v.version)">{{ t('rollback') }}</el-button>
        </div>
      </div>
      <template #footer>
        <el-button @click="versionsOpen = false">{{ t('close') }}</el-button>
      </template>
    </el-dialog>

    <!-- App runtime: generated apps are self-contained HTML, isolated in a sandboxed iframe -->
    <el-dialog
      v-model="runnerOpen"
      fullscreen
      :title="runnerTitle"
      class="runner-dialog"
      destroy-on-close
    >
      <div v-if="store.runnerLoading" class="runner-state">
        <el-empty :description="t('loading_app')" />
      </div>
      <div v-else-if="store.runnerError" class="runner-state">
        <div>
          <el-empty :description="runnerErrorText">
            <template #description>
              <div class="error-copy-row">
                <span>{{ runnerErrorText }}</span>
                <CopyChip :text="runnerErrorText" />
              </div>
            </template>
          </el-empty>
          <el-button
            v-if="store.runnerAppId"
            type="primary"
            plain
            @click="store.openLegacy(store.runnerAppId)"
          >
            {{ t('run_legacy') }}
          </el-button>
        </div>
      </div>
      <iframe
        v-else-if="store.runnerFallback"
        class="runner-frame"
        :src="store.runnerFallback"
      />
      <iframe
        v-else-if="store.runningApp && store.runningApp.mode === 'external'"
        class="runner-frame"
        :src="store.runningApp.url"
        sandbox="allow-scripts allow-forms allow-modals allow-popups allow-same-origin"
        referrerpolicy="no-referrer"
      />
      <iframe
        v-else-if="store.runningApp"
        ref="runnerFrame"
        class="runner-frame"
        :srcdoc="store.runningApp.html"
        sandbox="allow-scripts allow-forms allow-modals allow-popups allow-downloads"
        allow="clipboard-read; clipboard-write; fullscreen"
      />
    </el-dialog>

    <!-- Edit a generation request and retry -->
    <el-dialog v-model="editOpen" :title="t('edit_description')" width="480px">
      <el-input v-model="editText" type="textarea" :rows="6" resize="vertical" />
      <el-alert
        v-if="generateHint"
        :title="generateHint"
        type="error"
        :closable="false"
        show-icon
        class="create-alert"
      >
        <CopyChip :text="generateHint" />
      </el-alert>
      <template #footer>
        <el-button @click="editOpen = false">{{ t('close') }}</el-button>
        <el-button type="primary" :loading="store.generating" @click="submitEdit">
          {{ t('save_and_retry') }}
        </el-button>
      </template>
    </el-dialog>

    <!-- Native client hand-off: the app targets a platform the browser cannot run -->
    <el-dialog
      :model-value="!!store.clientPrompt"
      :title="t('need_client_title')"
      width="440px"
      @update:model-value="store.closeClientPrompt()"
    >
      <p class="client-body">
        {{
          t('need_client_body', {
            name: store.clientPrompt?.app.name || '',
            platforms: (store.clientPrompt?.app.platforms || []).map(platformLabel).join(' / '),
          })
        }}
      </p>
      <p class="client-hint">{{ t('need_client_hint') }}</p>
      <el-input :model-value="store.clientPrompt?.url || ''" readonly />
      <template #footer>
        <el-button @click="store.closeClientPrompt()">{{ t('close') }}</el-button>
        <el-button type="primary" @click="copyClientLink">{{ t('copy_link') }}</el-button>
      </template>
    </el-dialog>
  </el-container>
</template>

<style scoped>
.shell {
  height: 100vh;
}

.rail {
  background: #111827;
  color: #e5e7eb;
  display: flex;
  flex-direction: column;
  align-items: stretch;
  padding: 10px 8px;
  gap: 8px;
}

.rail-brand {
  height: 40px;
  margin-bottom: 4px;
  display: flex;
  align-items: center;
  justify-content: center;
  border-radius: 10px;
  background: #2563eb;
  color: #fff;
  font-size: 18px;
  font-weight: 800;
}

.rail-nav {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 8px;
}

.rail-item {
  width: 52px;
  height: 52px;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 0;
  border: 0;
  background: transparent;
  border-radius: 14px;
  cursor: pointer;
}

.rail-icon {
  width: 40px;
  height: 40px;
  display: flex;
  align-items: center;
  justify-content: center;
  border-radius: 12px;
  background: #1f2937;
  color: #9ca3af;
  transition: background 0.15s, color 0.15s, box-shadow 0.15s;
}

.rail-icon svg {
  width: 20px;
  height: 20px;
  display: block;
}

.rail-item:hover .rail-icon {
  background: #374151;
  color: #e5e7eb;
}

.rail-item.on .rail-icon {
  background: #2563eb;
  color: #fff;
}

.rail-bottom {
  margin-top: auto;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 8px;
}

.rail-workspace {
  margin-top: 4px;
  padding: 0;
  border: 0;
}

.rail-workspace .workspace-switch {
  justify-content: center;
  padding: 6px;
}

.chat-list {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 12px;
  background: #fff;
  border-right: 1px solid #e5e7eb;
}

.chat-list-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.chat-list-title {
  font-size: 13px;
  font-weight: 600;
  color: #374151;
}

.chat-sessions {
  flex: 1;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.chat-session {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 8px 10px;
  border-radius: 8px;
  cursor: pointer;
}

.chat-session:hover {
  background: #f3f4f6;
}

.chat-session.on {
  background: #eff6ff;
}

.session-main {
  flex: 1;
  min-width: 0;
}

.session-title {
  display: flex;
  align-items: center;
  gap: 6px;
  overflow: hidden;
  font-size: 13px;
  color: #111827;
}

.session-title-text {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* Runs while the conversation is still executing; the row keeps spinning. */
.session-spin {
  flex: none;
  width: 12px;
  height: 12px;
  border: 2px solid #dbeafe;
  border-top-color: #3b82f6;
  border-radius: 50%;
  animation: session-spin 0.8s linear infinite;
}

@keyframes session-spin {
  to {
    transform: rotate(360deg);
  }
}

.session-time {
  margin-top: 2px;
  font-size: 11px;
  color: #9ca3af;
}

.session-del {
  padding: 2px 4px;
  border: 0;
  border-radius: 4px;
  background: transparent;
  color: #9ca3af;
  font-size: 16px;
  line-height: 1;
  cursor: pointer;
}

.session-del:hover {
  background: #fee2e2;
  color: #dc2626;
}

.capability-group {
  width: 100%;
  margin: 14px 0 4px;
}

.capability-cards {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(190px, 1fr));
  gap: 10px;
  margin-top: 8px;
}

.capability-card {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 4px;
  padding: 12px;
  border: 1px solid var(--el-border-color);
  border-radius: 12px;
  background: var(--el-bg-color);
  cursor: pointer;
  text-align: left;
  transition: border-color 0.15s ease, background 0.15s ease;
}

.capability-card:hover {
  border-color: var(--el-color-primary);
}

.capability-card.active {
  border-color: var(--el-color-primary);
  background: var(--el-color-primary-light-9);
}

.capability-desc {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.capability-bullet {
  font-size: 11px;
  color: var(--el-text-color-regular);
}

.capability-hint {
  margin-top: 6px;
  font-size: 11px;
  color: var(--el-text-color-secondary);
}

.chat-composer {
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding-top: 12px;
  border-top: 1px solid #e5e7eb;
}

.composer-bar {
  display: flex;
  align-items: center;
  gap: 8px;
  padding-top: 6px;
}

.connector-trigger {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  height: 28px;
  padding: 0 10px;
  font-size: 12px;
  color: #334155;
  background: #fff;
  border: 1px solid #e2e8f0;
  border-radius: 8px;
  cursor: pointer;
}

.connector-trigger:hover {
  border-color: #2563eb;
}

.connector-trigger.open {
  border-color: #2563eb;
  background: #eff6ff;
  color: #1d4ed8;
}

.connector-trigger.off {
  color: #94a3b8;
}

.connector-caret {
  font-size: 10px;
  color: #94a3b8;
}

.composer-hint {
  font-size: 11px;
  color: #94a3b8;
}

.connector-panel {
  padding: 6px;
  border: 1px solid #e2e8f0;
  border-radius: 10px;
  background: #fff;
  box-shadow: 0 12px 28px rgba(15, 23, 42, 0.14);
}

.connector-panel-title {
  padding: 2px 6px 4px;
  font-size: 11px;
  font-weight: 500;
  color: #94a3b8;
}

.connector-row {
  display: flex;
  align-items: center;
  gap: 9px;
  padding: 7px 8px;
  border-radius: 8px;
  cursor: pointer;
}

.connector-row:hover,
.connector-row.on {
  background: #f8fafc;
}

.connector-text {
  display: flex;
  flex-direction: column;
  flex: 1;
  min-width: 0;
}

.connector-name {
  font-size: 12px;
  font-weight: 500;
  color: #0f172a;
}

.connector-desc {
  font-size: 11px;
  color: #64748b;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.connector-note {
  padding: 6px 6px 2px;
  font-size: 11px;
  color: #94a3b8;
  border-top: 1px solid #eef2f7;
  margin-top: 4px;
}

/* 连接器 = 外部服务：已连接 / 未连接两态的标记与连到的目标 */
.connector-badge {
  display: inline-flex;
  align-items: center;
  height: 16px;
  padding: 0 5px;
  margin-left: 4px;
  border-radius: 999px;
  font-size: 10px;
  font-weight: 500;
  background: #ecfdf5;
  color: #047857;
}

.connector-badge.off {
  background: transparent;
  color: #94a3b8;
  padding: 0;
}

.connector-account {
  font-size: 10px;
  color: #94a3b8;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.connector-row.off .connector-name {
  color: #334155;
}

/* 设置 → 连接器 */
.connector-settings {
  border: 1px solid #eef2f7;
  border-radius: 12px;
  background: #fff;
  padding: 4px 6px;
}

.connector-setting + .connector-setting {
  border-top: 1px solid #eef2f7;
}

.connector-setting-row {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 10px 8px;
}

.connector-form {
  padding: 0 8px 12px 8px;
}

.connector-form-actions {
  display: flex;
  align-items: center;
  gap: 8px;
}

.connector-form-hint {
  font-size: 11px;
  color: #94a3b8;
}

.connector-error {
  margin: 0 0 8px;
  font-size: 11px;
  color: #b91c1c;
}

.skill-picker {
  max-height: 240px;
  overflow-y: auto;
  padding: 6px;
  border: 1px solid #e2e8f0;
  border-radius: 10px;
  background: #fff;
}

.skill-picker-title {
  padding: 2px 6px 4px;
  font-size: 11px;
  font-weight: 500;
  color: #94a3b8;
}

.skill-picker-empty {
  padding: 6px 7px;
  font-size: 12px;
  color: #64748b;
}

.skill-picker-row {
  display: flex;
  align-items: center;
  gap: 7px;
  padding: 5px 7px;
  border-radius: 7px;
  cursor: pointer;
}

.skill-picker-row.active {
  background: #eff6ff;
}

.skill-picker-text {
  display: flex;
  flex-direction: column;
  flex: 1;
  min-width: 0;
}

.skill-picker-name {
  font-size: 12px;
  font-weight: 600;
  color: #0f172a;
}

.skill-picker-row.active .skill-picker-name {
  color: #1d4ed8;
}

.skill-picker-desc {
  font-size: 11px;
  color: #64748b;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.skill-picker-hint {
  font-size: 10px;
  color: #94a3b8;
  white-space: nowrap;
}

.chat-intro {
  padding: 24px;
  border: 1px dashed #d1d5db;
  border-radius: 12px;
  background: #fff;
}

.chat-intro h3 {
  margin: 0 0 6px;
  font-size: 16px;
}

.chat-intro p {
  margin: 0 0 14px;
  color: #6b7280;
  font-size: 13px;
}

.chat-examples {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}

.example-group {
  margin-top: 12px;
}

.example-title {
  margin-bottom: 8px;
  font-size: 12px;
  color: #9ca3af;
}

.example-chip {
  padding: 8px 12px;
  border: 1px solid #e5e7eb;
  border-radius: 999px;
  background: #f9fafb;
  color: #374151;
  font-size: 13px;
  cursor: pointer;
}

.example-chip:hover {
  border-color: #2563eb;
  background: #eff6ff;
  color: #2563eb;
}

.side {
  background: #111827;
  color: #e5e7eb;
  display: flex;
  flex-direction: column;
}

.brand {
  height: 60px;
  display: flex;
  align-items: center;
  padding: 0 20px;
  font-size: 20px;
  font-weight: 700;
  letter-spacing: 0.06em;
  color: #fff;
}

.nav {
  border-right: none;
  background: transparent;
  --el-menu-text-color: #d1d5db;
  --el-menu-hover-bg-color: #1f2937;
  --el-menu-active-color: #ffffff;
}

.nav :deep(.el-menu-item.is-active) {
  background: #2563eb;
}

.topbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  background: #fff;
  border-bottom: 1px solid #e5e7eb;
}

.title {
  font-size: 18px;
  font-weight: 600;
}

.env {
  display: flex;
  gap: 8px;
  align-items: center;
}

.content {
  background: #f5f7fa;
  padding: 20px;
}

.grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(300px, 1fr));
  gap: 16px;
}

.app-card {
  display: flex;
  flex-direction: column;
  min-width: 0;
}

.card-head {
  display: flex;
  align-items: center;
  gap: 12px;
}

.icon {
  width: 40px;
  height: 40px;
  border-radius: 10px;
  background: #2563eb;
  color: #fff;
  display: flex;
  align-items: center;
  justify-content: center;
  font-weight: 700;
  flex: 0 0 auto;
}

.meta {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 0;
}

.name {
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.tags {
  display: flex;
  gap: 4px;
  flex-wrap: wrap;
}

.desc {
  color: #6b7280;
  font-size: 13px;
  line-height: 1.5;
  margin: 10px 0 0;
  display: -webkit-box;
  -webkit-line-clamp: 3;
  -webkit-box-orient: vertical;
  overflow: hidden;
  min-height: 58px;
}

.review-note {
  margin-top: 8px;
}

.app-detail {
  display: flex;
  flex-direction: column;
  gap: 14px;
}

.detail-row {
  display: flex;
  flex-direction: column;
  gap: 4px;
  font-size: 13px;
}

.detail-row > span {
  color: #9ca3af;
  font-size: 12px;
}

.detail-row > p {
  margin: 0;
  line-height: 1.6;
  color: #374151;
  white-space: pre-wrap;
  word-break: break-word;
}

.detail-prompt {
  background: #f9fafb;
  border: 1px solid #e5e7eb;
  border-radius: 8px;
  padding: 10px 12px;
}

.actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  margin-top: 12px;
}

.actions :deep(.el-button + .el-button) {
  margin-left: 0;
}

.actions :deep(.el-button) {
  flex: 0 0 auto;
}

.store-head {
  display: flex;
  gap: 12px;
  margin-bottom: 12px;
}

.platform-bar {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  margin-bottom: 16px;
}

.sort-bar {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  margin-bottom: 10px;
}

.job-progress {
  margin-top: 10px;
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.job-progress-meta {
  display: flex;
  justify-content: space-between;
  font-size: 12px;
  color: #6b7280;
}

.job-eta {
  color: #9ca3af;
}
.platform-chip {
  cursor: pointer;
  user-select: none;
}

.section-title {
  margin: 8px 0 12px;
  font-size: 15px;
  font-weight: 600;
  color: #374151;
}

.client-body {
  margin: 0 0 8px;
  line-height: 1.6;
}
.client-hint {
  margin: 0 0 12px;
  color: #6b7280;
  font-size: 13px;
}

/* ---- enterprise login (SSO) ---- */
.org-picker {
  width: 150px;
}

.org-hint {
  margin: 0 0 12px;
  color: #6b7280;
  font-size: 13px;
  line-height: 1.6;
}

.org-input {
  width: 100%;
}

.org-action {
  width: 100%;
  margin-top: 10px;
}

.org-list {
  margin-top: 16px;
  border-top: 1px solid #e5e7eb;
  padding-top: 12px;
}

.org-list-title {
  font-size: 12px;
  color: #9ca3af;
  margin-bottom: 8px;
}

.org-row {
  display: flex;
  justify-content: space-between;
  align-items: center;
  font-size: 13px;
  padding: 6px 0;
}

.org-code {
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
  color: #2563eb;
  letter-spacing: 0.08em;
}
.sso-block {
  margin-top: 6px;
}

.sso-btn {
  width: 100%;
}

.sso-hint {
  margin: 4px 0 0;
  color: #6b7280;
  font-size: 12px;
  line-height: 1.5;
}

.sso-alert {
  margin-top: 12px;
}

.search {
  max-width: 360px;
}

.settings {
  max-width: 640px;
}

/* ---- create ---- */
.create {
  max-width: 860px;
}

.create-title {
  margin: 0 0 6px;
  font-size: 20px;
}

.create-sub {
  margin: 0 0 16px;
  color: #6b7280;
  font-size: 13px;
}

.create-row {
  display: flex;
  flex-wrap: wrap;
  gap: 12px;
  margin-top: 14px;
}

.create-chat {
  display: flex;
  flex-direction: column;
  gap: 12px;
  margin-top: 14px;
}

.create-chat-log {
  display: flex;
  flex-direction: column;
  gap: 10px;
  max-height: 480px;
  overflow-y: auto;
  padding: 4px 2px;
}

.create-chat-intro {
  padding: 14px 16px;
  border: 1px dashed #d1d5db;
  border-radius: 12px;
  background: #f9fafb;
  color: #6b7280;
  font-size: 13px;
  line-height: 1.6;
}

.create-options {
  border: 1px solid #e5e7eb;
  border-radius: 12px;
  padding: 14px;
  background: #fff;
}

.opt-title {
  font-size: 12px;
  color: #6b7280;
  margin: 2px 0 8px;
}

.opt-chips {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  margin-bottom: 12px;
}

.opt-chips .el-tag {
  cursor: pointer;
}

.standalone-row {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 10px;
  margin-top: 10px;
}

.standalone-fields {
  display: flex;
  flex-wrap: wrap;
  gap: 10px;
  margin-top: 10px;
}

.standalone-fields .el-input {
  flex: 1 1 260px;
}

.pick {
  width: 160px;
}

.generate-btn {
  margin-left: auto;
  min-width: 140px;
}

.create-alert {
  margin-top: 14px;
}

.create-hint {
  align-self: center;
  color: #9ca3af;
  font-size: 12px;
}

.muted {
  color: #6b7280;
  font-size: 13px;
}

.create-modes {
  margin-bottom: 12px;
}

.quota-bar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 14px;
  padding: 8px 12px;
  margin-bottom: 14px;
  background: #f9fafb;
  border: 1px solid #e5e7eb;
  border-radius: 8px;
  font-size: 12px;
  color: #4b5563;
}

.external-form {
  max-width: 560px;
}

/* ---- general chat ---- */
.chat-page {
  display: flex;
  flex-direction: column;
  gap: 10px;
  height: calc(100vh - 120px);
  max-width: 1000px;
}

/* The chat page owns its scroll: the log is the only scroll container, so the
   main area must not scroll as well (that stole the auto-follow). */
.content-chat {
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

.content-chat .chat-page {
  flex: 1;
  height: auto;
  min-height: 0;
}

.chat-quota {
  margin: 0;
  padding: 0 2px;
}

.chat-jobs {
  margin-top: 6px;
  padding-top: 10px;
  border-top: 1px dashed #e5e7eb;
}

.chat-jobs-title {
  margin: 0 0 8px;
  font-size: 13px;
  font-weight: 600;
  color: #6b7280;
}

.chat-shell {
  display: flex;
  flex-direction: column;
  height: calc(100vh - 140px);
  max-width: 900px;
}

.chat-log {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  padding: 8px 4px;
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.bubble-row {
  display: flex;
  flex-direction: column;
  gap: 6px;
  max-width: 78%;
}

.bubble-row.user {
  align-self: flex-end;
  align-items: flex-end;
}

.bubble-row.assistant {
  align-self: flex-start;
}

.bubble {
  padding: 10px 14px;
  border-radius: 12px;
  line-height: 1.6;
  font-size: 14px;
  white-space: pre-wrap;
  word-break: break-word;
  background: #fff;
  border: 1px solid #e5e7eb;
}

.bubble-row.user .bubble {
  background: #2563eb;
  border-color: #2563eb;
  color: #fff;
}

.skill-row {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  align-items: center;
}

.skill-hint {
  font-size: 12px;
  color: #9ca3af;
}

.bubble-action {
  align-self: flex-start;
}

.chat-input {
  display: flex;
  gap: 12px;
  align-items: flex-end;
}

.chat-input .el-textarea {
  flex: 1;
}

/* ---- version history ---- */
.version-list {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.version-row {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
  padding: 10px 12px;
  border: 1px solid #e5e7eb;
  border-radius: 8px;
}

.version-info {
  min-width: 0;
}

.version-name {
  font-weight: 600;
  font-size: 13px;
}

.version-meta {
  margin-top: 2px;
  font-size: 12px;
  color: #9ca3af;
}

.version-change {
  margin-top: 4px;
  font-size: 12px;
  color: #6b7280;
  word-break: break-word;
}

.version-time {
  margin-left: 8px;
  font-size: 12px;
  color: #9ca3af;
  font-weight: 400;
}

.version-prompt {
  margin-top: 8px;
  padding: 8px 10px;
  background: #f9fafb;
  border: 1px solid #eef0f3;
  border-radius: 6px;
  font-size: 12px;
  color: #374151;
  max-height: 160px;
  overflow: auto;
}

.version-prompt-label {
  display: block;
  font-size: 11px;
  color: #9ca3af;
  margin-bottom: 4px;
}

.version-prompt p {
  margin: 0;
  white-space: pre-wrap;
  word-break: break-word;
  line-height: 1.5;
}

.detail-empty {
  color: #9ca3af;
}

.detail-messages {
  margin: 0;
  padding-left: 18px;
  font-size: 13px;
  line-height: 1.6;
  color: #374151;
  max-height: 220px;
  overflow: auto;
}

/* ---- generation jobs ---- */
.jobs {
  margin-top: 22px;
}

.job-list {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.job-card {
  border: 1px solid #e5e7eb;
}

.job-card-muted {
  opacity: 0.55;
}

.job-head {
  display: flex;
  align-items: center;
  gap: 8px;
}

.job-time {
  margin-left: auto;
  color: #9ca3af;
  font-size: 12px;
}

.job-desc {
  margin: 10px 0 0;
  font-size: 13px;
  line-height: 1.5;
  color: #111827;
  word-break: break-word;
}

.job-message {
  margin: 6px 0 0;
  font-size: 12px;
  color: #b45309;
}

.result {
  margin-top: 18px;
}

/* ---- runner ---- */
.runner-state {
  height: 100%;
  display: flex;
  align-items: center;
  justify-content: center;
}

.runner-frame {
  width: 100%;
  height: 100%;
  border: 0;
  display: block;
  background: #fff;
}

:deep(.runner-dialog .el-dialog__body) {
  padding: 0;
  height: calc(100vh - 55px);
  overflow: hidden;
}

/* ---- Feishu-style workspace switch (bottom-left) ---- */
.side-footer {
  margin-top: auto;
  padding: 10px;
  border-top: 1px solid #1f2937;
}

.workspace-switch {
  width: 100%;
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 8px;
  border: 0;
  border-radius: 8px;
  background: transparent;
  color: #e5e7eb;
  cursor: pointer;
  text-align: left;
}

.workspace-switch:hover {
  background: #1f2937;
}

.workspace-avatar {
  width: 30px;
  height: 30px;
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: center;
  border-radius: 8px;
  background: #2563eb;
  color: #fff;
  font-size: 13px;
  font-weight: 600;
}

.workspace-avatar.small {
  width: 24px;
  height: 24px;
  border-radius: 6px;
  font-size: 12px;
}

.workspace-avatar.add {
  background: #e5e7eb;
  color: #374151;
}

.workspace-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 13px;
}

.workspace-chevron {
  color: #9ca3af;
  font-size: 12px;
}

.workspace-menu {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.workspace-menu-title {
  padding: 4px 8px 8px;
  font-size: 12px;
  color: #9ca3af;
}

.workspace-item {
  width: 100%;
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 8px;
  border: 0;
  border-radius: 8px;
  background: transparent;
  color: #111827;
  font-size: 13px;
  text-align: left;
  cursor: pointer;
}

.workspace-item:hover {
  background: #f3f4f6;
}

.workspace-item.active {
  background: #eff6ff;
}

.workspace-item-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.workspace-check {
  color: #2563eb;
  font-weight: 700;
}

.workspace-divider {
  height: 1px;
  margin: 6px 4px;
  background: #e5e7eb;
}

.onboarding {
  position: fixed;
  inset: 0;
  z-index: 3000;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 24px;
  background: rgba(12, 16, 24, 0.72);
  backdrop-filter: blur(6px);
}
.onboarding-card {
  width: 640px;
  max-width: 100%;
  max-height: calc(100vh - 48px);
  overflow: auto;
  padding: 28px;
  border-radius: 16px;
  background: #fff;
  box-shadow: 0 24px 80px rgba(0, 0, 0, 0.28);
}
.onboarding-card h2 { margin: 0 0 8px; font-size: 22px; }
.onboarding-sub { margin: 0 0 18px; color: #667085; line-height: 1.6; }
.preset-grid {
  display: grid;
  grid-template-columns: repeat(3, 1fr);
  gap: 10px;
  margin-bottom: 18px;
}
.preset {
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding: 10px 12px;
  border: 1px solid #e4e7ec;
  border-radius: 10px;
  background: #fff;
  text-align: left;
  cursor: pointer;
}
.preset span { color: #98a2b3; font-size: 12px; }
.preset.on { border-color: #2563eb; box-shadow: 0 0 0 2px rgba(37, 99, 235, 0.15); }
.onboarding-form { margin-top: 4px; }
.onboarding-error { margin: 0 0 12px; color: #d92d20; font-size: 13px; }
.onboarding-actions { display: flex; gap: 10px; align-items: center; }
.onboarding-note { margin: 14px 0 0; color: #98a2b3; font-size: 12px; line-height: 1.5; }
@media (max-width: 640px) {
  .preset-grid { grid-template-columns: repeat(2, 1fr); }
  .onboarding-card { padding: 20px; }
}

.edition-hint { margin-top: 6px; color: #98a2b3; font-size: 12px; }
.upsell-card {
  margin-bottom: 18px;
  padding: 18px 20px;
  border: 1px solid #dbe7ff;
  border-radius: 14px;
  background: linear-gradient(135deg, #f5f9ff 0%, #eef4ff 100%);
}
.upsell-head { display: flex; align-items: flex-start; justify-content: space-between; gap: 12px; }
.upsell-head h3 { margin: 0 0 4px; font-size: 16px; }
.upsell-head p { margin: 0; color: #475467; font-size: 13px; line-height: 1.6; }
.upsell-close {
  border: 0;
  background: transparent;
  color: #667085;
  font-size: 20px;
  line-height: 1;
  cursor: pointer;
}
.upsell-grid { display: grid; grid-template-columns: repeat(3, 1fr); gap: 12px; margin: 16px 0; }
.upsell-grid div { display: flex; flex-direction: column; gap: 4px; }
.upsell-grid b { font-size: 13px; }
.upsell-grid span { color: #667085; font-size: 12px; line-height: 1.5; }
.upsell-actions { display: flex; gap: 8px; align-items: center; }
.upsell-dialog-desc { margin: 0 0 14px; color: #475467; line-height: 1.6; }
.upsell-dialog-list { display: flex; flex-direction: column; gap: 12px; }
.upsell-dialog-list div { display: flex; flex-direction: column; gap: 3px; }
.upsell-dialog-list span { color: #667085; font-size: 13px; line-height: 1.5; }
.upsell-contact { margin: 18px 0 0; color: #667085; font-size: 13px; }
.settings-page {
  max-width: 860px;
  margin: 0 auto;
  display: flex;
  flex-direction: column;
  gap: 16px;
}
.settings-section {
  background: #fff;
  border: 1px solid #eaecf0;
  border-radius: 14px;
  padding: 22px 24px;
}
.settings-section h3 { margin: 0 0 4px; font-size: 16px; }
.section-desc { margin: 0 0 18px; color: #667085; font-size: 13px; line-height: 1.6; }
.system-grid {
  display: grid;
  grid-template-columns: repeat(2, 1fr);
  gap: 12px;
  margin-bottom: 16px;
}
.system-grid div {
  display: flex;
  justify-content: space-between;
  padding: 10px 12px;
  background: #f9fafb;
  border-radius: 8px;
  font-size: 13px;
}
.config-head { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
.license-banner {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 10px 18px;
  background: #fffaeb;
  border-bottom: 1px solid #fedf89;
  color: #93370d;
  font-size: 13px;
}
.license-banner.expired { background: #fef3f2; border-bottom-color: #fecdca; color: #b42318; }
.license-banner-actions { display: flex; align-items: center; gap: 8px; }
.license-close {
  border: 0;
  background: transparent;
  color: inherit;
  font-size: 18px;
  line-height: 1;
  cursor: pointer;
}
.migration-actions { display: flex; gap: 8px; }
.migration-result { margin: 12px 0 0; color: #475467; font-size: 13px; }
.config-head-actions { display: flex; gap: 8px; }
.config-path {
  margin: 0 0 8px;
  color: #98a2b3;
  font-size: 12px;
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
}
.config-editor :deep(textarea) {
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
  font-size: 13px;
  line-height: 1.5;
}
.config-actions { margin-top: 10px; }
</style>
