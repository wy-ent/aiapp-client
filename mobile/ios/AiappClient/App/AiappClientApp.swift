import SwiftUI

@main
struct AiappClientApp: App {
    @StateObject private var store = ClientStore()

    var body: some Scene {
        WindowGroup {
            RootView()
                .environmentObject(store)
        }
    }
}
