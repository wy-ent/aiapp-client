package com.example.aiapphost.data

import android.content.Context
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray

/**
 * Native client state: settings, installed apps and the store catalog.
 *
 * One-to-one with the PC/web Pinia store, so both clients behave the same against the same
 * backend. Persistence uses `SharedPreferences` (installed apps survive restarts).
 */
class ClientStore(context: Context) {
    private val prefs = context.getSharedPreferences("aiapp", Context.MODE_PRIVATE)
    private val scope = CoroutineScope(Dispatchers.Main + SupervisorJob())

    var backendUrl by mutableStateOf(prefs.getString(KEY_BACKEND, null) ?: DEFAULT_BACKEND)
        private set
    var lang by mutableStateOf(prefs.getString(KEY_LANG, null) ?: "zh")
        private set
    var installed by mutableStateOf(loadInstalled())
        private set
    var market by mutableStateOf(emptyList<MarketApp>())
        private set
    var loading by mutableStateOf(false)
        private set
    var error by mutableStateOf<String?>(null)
        private set
    var running by mutableStateOf<InstalledApp?>(null)
        private set

    val api: AiappApi get() = AiappApi(backendUrl)
    val strings: Strings get() = Strings(lang)

    // ---- settings ----

    fun setBackendUrl(value: String) {
        backendUrl = value.trim().ifEmpty { DEFAULT_BACKEND }
        prefs.edit().putString(KEY_BACKEND, backendUrl).apply()
        loadMarket()
    }

    fun setLang(value: String) {
        lang = value
        prefs.edit().putString(KEY_LANG, value).apply()
    }

    // ---- catalog ----

    fun loadMarket() {
        if (loading) return
        loading = true
        error = null
        val client = api
        scope.launch {
            try {
                market = withContext(Dispatchers.IO) { client.market() }
            } catch (e: Exception) {
                market = emptyList()
                error = e.message ?: e.toString()
            } finally {
                loading = false
            }
        }
    }

    // ---- library ----

    fun isInstalled(id: String): Boolean = installed.any { it.id == id }

    fun install(app: MarketApp) {
        if (isInstalled(app.id)) return
        installed = installed + InstalledApp.from(app)
        persistInstalled()
    }

    fun uninstall(id: String) {
        installed = installed.filterNot { it.id == id }
        persistInstalled()
        // Best effort: also drop it from the server-side "My Apps" when signed in.
        val client = api
        scope.launch { runCatching { withContext(Dispatchers.IO) { api.uninstall(id) } } }
    }

    fun clearAll() {
        installed = emptyList()
        prefs.edit().clear().apply()
        backendUrl = DEFAULT_BACKEND
        lang = "zh"
        loadMarket()
    }

    // ---- runtime ----

    fun run(id: String) {
        running = installed.firstOrNull { it.id == id } ?: market.firstOrNull { it.id == id }?.let(InstalledApp::from)
    }

    fun close() {
        running = null
    }

    // ---- persistence ----

    private fun persistInstalled() {
        val array = JSONArray()
        installed.forEach { array.put(it.toJson()) }
        prefs.edit().putString(KEY_INSTALLED, array.toString()).apply()
    }

    private fun loadInstalled(): List<InstalledApp> {
        val raw = prefs.getString(KEY_INSTALLED, null) ?: return emptyList()
        return runCatching {
            val array = JSONArray(raw)
            buildList {
                for (i in 0 until array.length()) {
                    array.optJSONObject(i)?.let { add(InstalledApp.fromJson(it)) }
                }
            }
        }.getOrDefault(emptyList())
    }

    companion object {
        /** `10.0.2.2` reaches the host machine from the Android emulator. */
        const val DEFAULT_BACKEND = "http://10.0.2.2:8080"
        private const val KEY_BACKEND = "backendUrl"
        private const val KEY_LANG = "lang"
        private const val KEY_INSTALLED = "installed"
    }
}
