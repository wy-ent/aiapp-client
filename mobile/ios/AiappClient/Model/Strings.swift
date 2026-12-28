import Foundation

/// Minimal bilingual strings for the native shell (mirrors the PC/web i18n keys).
struct Strings {
    let lang: String

    private var zh: Bool { lang == "zh" }

    var apps: String { zh ? "我的应用" : "My Apps" }
    var store: String { zh ? "商店" : "Store" }
    var settings: String { zh ? "设置" : "Settings" }
    var install: String { zh ? "安装" : "Install" }
    var open: String { zh ? "打开" : "Open" }
    var run: String { zh ? "运行" : "Run" }
    var uninstall: String { zh ? "卸载" : "Uninstall" }
    var close: String { zh ? "关闭" : "Close" }
    var refresh: String { zh ? "刷新" : "Refresh" }
    var loading: String { zh ? "加载中..." : "Loading..." }
    var noApps: String { zh ? "还没有安装应用，去商店看看吧。" : "No apps installed yet. Browse the store." }
    var searchHint: String { zh ? "搜索应用" : "Search apps" }
    var backendURL: String { zh ? "后端地址" : "Backend URL" }
    var language: String { zh ? "语言" : "Language" }
    var platform: String { zh ? "平台" : "Platform" }
    var renderer: String { zh ? "渲染器" : "Renderer" }
    var clearData: String { zh ? "清除所有数据" : "Clear All Data" }
    var clearConfirm: String { zh ? "确定清除全部本地数据？" : "Clear all local data?" }
    var retry: String { zh ? "重试" : "Retry" }
    var storeFailed: String { zh ? "商店加载失败" : "Failed to load store" }
    var invalidURL: String { zh ? "后端地址无效" : "Invalid backend URL" }
    var copy: String { zh ? "复制" : "Copy" }
    var copied: String { zh ? "已复制" : "Copied" }
}
