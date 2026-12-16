import SwiftUI
import UIKit

/// Anvil's look, as on a computer (crates/anvil-gui/src/theme.rs): neutral
/// charcoal or paper white, one accent color (the warm orange of hot metal)
/// for what you act on, Inter for text and JetBrains Mono for code. The
/// colors are the desktop's roles, each with its dark and light value.
enum Anvil {
    /// The main area.
    static let bg = color(dark: 0x171717, light: 0xFFFFFF)
    /// The sidebar and the status bar: a step darker.
    static let sidebar = color(dark: 0x111111, light: 0xF6F6F5)
    /// Cards, the composer.
    static let surface = color(dark: 0x1E1E1E, light: 0xFBFBFA)
    /// Your messages, selected rows, chips.
    static let raised = color(dark: 0x272727, light: 0xF0F0EE)
    static let hover = color(dark: 0x2B2B2B, light: 0xEBEBE9)
    static let border = color(dark: 0x2C2C2C, light: 0xE6E6E3)
    static let borderStrong = color(dark: 0x3B3B3B, light: 0xD3D3CF)
    /// Behind code: a tool's output, the diff.
    static let code = color(dark: 0x101010, light: 0xF7F7F5)
    static let text = color(dark: 0xECECEC, light: 0x1B1B1B)
    /// Secondary text.
    static let text2 = color(dark: 0xA6A6A6, light: 0x555555)
    /// Hints, line numbers, times.
    static let text3 = color(dark: 0x7D7D7D, light: 0x767676)
    /// The accent as text or an outline.
    static let accent = color(dark: 0xE87A2E, light: 0xC9590F)
    /// The accent behind white text: dark enough to read it.
    static let accentFill = color(dark: 0xD96A1E, light: 0xCC5D12)
    /// A tint of the accent, behind what needs you.
    static let accentSoft = color(dark: 0xE87A2E, light: 0xE87A2E, alpha: (26, 22))
    static let good = color(dark: 0x5CC97B, light: 0x1E8A43)
    static let bad = color(dark: 0xF26D6D, light: 0xC62F2F)
    static let warn = color(dark: 0xF2C94C, light: 0xA07000)
    static let info = color(dark: 0x5AA4F5, light: 0x2F74D0)
    /// Behind removed and added lines.
    static let removed = color(dark: 0xF26D6D, light: 0xE04040, alpha: (34, 30))
    static let added = color(dark: 0x5CC97B, light: 0x30A050, alpha: (34, 32))

    /// Radius of buttons, cards and fields.
    static let radius: CGFloat = 8

    private static func color(dark: UInt32, light: UInt32, alpha: (Int, Int) = (255, 255)) -> Color {
        Color(uiColor: uiColor(dark: dark, light: light, alpha: alpha))
    }

    static func uiColor(dark: UInt32, light: UInt32, alpha: (Int, Int) = (255, 255)) -> UIColor {
        UIColor { traits in
            let isDark = traits.userInterfaceStyle != .light
            let hex = isDark ? dark : light
            return UIColor(
                red: CGFloat((hex >> 16) & 0xFF) / 255,
                green: CGFloat((hex >> 8) & 0xFF) / 255,
                blue: CGFloat(hex & 0xFF) / 255,
                alpha: CGFloat(isDark ? alpha.0 : alpha.1) / 255
            )
        }
    }

    /// Which theme, as on a computer: the system's, or always dark or light.
    enum Choice: String, CaseIterable, Identifiable {
        case system, dark, light

        var id: Self { self }

        var name: String {
            switch self {
            case .system: "System"
            case .dark: "Dark"
            case .light: "Light"
            }
        }

        var scheme: ColorScheme? {
            switch self {
            case .system: nil
            case .dark: .dark
            case .light: .light
            }
        }
    }

    /// The bars at the top, in Anvil's colors and fonts. Once, at launch.
    static func dressBars() {
        let bar = UINavigationBarAppearance()
        bar.configureWithOpaqueBackground()
        bar.backgroundColor = uiColor(dark: 0x171717, light: 0xFFFFFF)
        bar.shadowColor = uiColor(dark: 0x2C2C2C, light: 0xE6E6E3)
        let text = uiColor(dark: 0xECECEC, light: 0x1B1B1B)
        if let title = UIFont(name: "Inter-SemiBold", size: 16) {
            bar.titleTextAttributes = [.font: title, .foregroundColor: text]
        }
        if let large = UIFont(name: "Inter-SemiBold", size: 30) {
            bar.largeTitleTextAttributes = [.font: large, .foregroundColor: text]
        }
        if let button = UIFont(name: "Inter-Regular", size: 16) {
            bar.buttonAppearance.normal.titleTextAttributes = [.font: button]
        }
        UINavigationBar.appearance().standardAppearance = bar
        UINavigationBar.appearance().scrollEdgeAppearance = bar
        UINavigationBar.appearance().compactAppearance = bar
        let segments = UISegmentedControl.appearance()
        segments.selectedSegmentTintColor = uiColor(dark: 0x3B3B3B, light: 0xFFFFFF)
        segments.backgroundColor = uiColor(dark: 0x272727, light: 0xF0F0EE)
        if let font = UIFont(name: "Inter-Regular", size: 14) {
            segments.setTitleTextAttributes([.font: font, .foregroundColor: text], for: .normal)
        }
    }
}

extension Font {
    /// Inter, Anvil's text. Grows with the size you chose for text in iOS.
    static func inter(_ size: CGFloat, semibold: Bool = false) -> Font {
        .custom(semibold ? "Inter-SemiBold" : "Inter-Regular", size: size, relativeTo: .body)
    }

    /// JetBrains Mono, Anvil's code.
    static func mono(_ size: CGFloat) -> Font {
        .custom("JetBrainsMono-Regular", size: size, relativeTo: .body)
    }

    /// Body text: the desktop's 14, a little larger on a phone.
    static let anvilBody = inter(16)
    static let anvilSmall = inter(13)
    static let anvilHeading = inter(20, semibold: true)
}

/// Anvil's mark: an anvil on the accent color, as in the desktop's sidebar.
struct BrandMark: View {
    var size: CGFloat = 26

    var body: some View {
        RoundedRectangle(cornerRadius: size * 0.28, style: .continuous)
            .fill(Anvil.accentFill)
            .overlay { AnvilShape().fill(.white) }
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }
}

/// The anvil itself, from 0 to 1 (crates/anvil-gui/src/widgets.rs: ANVIL).
struct AnvilShape: Shape {
    private static let parts: [[(CGFloat, CGFloat)]] = [
        [(0.14, 0.32), (0.84, 0.32), (0.84, 0.4), (0.62, 0.52), (0.36, 0.52)],
        [(0.42, 0.5), (0.58, 0.5), (0.58, 0.64), (0.42, 0.64)],
        [(0.37, 0.62), (0.63, 0.62), (0.74, 0.74), (0.26, 0.74)],
    ]

    func path(in rect: CGRect) -> Path {
        var path = Path()
        for part in Self.parts {
            let points = part.map { CGPoint(x: rect.minX + $0.0 * rect.width, y: rect.minY + $0.1 * rect.height) }
            path.addLines(points)
            path.closeSubpath()
        }
        return path
    }
}

/// The desktop's primary button: white on the accent.
struct PrimaryButton: ButtonStyle {
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.inter(15, semibold: true))
            .foregroundStyle(enabled ? Color.white : Anvil.text3)
            .padding(.horizontal, 14)
            .padding(.vertical, 9)
            .background(
                enabled ? Anvil.accentFill.opacity(configuration.isPressed ? 0.8 : 1) : Anvil.raised,
                in: RoundedRectangle(cornerRadius: Anvil.radius)
            )
    }
}

/// The desktop's ordinary button: raised, with an outline.
struct SecondaryButton: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.inter(15))
            .foregroundStyle(Anvil.text)
            .padding(.horizontal, 14)
            .padding(.vertical, 9)
            .background(
                configuration.isPressed ? Anvil.hover : Anvil.raised,
                in: RoundedRectangle(cornerRadius: Anvil.radius)
            )
            .overlay(RoundedRectangle(cornerRadius: Anvil.radius).stroke(Anvil.borderStrong))
    }
}

/// A suggestion under the welcome text: a round-ended chip.
struct ChipButton: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.inter(14))
            .foregroundStyle(Anvil.text2)
            .padding(.horizontal, 12)
            .padding(.vertical, 7)
            .background(configuration.isPressed ? Anvil.hover : Anvil.surface, in: Capsule())
            .overlay(Capsule().stroke(Anvil.borderStrong))
    }
}

/// An icon button of the composer and the bars: the icon alone, muted.
struct IconButton: ButtonStyle {
    var active = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .labelStyle(.iconOnly)
            .font(.system(size: 17))
            .foregroundStyle(active ? Anvil.accent : Anvil.text2)
            .frame(width: 34, height: 34)
            .background(configuration.isPressed ? Anvil.hover : .clear, in: RoundedRectangle(cornerRadius: Anvil.radius))
            .contentShape(Rectangle())
    }
}

extension View {
    /// A card: the surface, an outline, round corners.
    func card(padding: CGFloat = 12, radius: CGFloat = 10) -> some View {
        self.padding(padding)
            .background(Anvil.surface, in: RoundedRectangle(cornerRadius: radius))
            .overlay(RoundedRectangle(cornerRadius: radius).stroke(Anvil.border))
    }

    /// A form or list in Anvil's colors and type; its rows take
    /// `.listRowBackground(Anvil.surface)`.
    func anvilForm() -> some View {
        self.scrollContentBackground(.hidden)
            .background(Anvil.bg)
            .font(.inter(16))
            .tint(Anvil.accent)
    }

    /// A screen in Anvil's colors: its background, under lists and forms too.
    func anvilScreen() -> some View {
        self.scrollContentBackground(.hidden)
            .background(Anvil.bg)
            .foregroundStyle(Anvil.text)
    }
}

/// The desktop's small capital headings: "PROJECT", "CHATS".
struct SectionLabel: View {
    let text: String

    var body: some View {
        Text(text.uppercased())
            .font(.inter(12, semibold: true))
            .tracking(0.8)
            .foregroundStyle(Anvil.text3)
    }
}

/// The desktop's segmented control: the choice raised on a sunken track.
struct Segmented<Choice: Hashable>: View {
    @Binding var selection: Choice
    let choices: [(Choice, String)]

    var body: some View {
        HStack(spacing: 2) {
            ForEach(choices.indices, id: \.self) { index in
                let (choice, name) = choices[index]
                let chosen = choice == selection
                Button(name) { selection = choice }
                    .font(.inter(14))
                    .foregroundStyle(chosen ? Anvil.text : Anvil.text2)
                    .padding(.horizontal, 11)
                    .padding(.vertical, 5)
                    .background(chosen ? Anvil.hover : .clear, in: RoundedRectangle(cornerRadius: 6))
                    .accessibilityAddTraits(chosen ? .isSelected : [])
            }
        }
        .padding(2)
        .background(Anvil.raised, in: RoundedRectangle(cornerRadius: Anvil.radius))
    }
}

/// A status as the desktop's chat list shows it: a colored dot and words.
struct StatusPill: View {
    let text: String
    let color: Color

    var body: some View {
        HStack(spacing: 5) {
            Circle().fill(color).frame(width: 7, height: 7)
            Text(text).font(.inter(13)).foregroundStyle(color)
        }
        .padding(.horizontal, 9)
        .padding(.vertical, 4)
        .background(color.opacity(0.14), in: Capsule())
    }
}
