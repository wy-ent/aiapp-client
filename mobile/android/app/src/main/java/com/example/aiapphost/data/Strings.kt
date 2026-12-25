package com.example.aiapphost.data

/** Minimal bilingual strings for the native shell (mirrors the PC/web i18n keys). */
class Strings(private val lang: String) {
    private val zh: Boolean get() = lang == "zh"

    val apps: String get() = if (zh) "我的应用" else "My Apps"
    val store: String get() = if (zh) "商店" else "Store"
    val settings: String get() = if (zh) "设置" else "Settings"
    val install: String get() = if (zh) "安装" else "Install"
    val open: String get() = if (zh) "打开" else "Open"
    val run: String get() = if (zh) "运行" else "Run"
    val uninstall: String get() = if (zh) "卸载" else "Uninstall"
    val close: String get() = if (zh) "关闭" else "Close"
    val refresh: String get() = if (zh) "刷新" else "Refresh"
    val loading: String get() = if (zh) "加载中..." else "Loading..."
    val noApps: String get() = if (zh) "还没有安装应用，去商店看看吧。" else "No apps installed yet. Browse the store."
    val searchHint: String get() = if (zh) "搜索应用" else "Search apps"
    val backendUrl: String get() = if (zh) "后端地址" else "Backend URL"
    val language: String get() = if (zh) "语言" else "Language"
    val platform: String get() = if (zh) "平台" else "Platform"
    val renderer: String get() = if (zh) "渲染器" else "Renderer"
    val clearData: String get() = if (zh) "清除所有数据" else "Clear All Data"
    val clearConfirm: String get() = if (zh) "确定清除全部本地数据？" else "Clear all local data?"
    val retry: String get() = if (zh) "重试" else "Retry"
    val storeFailed: String get() = if (zh) "商店加载失败" else "Failed to load store"
    val cancel: String get() = if (zh) "取消" else "Cancel"
    val apply: String get() = if (zh) "保存" else "Apply"
    val copy: String get() = if (zh) "复制" else "Copy"
    val copied: String get() = if (zh) "已复制" else "Copied"
}
