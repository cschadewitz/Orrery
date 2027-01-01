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
    #if canImport(UIKit) && !os(watchOS)
    /// The token as a UIKit colour that resolves per appearance, for the system bars.
    public var uiColor: UIColor {
        let light = self.light.components
        let dark = self.dark.components
        return UIColor { traits in
            let c = traits.userInterfaceStyle == .dark ? dark : light
            return UIColor(red: c.red, green: c.green, blue: c.blue, alpha: c.alpha)
        }
    }
    #endif

    /// The token as a colour that resolves per appearance: light, or dark when the system is dark.
    public var color: Color {
        #if os(watchOS)
        // watchOS has one appearance, on black: the dark theme's value.
        let dark = self.dark.components
        return Color(red: dark.red, green: dark.green, blue: dark.blue, opacity: dark.alpha)
        #elseif canImport(UIKit)
        return Color(uiColor: uiColor)
        #elseif canImport(AppKit)
        let light = self.light.components
        let dark = self.dark.components
        return Color(
            nsColor: NSColor(name: nil) { appearance in
                let isDark = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
                let c = isDark ? dark : light
                return NSColor(srgbRed: c.red, green: c.green, blue: c.blue, alpha: c.alpha)
            })
        #else
        let light = self.light.components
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

extension OrreryDynamicTypeStyle {
    /// The style's point size at the default text size (Large), Apple's published values. Only
    /// a starting point for `ScaledMetric`, which scales it with the reader's setting.
    public var defaultPointSize: Double {
        switch self {
        case .largeTitle: 34
        case .title: 28
        case .title2: 22
        case .title3: 20
        case .headline: 17
        case .subheadline: 15
        case .body: 17
        case .callout: 16
        case .footnote: 13
        case .caption: 12
        case .caption2: 11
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

/// A glyph from the semantics, drawn as decoration beside its word: set in the word's type
/// style, scaled with Dynamic Type, coloured by a token and hidden from VoiceOver. It is drawn,
/// not laid out as text, so it is no text element of its own: the word beside it carries the
/// meaning, and a glyph's ink cannot be clipped by a line box sized for another font.
public struct OrreryGlyph: View {
    let glyph: String
    let style: OrreryTextStyle
    let color: OrreryColorToken
    @ScaledMetric private var side: Double

    public init(_ glyph: String, style: OrreryTextStyle, color: OrreryColorToken) {
        self.glyph = glyph
        self.style = style
        self.color = color
        _side = ScaledMetric(
            wrappedValue: style.dynamicType.defaultPointSize * 1.25, relativeTo: style.dynamicType.textStyle)
    }

    public var body: some View {
        Canvas { context, size in
            let text = Text(orreryGlyph(glyph)).font(style.font).foregroundStyle(color.color)
            context.draw(text, at: CGPoint(x: size.width / 2, y: size.height / 2), anchor: .center)
        }
        .frame(width: side, height: side)
        .accessibilityHidden(true)
    }
}

/// A glyph from the semantics, forced to text presentation so no platform draws it as an emoji
/// (U+23F8, the held glyph, has an emoji form). Glyphs are decoration next to their word, so
/// screen readers skip them.
public func orreryGlyph(_ glyph: String) -> String {
    glyph + "\u{FE0E}"
}
#endif
