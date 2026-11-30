import SwiftUI

/// "My Apps" — locally installed apps, run from the shared renderer.
struct AppsView: View {
    @EnvironmentObject private var store: ClientStore

    private var s: Strings { Strings(lang: store.lang) }

    var body: some View {
        NavigationStack {
            Group {
                if store.installed.isEmpty {
                    VStack(spacing: 12) {
                        Image(systemName: "square.grid.2x2")
                            .font(.system(size: 36))
                            .foregroundStyle(.secondary)
                        Text(s.noApps)
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                            .multilineTextAlignment(.center)
                            .padding(.horizontal, 32)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    List {
                        ForEach(store.installed) { app in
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

                                Menu {
                                    Button(s.run) { store.run(app.id) }
                                    Button(s.uninstall, role: .destructive) { store.uninstall(app.id) }
                                } label: {
                                    Image(systemName: "ellipsis.circle")
                                        .font(.title3)
                                }
                            }
                            .padding(.vertical, 4)
                        }
                    }
                    .listStyle(.insetGrouped)
                }
            }
            .navigationTitle(s.apps)
        }
    }
}

struct AppIcon: View {
    let name: String

    var body: some View {
        RoundedRectangle(cornerRadius: 10, style: .continuous)
            .fill(Color.accentColor)
            .frame(width: 40, height: 40)
            .overlay(
                Text(String(name.prefix(1)).uppercased())
                    .font(.headline)
                    .foregroundStyle(.white)
            )
    }
}
