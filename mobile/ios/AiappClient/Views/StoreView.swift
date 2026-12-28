import SwiftUI
import UIKit

/// "Store" — the marketplace catalog served by `GET /api/market`.
struct StoreView: View {
    @EnvironmentObject private var store: ClientStore
    @State private var query = ""

    private var s: Strings { Strings(lang: store.lang) }

    private var results: [MarketApp] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        guard !q.isEmpty else { return store.market }
        return store.market.filter {
            $0.name.lowercased().contains(q) || $0.description.lowercased().contains(q)
        }
    }

    var body: some View {
        NavigationStack {
            Group {
                if store.loading && store.market.isEmpty {
                    ProgressView(s.loading).frame(maxWidth: .infinity, maxHeight: .infinity)
                } else if let error = store.error, store.market.isEmpty {
                    VStack(spacing: 12) {
                        Text(s.storeFailed).font(.headline)
                        Text(error).font(.caption).foregroundStyle(.secondary)
                            .multilineTextAlignment(.center)
                            .textSelection(.enabled)
                        Button(s.retry) { Task { await store.loadMarket() } }
                            .buttonStyle(.borderedProminent)
                        Button {
                            UIPasteboard.general.string = error
                        } label: {
                            Label(s.copy, systemImage: "doc.on.doc")
                        }
                        .buttonStyle(.bordered)
                    }
                    .padding(32)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    List(results) { app in
                        HStack(spacing: 12) {
                            AppIcon(name: app.name)

                            VStack(alignment: .leading, spacing: 4) {
                                Text(app.name).font(.headline)
                                if !app.description.isEmpty {
                                    Text(app.description)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                        .lineLimit(2)
                                }
                            }

                            Spacer()

                            if store.isInstalled(app.id) {
                                Button(s.open) { store.run(app.id) }
                                    .buttonStyle(.bordered)
                                    .controlSize(.small)
                            } else {
                                Button(s.install) { store.install(app) }
                                    .buttonStyle(.borderedProminent)
                                    .controlSize(.small)
                            }
                        }
                        .padding(.vertical, 4)
                    }
                    .listStyle(.plain)
                    .searchable(text: $query, prompt: s.searchHint)
                    .refreshable { await store.loadMarket() }
                }
            }
            .navigationTitle(s.store)
        }
    }
}
