import SwiftUI

/// Settings — backend address, language and local data.
struct SettingsView: View {
    @EnvironmentObject private var store: ClientStore
    @State private var urlDraft = ""
    @State private var showClearConfirm = false

    private var s: Strings { Strings(lang: store.lang) }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("http://localhost:8080", text: $urlDraft)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .keyboardType(.URL)
                        .onSubmit { store.setBackendURL(urlDraft) }
                } header: {
                    Text(s.backendURL)
                }

                Section {
                    Picker(s.language, selection: Binding(
                        get: { store.lang },
                        set: { store.setLang($0) }
                    )) {
                        Text("English").tag("en")
                        Text("中文").tag("zh")
                    }
                    .pickerStyle(.segmented)
                }

                Section {
                    LabeledContent(s.platform, value: "iOS")
                    LabeledContent(s.renderer, value: "webview")
                }

                Section {
                    Button(s.clearData, role: .destructive) { showClearConfirm = true }
                }
            }
            .navigationTitle(s.settings)
            .onAppear { urlDraft = store.backendURL }
            .alert(s.clearData, isPresented: $showClearConfirm) {
                Button(s.clearData, role: .destructive) {
                    store.clearAll()
                    urlDraft = store.backendURL
                }
                Button(s.close, role: .cancel) {}
            } message: {
                Text(s.clearConfirm)
            }
        }
    }
}
