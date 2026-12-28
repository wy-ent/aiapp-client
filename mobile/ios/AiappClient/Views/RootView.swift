import SwiftUI

/// Native shell: three tabs backed by the same `aiapp-server` interface as the PC/web client.
struct RootView: View {
    @EnvironmentObject private var store: ClientStore
    @State private var tab = 0

    private var s: Strings { Strings(lang: store.lang) }

    var body: some View {
        TabView(selection: $tab) {
            AppsView()
                .tabItem { Label(s.apps, systemImage: "square.grid.2x2") }
                .tag(0)
            StoreView()
                .tabItem { Label(s.store, systemImage: "bag") }
                .tag(1)
            SettingsView()
                .tabItem { Label(s.settings, systemImage: "gearshape") }
                .tag(2)
        }
        .task {
            if store.market.isEmpty {
                await store.loadMarket()
            }
        }
        .sheet(item: $store.running) { app in
            AppRunnerView(app: app)
                .environmentObject(store)
        }
    }
}
