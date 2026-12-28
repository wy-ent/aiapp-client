package com.example.aiapphost.bridge

import android.content.Context
import android.webkit.JavascriptInterface
import java.io.File

/**
 * Native side of `window.__aiapp_bridge` for Android.
 *
 * Same contract as `AiappHostBridge` (Rust C-ABI), the iOS `WebAppBridge` and the PC/web
 * `bridge.ts`: storage / notification / log / platform. The JS wrapper installed by
 * [SCRIPT] adapts this synchronous `@JavascriptInterface` object to the Promise API.
 */
class WebAppBridge(context: Context, appId: String) {
    private val dataDir: File = File(context.filesDir, "aiapp/apps/$appId").apply { mkdirs() }

    @JavascriptInterface
    fun storageSet(key: String, base64: String): Boolean = runCatching {
        val file = fileFor(key) ?: return false
        file.parentFile?.mkdirs()
        file.writeBytes(android.util.Base64.decode(base64, android.util.Base64.DEFAULT))
        true
    }.getOrDefault(false)

    /** Returns base64 (or null when the key is absent). */
    @JavascriptInterface
    fun storageGet(key: String): String? = runCatching {
        val file = fileFor(key) ?: return null
        if (!file.exists()) return null
        android.util.Base64.encodeToString(file.readBytes(), android.util.Base64.NO_WRAP)
    }.getOrNull()

    @JavascriptInterface
    fun storageDelete(key: String): Boolean = runCatching {
        fileFor(key)?.delete() != false
    }.getOrDefault(false)

    @JavascriptInterface
    fun showNotification(title: String, body: String) {
        // Hook a real NotificationManager here (channel + POST_NOTIFICATIONS on API 33+).
        android.util.Log.i("aiapp:notification", "$title: $body")
    }

    @JavascriptInterface
    fun log(level: String, message: String) {
        android.util.Log.println(
            when (level) {
                "error" -> android.util.Log.ERROR
                "warn" -> android.util.Log.WARN
                else -> android.util.Log.INFO
            },
            "aiapp",
            message,
        )
    }

    @JavascriptInterface
    fun platform(): String = "android"

    @JavascriptInterface
    fun rendererMode(): String = "webview"

    private fun fileFor(key: String): File? {
        if (key.isEmpty()) return null
        val parts = key.split('/')
        if (parts.any { it.isEmpty() || it == "." || it == ".." || it.contains('\\') }) return null
        return parts.fold(dataDir) { acc, part -> File(acc, part) }
    }

    companion object {
        const val JS_NAME = "AiappNative"

        /** Adapter from the sync JS interface to the Promise-based HostApi contract. */
        val SCRIPT: String = """
            (function () {
              if (window.__aiapp_bridge || !window.$JS_NAME) return;
              var n = window.$JS_NAME;
              function bytesToBase64(bytes) {
                var bin = '';
                var arr = Array.from(bytes || []);
                for (var i = 0; i < arr.length; i += 1) bin += String.fromCharCode(arr[i]);
                return btoa(bin);
              }
              function base64ToBytes(b64) {
                var bin = atob(b64);
                var out = new Uint8Array(bin.length);
                for (var i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i);
                return out;
              }
              window.__aiapp_bridge = {
                storage_set: function (key, value) {
                  return Promise.resolve(n.storageSet(key, bytesToBase64(value)));
                },
                storage_get: function (key) {
                  return Promise.resolve(n.storageGet(key)).then(function (v) {
                    return v == null ? null : base64ToBytes(v);
                  });
                },
                storage_delete: function (key) { return Promise.resolve(n.storageDelete(key)); },
                show_notification: function (title, body) {
                  try { n.showNotification(title, body); } catch (e) {}
                  return Promise.resolve();
                },
                log: function (level, message) { try { n.log(level, message); } catch (e) {} },
                platform: function () { return Promise.resolve(n.platform()); },
                renderer_mode: function () { return Promise.resolve(n.rendererMode()); }
              };
            })();
        """.trimIndent()
    }
}
