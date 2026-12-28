package com.example.aiapphost.ui

import android.annotation.SuppressLint
import android.graphics.Bitmap
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.viewinterop.AndroidView
import com.example.aiapphost.bridge.WebAppBridge

/**
 * WebView that hosts one app's UI and exposes the native bridge as `window.__aiapp_bridge`.
 *
 * Mirrors the iOS `AppWebView`: the app itself is rendered by the shared web renderer served by
 * `aiapp-server` (`?app=<id>`), while host capabilities stay native (see [WebAppBridge]).
 */
@SuppressLint("SetJavaScriptEnabled")
@Composable
fun AppWebView(url: String, appId: String, modifier: Modifier = Modifier) {
    AndroidView(
        modifier = modifier.fillMaxSize(),
        factory = { context ->
            WebView(context).apply {
                settings.javaScriptEnabled = true
                settings.domStorageEnabled = true
                settings.mediaPlaybackRequiresUserGesture = false
                addJavascriptInterface(WebAppBridge(context, appId), WebAppBridge.JS_NAME)
                webViewClient = object : WebViewClient() {
                    override fun onPageStarted(view: WebView?, url: String?, favicon: Bitmap?) {
                        super.onPageStarted(view, url, favicon)
                        view?.evaluateJavascript(WebAppBridge.SCRIPT, null)
                    }
                }
                loadUrl(url)
            }
        },
    )
}
