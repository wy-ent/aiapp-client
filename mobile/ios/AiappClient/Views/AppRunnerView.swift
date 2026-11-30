import SwiftUI
import WebKit

/// Full-screen runtime for one app.
///
/// The app itself is rendered by the shared web renderer served by `aiapp-server`
/// (`?app=<id>`), while `WebAppBridge` gives the page **native** storage / notifications /
/// logging. Running a locally built `.aiapp` package instead goes through
/// `AiappHostBridge` (C-ABI → Rust runtime); both paths expose the same `HostApi` contract.
struct AppRunnerView: View {
    let app: InstalledApp
    @EnvironmentObject private var store: ClientStore
    @Environment(\.dismiss) private var dismiss

    private var s: Strings { Strings(lang: store.lang) }

    var body: some View {
        NavigationStack {
            Group {
                if let url = store.renderURL(for: app.id) {
                    AppWebView(url: url, appID: app.id)
                } else {
                    Text(s.invalidURL).foregroundStyle(.secondary)
                }
            }
            .navigationTitle(app.name)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(s.close) {
                        store.close()
                        dismiss()
                    }
                }
            }
        }
    }
}

/// WKWebView with the native bridge injected at document start.
struct AppWebView: UIViewRepresentable {
    let url: URL
    let appID: String

    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    func makeUIView(context: Context) -> WKWebView {
        let configuration = WKWebViewConfiguration()
        configuration.allowsInlineMediaPlayback = true

        let bridge = WebAppBridge(appID: appID)
        context.coordinator.bridge = bridge

        let controller = WKUserContentController()
        controller.add(bridge, name: WebAppBridge.handlerName)
        controller.addUserScript(
            WKUserScript(
                source: WebAppBridge.userScriptSource,
                injectionTime: .atDocumentStart,
                forMainFrameOnly: true
            )
        )
        configuration.userContentController = controller

        let webView = WKWebView(frame: .zero, configuration: configuration)
        bridge.attach(to: webView)
        webView.load(URLRequest(url: url))
        return webView
    }

    func updateUIView(_ uiView: WKWebView, context: Context) {}

    final class Coordinator {
        /// Strong reference: `WKUserContentController` alone should not own the bridge lifetime.
        var bridge: WebAppBridge?
    }
}
