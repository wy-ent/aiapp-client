package com.example.aiapphost.data

import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedReader
import java.net.HttpURLConnection
import java.net.URL
import java.net.URLEncoder

/** One marketplace entry (`GET /api/market`). */
data class MarketApp(
    val id: String,
    val name: String,
    val description: String,
    val category: String,
    val version: String,
)

/** An app installed on this device (persisted locally). */
data class InstalledApp(
    val id: String,
    val name: String,
    val description: String,
    val category: String,
) {
    fun toJson(): JSONObject = JSONObject()
        .put("id", id)
        .put("name", name)
        .put("description", description)
        .put("category", category)

    companion object {
        fun from(app: MarketApp) = InstalledApp(app.id, app.name, app.description, app.category)

        fun fromJson(json: JSONObject) = InstalledApp(
            id = json.optString("id"),
            name = json.optString("name"),
            description = json.optString("description"),
            category = json.optString("category"),
        )
    }
}

/**
 * Unified backend interface — the only place that knows route paths.
 *
 * The native app, the PC/web Vue shell and the native host bridge all speak this same
 * `aiapp-server` HTTP API.
 */
class AiappApi(baseUrl: String) {
    private val root: String = baseUrl.trimEnd('/')

    fun renderUrl(appId: String, lang: String): String {
        val id = URLEncoder.encode(appId, "UTF-8")
        return "$root/?app=$id&lang=$lang"
    }

    fun wasmUrl(appId: String): String = "$root/api/app/${URLEncoder.encode(appId, "UTF-8")}/wasm"

    fun market(): List<MarketApp> {
        val body = JSONObject(get("/api/market"))
        val apps = body.optJSONArray("apps") ?: JSONArray()
        return buildList {
            for (i in 0 until apps.length()) {
                val item = apps.optJSONObject(i) ?: continue
                add(
                    MarketApp(
                        id = item.optString("id"),
                        name = item.optString("name"),
                        description = item.optString("description"),
                        category = item.optString("category"),
                        version = item.optString("version"),
                    )
                )
            }
        }
    }

    fun uninstall(id: String) {
        post("/api/uninstall", JSONObject().put("id", id))
    }

    // ---- transport ----

    private fun get(path: String): String = request("GET", path, null)

    private fun post(path: String, body: JSONObject): String = request("POST", path, body.toString())

    private fun request(method: String, path: String, body: String?): String {
        val connection = (URL("$root$path").openConnection() as HttpURLConnection).apply {
            requestMethod = method
            connectTimeout = 15_000
            readTimeout = 20_000
            setRequestProperty("Accept", "application/json")
            if (body != null) {
                doOutput = true
                setRequestProperty("Content-Type", "application/json")
            }
        }
        try {
            if (body != null) connection.outputStream.use { it.write(body.toByteArray()) }
            val code = connection.responseCode
            val stream = if (code in 200..299) connection.inputStream else connection.errorStream
            val text = stream?.bufferedReader()?.use(BufferedReader::readText).orEmpty()
            if (code !in 200..299) throw IllegalStateException("HTTP $code ${text.take(160)}")
            return text
        } finally {
            connection.disconnect()
        }
    }
}
