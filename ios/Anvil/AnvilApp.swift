import SwiftUI

/// Anvil on an iPhone or iPad: it recommends the model that suits this device,
/// downloads it, and runs it in the app itself. Nothing you write leaves it.
@main
struct AnvilApp: App {
    @State private var library = Library()
    @Environment(\.scenePhase) private var phase

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(library)
        }
        .onChange(of: phase) { _, phase in
            // iOS lets no app use the GPU in the background: a reply stops there.
            if phase == .background {
                library.chat.stop()
            }
        }
    }
}

struct RootView: View {
    @Environment(Library.self) private var library

    var body: some View {
        NavigationStack {
            if library.chat.model == nil {
                ModelsView()
            } else {
                ChatView()
            }
        }
        .task {
            await library.start()
        }
    }
}
