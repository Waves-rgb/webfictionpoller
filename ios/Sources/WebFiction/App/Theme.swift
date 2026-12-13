#if canImport(SwiftUI)
import SwiftUI
import WebFictionCore

// MARK: - Weekly Issue Color Palette

public enum AppColorSchemePref: String, CaseIterable, Sendable {
    case auto
    case night
    case day

    public var label: String {
        switch self {
        case .auto: "Auto"
        case .night: "Night"
        case .day: "Day"
        }
    }

    public var colorScheme: ColorScheme? {
        switch self {
        case .auto: nil
        case .night: .dark
        case .day: .light
        }
    }
}

public enum WeeklyIssuePalette {
    public static func ground(_ scheme: ColorScheme) -> Color {
        scheme == .dark ? Color(hex: 0x201E1A) : Color(hex: 0xE7E2D4)
    }

    public static func surface(_ scheme: ColorScheme) -> Color {
        scheme == .dark ? Color(hex: 0x1A1815) : Color(hex: 0xDFD9C9)
    }

    public static func ink(_ scheme: ColorScheme) -> Color {
        scheme == .dark ? Color(hex: 0xEFE8D6) : Color(hex: 0x17150F)
    }

    public static func inkSecondary(_ scheme: ColorScheme) -> Color {
        scheme == .dark ? Color(hex: 0xB3AB97) : Color(hex: 0x55503F)
    }

    public static func rule(_ scheme: ColorScheme) -> Color {
        scheme == .dark ? Color(hex: 0x3A352D) : Color(hex: 0xC6BFA9)
    }

    public static let vermilion = Color(hex: 0xE5484D)
    public static let blue = Color(hex: 0x5B8DEF)
    public static let degraded = Color(hex: 0xC98A2C)
    public static let okGreen = Color(hex: 0x4A9A6B)
}

public extension Color {
    init(hex: UInt32, opacity: Double = 1.0) {
        let r = Double((hex >> 16) & 0xFF) / 255.0
        let g = Double((hex >> 8) & 0xFF) / 255.0
        let b = Double(hex & 0xFF) / 255.0
        self.init(.sRGB, red: r, green: g, blue: b, opacity: opacity)
    }
}

// MARK: - Shared Weekly Issue Components

/// Sharp geometric source-lead square matching the web app.
struct SourceSquare: View {
    let provider: String

    var body: some View {
        Rectangle()
            .fill(Color(hex: ProviderInfo.of(provider).hex))
            .frame(width: 8, height: 8)
            .accessibilityHidden(true)
    }
}

/// Vermilion part-count / chapter-number plate (solid unread, ruled read).
struct PartPlate: View {
    @Environment(\.colorScheme) private var scheme
    let text: String
    let unread: Bool

    var body: some View {
        Text(text)
            .font(.system(size: text.count > 3 ? 11 : 13, weight: .bold, design: .default).monospacedDigit())
            .lineLimit(1)
            .minimumScaleFactor(0.75)
            .foregroundStyle(unread ? Color.white : WeeklyIssuePalette.inkSecondary(scheme))
            .frame(width: 44, height: 32)
            .background(
                RoundedRectangle(cornerRadius: 2)
                    .fill(unread ? WeeklyIssuePalette.vermilion : Color.clear)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 2)
                    .stroke(unread ? Color.clear : WeeklyIssuePalette.rule(scheme), lineWidth: 1)
            )
    }
}

/// The masthead's signature 3pt + 1pt double rule.
struct DoubleRule: View {
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        VStack(spacing: 2) {
            Rectangle().fill(WeeklyIssuePalette.ink(scheme)).frame(height: 3)
            Rectangle().fill(WeeklyIssuePalette.ink(scheme)).frame(height: 1)
        }
        .accessibilityHidden(true)
    }
}

/// Calm amber/vermilion/ink notice band with solid border and square marker.
struct NoticeBanner: View {
    @Environment(\.colorScheme) private var scheme
    enum Tone { case degraded, failure, info }

    let tone: Tone
    let message: String
    var actionTitle: String? = nil
    var action: (() -> Void)? = nil

    private var squareColor: Color {
        switch tone {
        case .degraded: WeeklyIssuePalette.degraded
        case .failure: WeeklyIssuePalette.vermilion
        case .info: WeeklyIssuePalette.blue
        }
    }

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Rectangle()
                .fill(squareColor)
                .frame(width: 9, height: 9)
                .padding(.top, 5)
            VStack(alignment: .leading, spacing: 8) {
                Text(message)
                    .font(.subheadline)
                    .foregroundStyle(WeeklyIssuePalette.ink(scheme))
                if let actionTitle, let action {
                    Button(actionTitle, action: action)
                        .font(.subheadline.weight(.semibold))
                        .padding(.horizontal, 12)
                        .padding(.vertical, 6)
                        .background(WeeklyIssuePalette.surface(scheme))
                        .overlay(
                            RoundedRectangle(cornerRadius: 2)
                                .stroke(WeeklyIssuePalette.rule(scheme), lineWidth: 1)
                        )
                        .foregroundStyle(WeeklyIssuePalette.ink(scheme))
                }
            }
            Spacer(minLength: 0)
        }
        .padding(12)
        .background(WeeklyIssuePalette.surface(scheme))
        .overlay(
            RoundedRectangle(cornerRadius: 2)
                .stroke(squareColor.opacity(0.65), lineWidth: 1)
        )
    }
}
#endif
