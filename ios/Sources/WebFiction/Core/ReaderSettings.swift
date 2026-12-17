#if canImport(SwiftUI)
import Foundation
import SwiftUI

enum FontChoice: String, CaseIterable, Sendable {
    case system, serif, mono, rounded

    var displayName: String {
        switch self {
        case .system: "Sans"
        case .serif: "Serif"
        case .mono: "Mono"
        case .rounded: "Rounded"
        }
    }

    var cssStack: String {
        switch self {
        case .system: "-apple-system, 'Helvetica Neue', sans-serif"
        case .serif: "Georgia, 'Times New Roman', serif"
        case .mono: "'SF Mono', Menlo, monospace"
        case .rounded: "'SF Pro Rounded', -apple-system, sans-serif"
        }
    }
}

enum ReaderTheme: String, CaseIterable, Sendable {
    case night, day, sepia, oled

    var displayName: String {
        switch self {
        case .night: "Night"
        case .day: "Day"
        case .sepia: "Sepia"
        case .oled: "OLED"
        }
    }

    var icon: String {
        switch self {
        case .night: "moon"
        case .day: "sun.max"
        case .sepia: "book"
        case .oled: "circle.fill"
        }
    }

    var bg: String {
        switch self {
        case .night: "#201e1a"
        case .day: "#e7e2d4"
        case .sepia: "#f4ecd8"
        case .oled: "#000000"
        }
    }

    var fg: String {
        switch self {
        case .night: "#efe8d6"
        case .day: "#17150f"
        case .sepia: "#3c2e21"
        case .oled: "#e8e3d5"
        }
    }

    var muted: String {
        switch self {
        case .night: "#b3ab97"
        case .day: "#55503f"
        case .sepia: "#75604b"
        case .oled: "#9a9588"
        }
    }

    var border: String {
        switch self {
        case .night: "#3a352d"
        case .day: "#c6bfa9"
        case .sepia: "#d4c4a8"
        case .oled: "#262626"
        }
    }

    var codeBg: String {
        switch self {
        case .night: "#1a1815"
        case .day: "#dfd9c9"
        case .sepia: "#ebe0c8"
        case .oled: "#121212"
        }
    }

    var link: String {
        switch self {
        case .night, .oled: "#5b8def"
        case .day: "#1e4fa3"
        case .sepia: "#8b5a2b"
        }
    }

    var highlight: String {
        switch self {
        case .night, .oled: "rgba(229, 72, 77, 0.28)"
        case .day: "rgba(229, 72, 77, 0.20)"
        case .sepia: "rgba(180, 120, 40, 0.25)"
        }
    }

    var swiftBG: Color {
        switch self {
        case .night: Color(hex: 0x201E1A)
        case .day: Color(hex: 0xE7E2D4)
        case .sepia: Color(hex: 0xF4ECD8)
        case .oled: .black
        }
    }

    var swiftFG: Color {
        switch self {
        case .night: Color(hex: 0xEFE8D6)
        case .day: Color(hex: 0x17150F)
        case .sepia: Color(hex: 0x3C2E21)
        case .oled: Color(hex: 0xE8E3D5)
        }
    }

    var swiftSecondary: Color {
        switch self {
        case .night: Color(hex: 0xB3AB97)
        case .day: Color(hex: 0x55503F)
        case .sepia: Color(hex: 0x75604B)
        case .oled: Color(hex: 0x9A9588)
        }
    }

    var swiftBarBG: Color {
        switch self {
        case .night: Color(hex: 0x1A1815).opacity(0.95)
        case .day: Color(hex: 0xDFD9C9).opacity(0.95)
        case .sepia: Color(hex: 0xEBE0C8).opacity(0.95)
        case .oled: Color(hex: 0x121212).opacity(0.95)
        }
    }

    var swiftAccent: Color {
        switch self {
        case .night, .oled: Color(hex: 0x5B8DEF)
        case .day: Color(hex: 0x1E4FA3)
        case .sepia: Color(hex: 0x8B5A2B)
        }
    }

    var colorScheme: ColorScheme {
        switch self {
        case .night, .oled: .dark
        case .day, .sepia: .light
        }
    }
}

enum ComicReadingMode: String, CaseIterable, Sendable {
    case vertical
    case pagedLTR
    case pagedRTL

    var label: String {
        switch self {
        case .vertical: "Vertical"
        case .pagedLTR: "Paged (LTR)"
        case .pagedRTL: "Manga (RTL)"
        }
    }
}

/// Prose & Comic display preferences persisted in UserDefaults.
@MainActor
@Observable
final class ReaderSettings {
    var fontSize: Double {
        didSet { UserDefaults.standard.set(fontSize, forKey: "reader_font_size") }
    }
    var lineHeight: Double {
        didSet { UserDefaults.standard.set(lineHeight, forKey: "reader_line_height") }
    }
    var fontChoice: FontChoice {
        didSet { UserDefaults.standard.set(fontChoice.rawValue, forKey: "reader_font") }
    }
    var theme: ReaderTheme {
        didSet { UserDefaults.standard.set(theme.rawValue, forKey: "reader_theme") }
    }
    var margin: Double {
        didSet { UserDefaults.standard.set(margin, forKey: "reader_margin") }
    }
    var comicMode: ComicReadingMode {
        didSet { UserDefaults.standard.set(comicMode.rawValue, forKey: "comic_mode") }
    }

    init() {
        let d = UserDefaults.standard
        self.fontSize = d.object(forKey: "reader_font_size") as? Double ?? 18
        self.lineHeight = d.object(forKey: "reader_line_height") as? Double ?? 1.65
        self.fontChoice = FontChoice(rawValue: d.string(forKey: "reader_font") ?? "system") ?? .system
        self.theme = ReaderTheme(rawValue: d.string(forKey: "reader_theme") ?? "night") ?? .night
        self.margin = d.object(forKey: "reader_margin") as? Double ?? 18
        self.comicMode = ComicReadingMode(rawValue: d.string(forKey: "comic_mode") ?? "vertical") ?? .vertical
    }

    func css() -> String {
        let t = theme
        return """
        * { box-sizing: border-box; }
        body {
            font-family: \(fontChoice.cssStack) !important;
            font-size: \(Int(fontSize))px !important;
            line-height: \(String(format: "%.2f", lineHeight)) !important;
            color: \(t.fg);
            background: \(t.bg);
            padding: 18px \(Int(margin))px 88px;
            max-width: 44rem;
            margin: 0 auto;
            -webkit-text-size-adjust: 100%;
            word-wrap: break-word;
            text-align: left;
        }
        p, div, span, li, td, th {
            font-size: \(Int(fontSize))px !important;
            font-family: \(fontChoice.cssStack) !important;
        }
        h1, h2, h3, h4 { line-height: 1.3; margin: 1.1em 0 0.5em; }
        p { margin: 0 0 1.05em; }
        img { display: block; max-width: 100%; height: auto; margin: 1.2em auto; border-radius: 2px; }
        a { color: \(t.link); }
        blockquote {
            border-left: 2px solid \(t.border);
            padding-left: 12px;
            color: \(t.muted);
            margin: 0.9em 0;
        }
        hr { border: none; border-top: 1px solid \(t.border); width: 28%; margin: 1.8em auto; }
        table { border-collapse: collapse; width: 100%; margin: 1em 0; }
        td, th { border: 1px solid \(t.border); padding: 6px 10px; }
        pre, code {
            font-family: 'SF Mono', Menlo, monospace;
            background: \(t.codeBg);
            padding: 2px 5px;
            border-radius: 2px;
        }
        pre { padding: 12px; overflow-x: auto; border: 1px solid \(t.border); }
        .tts-highlight { background: \(t.highlight); border-radius: 2px; }
        """
    }
}
#endif
