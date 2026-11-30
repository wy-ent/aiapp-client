package com.example.aiapphost

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import com.example.aiapphost.data.ClientStore
import com.example.aiapphost.ui.AppShell

/**
 * Native Android shell (Jetpack Compose) for the aiapp ecosystem.
 *
 * The same UI contract as the PC/web client: catalog from `aiapp-server`, locally installed apps,
 * settings; apps run in a WebView with the native bridge injected (`bridge/WebAppBridge.kt`).
 */
class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent {
            MaterialTheme {
                Surface(Modifier.fillMaxSize()) {
                    val store = remember { ClientStore(applicationContext) }
                    LaunchedEffect(Unit) {
                        if (store.market.isEmpty()) store.loadMarket()
                    }
                    AppShell(store)
                }
            }
        }
    }
}
