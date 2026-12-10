// The SwiftUI face of the generated tokens: a colour token as a Color that follows the system
// appearance, a type style as a Font that scales with Dynamic Type, and a glyph forced to its
// text presentation. Apple platforms only; on Linux this file compiles to nothing and the
// generated Tokens.swift stands alone.

#if canImport(SwiftUI)
import SwiftUI

#if canImport(UIKit)
import UIKit
#elseif canImport(AppKit)
import AppKit
#endif

extension OrreryRGBA {
    var components: (red: Double, green: Double, blue: Double, alpha: Double) {
        (Double(red) / 255, Double(green) / 255, Double(blue) / 255, Double(alpha) / 255)
    }
}

extension OrreryColorToken {
    /// The token as a colour that resolves per appearance: light, or dark when the system is dark.
    public var color: Color {
        let light = self.light.components
        let dark = self.dark.components
        #if canImport(UIKit)
        return Color(
            uiColor: UIColor { traits in
                let c = traits.userInterfaceStyle == .dark ? dark : light
                return UIColor(red: c.red, green: c.green, blue: c.blue, alpha: c.alpha)
            })
        #elseif canImport(AppKit)
        return Color(
            nsColor: NSColor(name: nil) { appearance in
                let isDark = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
                let c = isDark ? dark : light
                return NSColor(srgbRed: c.red, green: c.green, blue: c.blue, alpha: c.alpha)
            })
        #else
        return Color(red: light.red, green: light.green, blue: light.blue, opacity: light.alpha)
        #endif
    }
}

extension Color {
    /// `Color.orrery(.statusFailed)`: the only way a screen names a colour.
    public static func orrery(_ token: OrreryColorToken) -> Color { token.color }
}

extension OrreryDynamicTypeStyle {
    public var textStyle: Font.TextStyle {
        switch self {
        case .largeTitle: .largeTitle
        case .title: .title
        case .title2: .title2
        case .title3: .title3
        case .headline: .headline
        case .subheadline: .subheadline
        case .body: .body
        case .callout: .callout
        case .footnote: .footnote
        case .caption: .caption
        case .caption2: .caption2
        }
    }
}

extension OrreryTextStyle {
    /// The style in the system face at its Dynamic Type size. Scales with the reader's setting.
    public var font: Font {
        let weight: Font.Weight =
            switch self.weight {
            case ..<350: .light
            case ..<450: .regular
            case ..<550: .medium
            case ..<650: .semibold
            default: .bold
            }
        let design: Font.Design = family == .mono ? .monospaced : .default
        return .system(dynamicType.textStyle, design: design, weight: weight)
    }
}

extension View {
    /// Sets a type style: `.orreryText(.caption)`.
    public func orreryText(_ style: OrreryTextStyle) -> some View {
        font(style.font)
    }
}

/// A glyph from the semantics, forced to text presentation so no platform draws it as an emoji
/// (U+23F8, the held glyph, has an emoji form). Glyphs are decoration next to their word, so
/// screen readers skip them.
public func orreryGlyph(_ glyph: String) -> String {
    glyph + "\u{FE0E}"
}
#endif
