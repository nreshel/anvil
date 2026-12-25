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
            // iOS lets no app use the GPU in the background: an answer pauses
            // there, and goes on when you're back.
            switch phase {
            case .background:
                library.voice.stop()
                library.chat.pause()
                library.chat.documents.pause()
            case .active:
                library.chat.resume()
                library.chat.documents.resume()
                library.computer.resume()
            default: break
            }
        }
    }
}

/// The chat, or the models until one is loaded. The sidebar is beside the
/// chat, as on the desktop: opening it pushes the chat aside, and it follows
/// your finger, from the left edge to open and back to close.
struct RootView: View {
    @Environment(Library.self) private var library
    /// As on a computer: the system's theme, or always dark or light.
    @AppStorage("theme") private var theme = Anvil.Choice.system.rawValue
    /// How far your finger has moved the sidebar from where it was, while it
    /// does; nil when it isn't.
    @State private var dragged: CGFloat?
    /// Whether the drag going on moves the sidebar: decided once, as it starts.
    @State private var moving: Bool?

    /// Whether there's a sidebar: the list of models has none, and your
    /// computer's chats are in their own list.
    private var sidebar: Bool {
        library.chat.model != nil && !library.computer.open
    }

    var body: some View {
        GeometryReader { screen in
            let width = Self.sidebarWidth(for: screen.size.width)
            let shown = Self.shown(there: sidebar, open: library.sidebar, dragged: dragged, width: width)
            ZStack(alignment: .topLeading) {
                if sidebar {
                    Sidebar()
                        .frame(width: width, height: screen.size.height, alignment: .topLeading)
                        .offset(x: shown - width)
                        .accessibilityHidden(shown == 0)
                }
                main
                    .frame(width: screen.size.width, height: screen.size.height)
                    .overlay {
                        // The chat dims as the sidebar comes; a tap on it, or
                        // a swipe to the left, closes it.
                        Color.black
                            .opacity(0.4 * shown / width)
                            .ignoresSafeArea()
                            .allowsHitTesting(sidebar && library.sidebar)
                            .onTapGesture { library.sidebar = false }
                            .gesture(swipe(width: width))
                            .accessibilityLabel("Close the sidebar")
                            .accessibilityAddTraits(.isButton)
                            .accessibilityHidden(!(sidebar && library.sidebar))
                    }
                    .offset(x: shown)
                if sidebar && !library.sidebar {
                    // The left edge, under the bar at the top: a swipe from
                    // here opens the sidebar. Only here, so the chat scrolls
                    // and its buttons work as ever.
                    Color.clear
                        .contentShape(Rectangle())
                        .frame(width: Self.edge)
                        .frame(maxHeight: .infinity)
                        .padding(.top, Self.bar)
                        .gesture(swipe(width: width))
                        .accessibilityHidden(true)
                }
            }
        }
        .animation(.interactiveSpring(response: 0.3, dampingFraction: 0.88), value: library.sidebar)
        .sensoryFeedback(.selection, trigger: library.sidebar)
        // It doesn't come back open, or half open, with the next chat.
        .onChange(of: sidebar) { _, there in
            if !there {
                library.sidebar = false
                dragged = nil
                moving = nil
            }
        }
        .font(.anvilBody)
        .tint(Anvil.accent)
        .preferredColorScheme(Anvil.Choice(rawValue: theme)?.scheme)
        .task {
            await library.start()
        }
        // A pairing QR code scanned with the Camera app opens Anvil with it.
        .onOpenURL { url in
            if url.scheme == "anvil" && url.host == "pair" {
                library.computer.pairing = url.absoluteString
            }
        }
        .sheet(isPresented: pairing) {
            PairView(link: library.computer.pairing ?? "")
                .environment(library)
        }
    }

    private var pairing: Binding<Bool> {
        Binding(
            get: { library.computer.pairing != nil },
            set: { shown in
                if !shown {
                    library.computer.pairing = nil
                }
            }
        )
    }

    @ViewBuilder
    private var main: some View {
        NavigationStack {
            if library.computer.open {
                ComputerView()
            } else if library.chat.model != nil {
                ChatView()
            } else if let name = library.reopening {
                Reopening(name: name)
            } else {
                ModelsView()
            }
        }
    }

    /// A swipe from the left edge opens the sidebar; once it's open, a swipe
    /// to the left closes it. It follows your finger, and lands open or
    /// closed by where it would come to rest.
    private func swipe(width: CGFloat) -> some Gesture {
        DragGesture(minimumDistance: 10, coordinateSpace: .global)
            .onChanged { drag in
                let across = drag.translation.width
                if moving == nil {
                    let sideways = abs(across) > abs(drag.translation.height) * 1.2
                    moving = sideways && (library.sidebar ? across < 0 : across > 0)
                    if moving == true {
                        // The keyboard goes, as the chat moves aside.
                        UIApplication.shared.sendAction(
                            #selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil
                        )
                    }
                }
                if moving == true {
                    dragged = across
                }
            }
            .onEnded { drag in
                defer { moving = nil }
                guard moving == true else {
                    return
                }
                let start: CGFloat = library.sidebar ? width : 0
                let rest = start + drag.predictedEndTranslation.width
                withAnimation(.interactiveSpring(response: 0.3, dampingFraction: 0.88)) {
                    dragged = nil
                    library.sidebar = rest > width / 2
                }
            }
    }

    /// How close to the left edge a swipe has to start to open the sidebar.
    static let edge: CGFloat = 24

    /// The bar at the top, whose buttons the edge leaves alone.
    static let bar: CGFloat = 52

    /// As wide as the desktop's, less on a narrow phone: the chat still shows
    /// beside it.
    static func sidebarWidth(for screen: CGFloat) -> CGFloat {
        min(320, (screen * 0.82).rounded())
    }

    /// How much of the sidebar shows: all of it open, none closed, and in
    /// between while your finger moves it. Nothing makes room for one that
    /// isn't there.
    static func shown(there: Bool, open: Bool, dragged: CGFloat?, width: CGFloat) -> CGFloat {
        guard there else {
            return 0
        }
        let start: CGFloat = open ? width : 0
        return min(max(start + (dragged ?? 0), 0), width)
    }
}

/// At launch, while the model you used last loads again.
struct Reopening: View {
    let name: String

    var body: some View {
        VStack(spacing: 16) {
            BrandMark(size: 52)
            ProgressView()
            Text("Opening \(name)…")
                .font(.inter(15))
                .foregroundStyle(Anvil.text2)
                .multilineTextAlignment(.center)
        }
        .padding(32)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Anvil.bg.ignoresSafeArea())
        .toolbar(.hidden, for: .navigationBar)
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
