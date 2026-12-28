package com.example.aiapphost.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Home
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.ShoppingCart
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CenterAlignedTopAppBar
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import com.example.aiapphost.data.ClientStore
import com.example.aiapphost.data.InstalledApp
import com.example.aiapphost.data.MarketApp

/**
 * Native shell: three tabs backed by the same `aiapp-server` interface as the PC/web client.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AppShell(store: ClientStore) {
    var tab by remember { mutableIntStateOf(0) }
    val s = store.strings

    Scaffold(
        topBar = {
            CenterAlignedTopAppBar(
                title = {
                    Text(
                        when (tab) {
                            0 -> s.apps
                            1 -> s.store
                            else -> s.settings
                        }
                    )
                }
            )
        },
        bottomBar = {
            NavigationBar {
                NavigationBarItem(
                    selected = tab == 0,
                    onClick = { tab = 0 },
                    icon = { Icon(Icons.Filled.Home, contentDescription = null) },
                    label = { Text(s.apps) },
                )
                NavigationBarItem(
                    selected = tab == 1,
                    onClick = { tab = 1 },
                    icon = { Icon(Icons.Filled.ShoppingCart, contentDescription = null) },
                    label = { Text(s.store) },
                )
                NavigationBarItem(
                    selected = tab == 2,
                    onClick = { tab = 2 },
                    icon = { Icon(Icons.Filled.Settings, contentDescription = null) },
                    label = { Text(s.settings) },
                )
            }
        },
    ) { padding ->
        Box(Modifier.padding(padding).fillMaxSize()) {
            when (tab) {
                0 -> AppsScreen(store)
                1 -> StoreScreen(store)
                else -> SettingsScreen(store)
            }
        }
    }

    store.running?.let { app -> AppRuntimeDialog(app, store) }
}

@Composable
private fun AppsScreen(store: ClientStore) {
    val s = store.strings
    if (store.installed.isEmpty()) {
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            Text(s.noApps, style = MaterialTheme.typography.bodyMedium)
        }
        return
    }
    LazyColumn(
        modifier = Modifier.fillMaxSize().padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        items(store.installed, key = { it.id }) { app ->
            AppCard(
                name = app.name,
                description = app.description,
                primary = Pair(s.run, { store.run(app.id) }),
                secondary = Pair(s.uninstall, { store.uninstall(app.id) }),
            )
        }
    }
}

@Composable
private fun StoreScreen(store: ClientStore) {
    val s = store.strings
    var query by remember { mutableStateOf("") }

    Column(Modifier.fillMaxSize().padding(horizontal = 12.dp)) {
        OutlinedTextField(
            value = query,
            onValueChange = { query = it },
            placeholder = { Text(s.searchHint) },
            singleLine = true,
            modifier = Modifier.fillMaxWidth().padding(vertical = 8.dp),
        )

        when {
            store.loading && store.market.isEmpty() -> {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { Text(s.loading) }
            }

            store.error != null && store.market.isEmpty() -> {
                val clipboard = LocalClipboardManager.current
                val errorText = store.error ?: ""
                Column(
                    Modifier.fillMaxSize(),
                    verticalArrangement = Arrangement.Center,
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Text(s.storeFailed, style = MaterialTheme.typography.titleSmall)
                    SelectionContainer {
                        Text(errorText, style = MaterialTheme.typography.bodySmall)
                    }
                    Spacer(Modifier.height(12.dp))
                    Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        Button(onClick = { store.loadMarket() }) { Text(s.retry) }
                        OutlinedButton(onClick = {
                            clipboard.setText(AnnotatedString(errorText))
                        }) { Text(s.copy) }
                    }
                }
            }

            else -> {
                val q = query.trim().lowercase()
                val apps = if (q.isEmpty()) store.market else store.market.filter {
                    it.name.lowercase().contains(q) || it.description.lowercase().contains(q)
                }
                LazyColumn(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    items(apps, key = { it.id }) { app ->
                        val installed = store.isInstalled(app.id)
                        AppCard(
                            name = app.name,
                            description = app.description,
                            primary = if (installed) Pair(s.open, { store.run(app.id) })
                            else Pair(s.install, { store.install(app) }),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun SettingsScreen(store: ClientStore) {
    val s = store.strings
    var urlDraft by remember { mutableStateOf(store.backendUrl) }
    var confirmClear by remember { mutableStateOf(false) }

    Column(Modifier.fillMaxSize().padding(16.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
        OutlinedTextField(
            value = urlDraft,
            onValueChange = { urlDraft = it },
            label = { Text(s.backendUrl) },
            singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
            modifier = Modifier.fillMaxWidth(),
        )
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(onClick = { store.setBackendUrl(urlDraft) }) { Text(s.apply) }
        }

        Text(s.language, style = MaterialTheme.typography.labelLarge)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            FilterChip(selected = store.lang == "en", onClick = { store.setLang("en") }, label = { Text("EN") })
            FilterChip(selected = store.lang == "zh", onClick = { store.setLang("zh") }, label = { Text("中文") })
        }

        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text(s.platform, style = MaterialTheme.typography.bodyMedium)
            Text("Android", style = MaterialTheme.typography.bodyMedium)
        }
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text(s.renderer, style = MaterialTheme.typography.bodyMedium)
            Text("webview", style = MaterialTheme.typography.bodyMedium)
        }

        Spacer(Modifier.height(8.dp))
        OutlinedButton(
            onClick = { confirmClear = true },
            modifier = Modifier.fillMaxWidth(),
        ) { Text(s.clearData) }
    }

    if (confirmClear) {
        AlertDialog(
            onDismissRequest = { confirmClear = false },
            title = { Text(s.clearData) },
            text = { Text(s.clearConfirm) },
            confirmButton = {
                TextButton(onClick = {
                    confirmClear = false
                    store.clearAll()
                    urlDraft = store.backendUrl
                }) { Text(s.clearData) }
            },
            dismissButton = {
                TextButton(onClick = { confirmClear = false }) { Text(s.cancel) }
            },
        )
    }
}

@Composable
private fun AppCard(
    name: String,
    description: String,
    primary: Pair<String, () -> Unit>,
    secondary: Pair<String, () -> Unit>? = null,
) {
    Card(Modifier.fillMaxWidth()) {
        Row(Modifier.padding(12.dp), verticalAlignment = Alignment.CenterVertically) {
            Box(
                Modifier
                    .width(42.dp)
                    .height(42.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    name.take(1).uppercase(),
                    style = MaterialTheme.typography.titleMedium,
                    color = MaterialTheme.colorScheme.primary,
                )
            }
            Spacer(Modifier.width(10.dp))
            Column(Modifier.weight(1f)) {
                Text(name, style = MaterialTheme.typography.titleSmall)
                if (description.isNotEmpty()) {
                    Text(
                        description,
                        style = MaterialTheme.typography.bodySmall,
                        maxLines = 2,
                    )
                }
            }
            Column(horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Button(onClick = primary.second) { Text(primary.first) }
                if (secondary != null) {
                    TextButton(onClick = secondary.second) { Text(secondary.first) }
                }
            }
        }
    }
}

/** Full-screen runtime; the app page runs in the WebView with the native bridge injected. */
@Composable
private fun AppRuntimeDialog(app: InstalledApp, store: ClientStore) {
    val s = store.strings
    Dialog(
        onDismissRequest = { store.close() },
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(Modifier.fillMaxSize()) {
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 10.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(app.name, style = MaterialTheme.typography.titleMedium)
                TextButton(onClick = { store.close() }) { Text(s.close) }
            }
            AppWebView(
                url = store.api.renderUrl(app.id, store.lang),
                appId = app.id,
                modifier = Modifier.weight(1f),
            )
        }
    }
}
