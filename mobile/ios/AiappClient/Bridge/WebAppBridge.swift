import Foundation
import UserNotifications
import WebKit

/// Injects `window.__aiapp_bridge` into the app WebView and serves it with **native** capabilities.
///
/// This is the mobile counterpart of `crates/server/web/frontend/src/shared/bridge.ts` and of the Rust
/// `HostApi` trait: same method names, same semantics, so an app page cannot tell which platform
/// shell it is running in.
///
/// JS → native: `window.webkit.messageHandlers.aiapp.postMessage({ id, cmd, args })`
/// native → JS: `window.__aiapp_resolve(id, ok, payload)`
final class WebAppBridge: NSObject, WKScriptMessageHandler {
    static let handlerName = "aiapp"

    private weak var webView: WKWebView?
    private let dataDir: URL

    /// App-scoped data directory (one subdirectory per app id keeps storage isolated).
    init(appID: String) {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        dataDir = base.appendingPathComponent("aiapp/apps/\(appID)", isDirectory: true)
        try? FileManager.default.createDirectory(at: dataDir, withIntermediateDirectories: true)
        super.init()
    }

    func attach(to webView: WKWebView) {
        self.webView = webView
    }

    // MARK: - WKScriptMessageHandler

    func userContentController(
        _ userContentController: WKUserContentController,
        didReceive message: WKScriptMessage
    ) {
        guard let body = message.body as? [String: Any],
              let id = body["id"] as? String,
              let cmd = body["cmd"] as? String else { return }
        let args = body["args"] as? [String: Any] ?? [:]

        switch cmd {
        case "storage_set":
            let key = args["key"] as? String ?? ""
            let base64 = args["value"] as? String ?? ""
            let data = Data(base64Encoded: base64) ?? Data()
            resolve(id, ok: write(data, for: key), payload: NSNull())

        case "storage_get":
            let key = args["key"] as? String ?? ""
            if let data = read(key) {
                resolve(id, ok: true, payload: data.base64EncodedString())
            } else {
                resolve(id, ok: true, payload: NSNull())
            }

        case "storage_delete":
            let key = args["key"] as? String ?? ""
            remove(key)
            resolve(id, ok: true, payload: NSNull())

        case "show_notification":
            let title = args["title"] as? String ?? ""
            let text = args["body"] as? String ?? ""
            showNotification(title: title, body: text)
            resolve(id, ok: true, payload: NSNull())

        case "log":
            let level = args["level"] as? String ?? "info"
            let text = args["message"] as? String ?? ""
            print("[aiapp:\(level)] \(text)")
            resolve(id, ok: true, payload: NSNull())

        case "platform":
            resolve(id, ok: true, payload: "ios")

        default:
            resolve(id, ok: false, payload: "unsupported capability: \(cmd)")
        }
    }

    // MARK: - Storage (file backed, key-path traversal safe)

    private func fileURL(for key: String) -> URL? {
        guard !key.isEmpty else { return nil }
        let parts = key.split(separator: "/")
        guard !parts.contains(where: { $0 == ".." || $0 == "." || $0.contains("\\") }) else {
            return nil
        }
        return parts.reduce(dataDir) { $0.appendingPathComponent(String($1)) }
    }

    @discardableResult
    private func write(_ data: Data, for key: String) -> Bool {
        guard let url = fileURL(for: key) else { return false }
        try? FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        return (try? data.write(to: url)) != nil
    }

    private func read(_ key: String) -> Data? {
        guard let url = fileURL(for: key) else { return nil }
        return try? Data(contentsOf: url)
    }

    private func remove(_ key: String) {
        guard let url = fileURL(for: key) else { return }
        try? FileManager.default.removeItem(at: url)
    }

    // MARK: - Notification

    private func showNotification(title: String, body: String) {
        let center = UNUserNotificationCenter.current()
        center.requestAuthorization(options: [.alert, .sound]) { granted, _ in
            guard granted else { return }
            let content = UNMutableNotificationContent()
            content.title = title
            content.body = body
            let request = UNNotificationRequest(
                identifier: UUID().uuidString,
                content: content,
                trigger: nil
            )
            center.add(request)
        }
    }

    // MARK: - Reply to JS

    private func resolve(_ id: String, ok: Bool, payload: Any) {
        let encoded: String
        if let string = payload as? String {
            encoded = jsonString(string)
        } else if payload is NSNull {
            encoded = "null"
        } else {
            encoded = jsonString(String(describing: payload))
        }
        let js = "window.__aiapp_resolve && window.__aiapp_resolve(\(jsonString(id)), \(ok), \(encoded));"
        DispatchQueue.main.async { [weak self] in
            self?.webView?.evaluateJavaScript(js)
        }
    }

    private func jsonString(_ value: String) -> String {
        let data = (try? JSONEncoder().encode(value)) ?? Data("\"\"".utf8)
        return String(data: data, encoding: .utf8) ?? "\"\""
    }

    // MARK: - Injected contract

    /// Installed at document start so an app page sees the bridge before its own scripts run.
    static let userScriptSource = #"""
    (function () {
      if (window.__aiapp_bridge) return;
      var pending = new Map();
      var seq = 0;

      function bytesToBase64(bytes) {
        var bin = '';
        for (var i = 0; i < bytes.length; i += 1) bin += String.fromCharCode(bytes[i]);
        return btoa(bin);
      }
      function base64ToBytes(b64) {
        var bin = atob(b64);
        var out = new Uint8Array(bin.length);
        for (var i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i);
        return out;
      }

      window.__aiapp_resolve = function (id, ok, payload) {
        var entry = pending.get(id);
        if (!entry) return;
        pending.delete(id);
        ok ? entry.resolve(payload) : entry.reject(new Error(String(payload)));
      };

      function call(cmd, args) {
        return new Promise(function (resolve, reject) {
          var id = String(++seq);
          pending.set(id, { resolve: resolve, reject: reject });
          try {
            window.webkit.messageHandlers.aiapp.postMessage({ id: id, cmd: cmd, args: args || {} });
          } catch (e) {
            pending.delete(id);
            reject(e);
          }
        });
      }

      window.__aiapp_bridge = {
        storage_set: function (key, value) {
          return call('storage_set', { key: key, value: bytesToBase64(Array.from(value || [])) });
        },
        storage_get: function (key) {
          return call('storage_get', { key: key }).then(function (v) {
            return v == null ? null : base64ToBytes(v);
          });
        },
        storage_delete: function (key) { return call('storage_delete', { key: key }); },
        show_notification: function (title, body) {
          return call('show_notification', { title: title, body: body });
        },
        log: function (level, message) {
          call('log', { level: level, message: message }).catch(function () {});
        },
        platform: function () { return call('platform', {}); },
        renderer_mode: function () { return Promise.resolve('webview'); }
      };
    })();
    """#
}
