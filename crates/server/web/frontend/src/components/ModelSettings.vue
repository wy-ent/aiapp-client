<script setup lang="ts">
import { onMounted, ref } from 'vue';
import { useI18n } from 'vue-i18n';
import { ElButton, ElForm, ElFormItem, ElInput, ElMessage, ElOption, ElSelect } from 'element-plus';
import { AiappApi } from '../shared/api';
import CopyChip from './CopyChip.vue';
import { errorToast } from '../shared/copy';

const emit = defineEmits<{ saved: [] }>();
const { t } = useI18n();
const api = new AiappApi();

const MODEL_PRESETS = [
  { id: 'deepseek', name: 'DeepSeek', base: 'https://api.deepseek.com/v1', model: 'deepseek-chat', hint: '' },
  { id: 'qwen', name: '阿里云百炼', base: 'https://dashscope.aliyuncs.com/compatible-mode/v1', model: 'qwen-plus', hint: '' },
  { id: 'hunyuan', name: '腾讯云混元', base: 'https://api.hunyuan.cloud.tencent.com/v1', model: 'hunyuan-turbos-latest', hint: '' },
  { id: 'kimi', name: 'Kimi', base: 'https://api.moonshot.cn/v1', model: 'moonshot-v1-8k', hint: '' },
  { id: 'glm', name: '智谱 GLM', base: 'https://open.bigmodel.cn/api/paas/v4', model: 'glm-4-flash', hint: '' },
  { id: 'siliconflow', name: '硅基流动', base: 'https://api.siliconflow.cn/v1', model: 'deepseek-ai/DeepSeek-V3', hint: '' },
  { id: 'ark', name: '豆包 / 火山方舟', base: 'https://ark.cn-beijing.volces.com/api/v3', model: '', hint: 'ark_model_hint' },
  { id: 'custom', name: '自定义 / OpenAI', base: '', model: '', hint: '' },
] as const;

const selectedPreset = ref('');
const aiBaseUrl = ref('');
const aiApiKey = ref('');
const aiModel = ref('');
const aiHasKey = ref(false);
const aiSaving = ref(false);
const aiTesting = ref(false);
const loadingModels = ref(false);
const models = ref<string[]>([]);
const error = ref('');

async function reload() {
  try {
    const res = await api.settings();
    if (!res.ok) return;
    aiBaseUrl.value = res.settings.ai_base_url || '';
    aiApiKey.value = res.settings.ai_api_key || '';
    aiModel.value = res.settings.ai_model || '';
    aiHasKey.value = !!res.settings.has_key;
  } catch {
    // Older backend: leave the form empty.
  }
}

function pickPreset(preset: (typeof MODEL_PRESETS)[number]) {
  selectedPreset.value = preset.id;
  aiBaseUrl.value = preset.base;
  aiModel.value = preset.model;
  error.value = '';
}

function requireKey(): boolean {
  if (aiApiKey.value.trim() || aiHasKey.value) return true;
  error.value = t('need_api_key');
  errorToast(t('need_api_key'));
  return false;
}

async function fetchModels() {
  if (!requireKey()) return;
  loadingModels.value = true;
  error.value = '';
  try {
    const res = await api.listModels({
      ai_api_key: aiApiKey.value,
      ai_base_url: aiBaseUrl.value,
    });
    if (res.ok) {
      models.value = res.models;
      if (!aiModel.value && res.models.length) aiModel.value = res.models[0];
      ElMessage.success(t('models_fetched', { n: res.models.length }));
    } else {
      error.value = res.error || t('models_failed');
      errorToast(error.value);
    }
  } finally {
    loadingModels.value = false;
  }
}

async function testConnection() {
  if (!requireKey()) return;
  aiTesting.value = true;
  error.value = '';
  try {
    const res = await api.testSettings({
      ai_api_key: aiApiKey.value,
      ai_base_url: aiBaseUrl.value,
      ai_model: aiModel.value,
    });
    if (res.ok) {
      ElMessage.success(t('test_ok'));
    } else {
      error.value = res.error || t('test_failed');
      errorToast(error.value);
    }
  } finally {
    aiTesting.value = false;
  }
}

async function save() {
  aiSaving.value = true;
  error.value = '';
  try {
    const res = await api.saveSettings({
      ai_api_key: aiApiKey.value,
      ai_base_url: aiBaseUrl.value,
      ai_model: aiModel.value,
    });
    if (res.ok) {
      aiHasKey.value = aiHasKey.value || !!aiApiKey.value;
      ElMessage.success(t('saved'));
      emit('saved');
    } else {
      error.value = res.error || t('save_failed');
    }
  } finally {
    aiSaving.value = false;
  }
}

onMounted(reload);
defineExpose({ reload });
</script>

<template>
  <div class="model-settings">
    <div class="preset-grid">
      <button
        v-for="preset in MODEL_PRESETS"
        :key="preset.id"
        type="button"
        class="preset"
        :class="{ on: selectedPreset === preset.id }"
        @click="pickPreset(preset)"
      >
        <b>{{ preset.name }}</b>
        <span v-if="preset.hint">{{ t(preset.hint) }}</span>
        <span v-else>{{ preset.model || t('preset_custom') }}</span>
      </button>
    </div>
    <el-form label-width="90px">
      <el-form-item :label="t('ai_api_key')">
        <el-input v-model="aiApiKey" type="password" show-password placeholder="sk-..." />
      </el-form-item>
      <el-form-item :label="t('ai_base_url')">
        <el-input v-model="aiBaseUrl" placeholder="https://api.deepseek.com/v1" />
      </el-form-item>
      <el-form-item :label="t('ai_model')">
        <div class="model-row">
          <el-select
            v-model="aiModel"
            filterable
            allow-create
            default-first-option
            :placeholder="t('ai_model')"
          >
            <el-option v-for="m in models" :key="m" :label="m" :value="m" />
          </el-select>
          <el-button :loading="loadingModels" @click="fetchModels">{{ t('fetch_models') }}</el-button>
        </div>
      </el-form-item>
    </el-form>
    <div v-if="error" class="err-row">
      <p class="err">{{ error }}</p>
      <CopyChip :text="error" />
    </div>
    <div class="actions">
      <el-button :loading="aiTesting" @click="testConnection">{{ t('test_connection') }}</el-button>
      <el-button type="primary" :loading="aiSaving" @click="save">{{ t('save') }}</el-button>
    </div>
  </div>
</template>

<style scoped>
.preset-grid {
  display: grid;
  grid-template-columns: repeat(4, 1fr);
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
.model-row { display: flex; gap: 8px; width: 100%; }
.model-row .el-select { flex: 1; }
.err-row { display: flex; align-items: flex-start; gap: 8px; margin: 0 0 12px; }
.err-row .err { flex: 1; min-width: 0; margin: 0; color: #d92d20; font-size: 13px; word-break: break-word; }
.actions { display: flex; gap: 10px; align-items: center; }
@media (max-width: 720px) {
  .preset-grid { grid-template-columns: repeat(2, 1fr); }
}
</style>
