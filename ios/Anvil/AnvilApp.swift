import SwiftUI
import UIKit

/// Anvil on an iPhone or iPad: it recommends the model that suits this device,
/// downloads it, and runs it in the app itself. Nothing you write leaves it.
@main
struct AnvilApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @State private var library = Library()
    @Environment(\.scenePhase) private var phase

    init() {
        Anvil.dressBars()
    }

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

/// The chat, or the models until one is loaded; the sidebar slides in over
/// the chat, as the desktop's sits beside it.
struct RootView: View {
    @Environment(Library.self) private var library
    /// As on a computer: the system's theme, or always dark or light.
    @AppStorage("theme") private var theme = Anvil.Choice.system.rawValue

    var body: some View {
        ZStack(alignment: .leading) {
            NavigationStack {
                if library.chat.model == nil {
                    ModelsView()
                } else {
                    ChatView()
                }
            }
            if library.sidebar && library.chat.model != nil {
                Color.black.opacity(0.45)
                    .ignoresSafeArea()
                    .onTapGesture { library.sidebar = false }
                    .transition(.opacity)
                    .accessibilityLabel("Close the sidebar")
                    .accessibilityAddTraits(.isButton)
                Sidebar()
                    .frame(width: 304)
                    .transition(.move(edge: .leading))
                    .gesture(DragGesture().onEnded { drag in
                        if drag.translation.width < -60 {
                            library.sidebar = false
                        }
                    })
            }
        }
        .animation(.easeOut(duration: 0.22), value: library.sidebar)
        .font(.anvilBody)
        .tint(Anvil.accent)
        .preferredColorScheme(Anvil.Choice(rawValue: theme)?.scheme)
        .task {
            await library.start()
        }
    }
}

/// iOS starts Anvil in the background when a model it was downloading has
/// arrived, so Anvil can check it and put it with the others.
final class AppDelegate: NSObject, UIApplicationDelegate {
    func application(
        _ application: UIApplication,
        handleEventsForBackgroundURLSession identifier: String,
        completionHandler: @escaping () -> Void
    ) {
        Downloader.shared.wake(identifier, done: completionHandler)
    }
}
