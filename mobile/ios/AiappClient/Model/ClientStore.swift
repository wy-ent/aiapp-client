import Foundation

/// Native client state: settings, installed apps and the store catalog.
///
/// Mirrors the PC/web Pinia store one-to-one, so both clients behave the same against the same
/// backend. Persistence is local (`UserDefaults`): installed apps survive restarts.
@MainActor
final class ClientStore: ObservableObject {
    @Published var backendURL: String
    @Published var lang: String
    @Published var installed: [InstalledApp]
    @Published var market: [MarketApp] = []
    @Published var loading = false
    @Published var error: String?
    @Published var running: InstalledApp?

    private let defaults = UserDefaults.standard
    private static let installedKey = "aiapp.installed"
    private static let backendKey = "aiapp.backendUrl"
    private static let langKey = "aiapp.lang"

    init() {
        backendURL = defaults.string(forKey: Self.backendKey) ?? "http://localhost:8080"
        lang = defaults.string(forKey: Self.langKey) ?? "zh"
        installed = Self.loadInstalled(from: defaults)
    }

    var api: AiappApi {
        AiappApi(baseURL: URL(string: backendURL) ?? URL(string: "http://localhost:8080")!)
    }

    // MARK: - Settings

    func setBackendURL(_ value: String) {
        backendURL = value.trimmingCharacters(in: .whitespaces)
        defaults.set(backendURL, forKey: Self.backendKey)
        Task { await loadMarket() }
    }

    func setLang(_ value: String) {
        lang = value
        defaults.set(value, forKey: Self.langKey)
    }

    // MARK: - Catalog

    func loadMarket() async {
        loading = true
        error = nil
        do {
            market = try await api.market()
        } catch {
            market = []
            self.error = error.localizedDescription
        }
        loading = false
    }

    // MARK: - Library

    func isInstalled(_ id: String) -> Bool {
        installed.contains { $0.id == id }
    }

    func install(_ app: MarketApp) {
        guard !isInstalled(app.id) else { return }
        installed.append(InstalledApp(app))
        persistInstalled()
    }

    func uninstall(_ id: String) {
        installed.removeAll { $0.id == id }
        persistInstalled()
        // Best effort: also drop it from the server-side "My Apps" when signed in.
        Task { try? await api.uninstall(id) }
    }

    func clearAll() {
        installed = []
        defaults.removeObject(forKey: Self.installedKey)
        defaults.removeObject(forKey: Self.backendKey)
        defaults.removeObject(forKey: Self.langKey)
        backendURL = "http://localhost:8080"
        lang = "zh"
        Task { await loadMarket() }
    }

    // MARK: - Runtime

    func run(_ id: String) {
        guard let app = installed.first(where: { $0.id == id })
            ?? market.first(where: { $0.id == id }).map(InstalledApp.init) else { return }
        running = app
    }

    func close() {
        running = nil
    }

    func renderURL(for id: String) -> URL? {
        api.renderURL(appID: id, lang: lang)
    }

    // MARK: - Persistence

    private func persistInstalled() {
        guard let data = try? JSONEncoder().encode(installed) else { return }
        defaults.set(data, forKey: Self.installedKey)
    }

    private static func loadInstalled(from defaults: UserDefaults) -> [InstalledApp] {
        guard let data = defaults.data(forKey: installedKey),
              let apps = try? JSONDecoder().decode([InstalledApp].self, from: data) else {
            return []
        }
        return apps
    }
}
