// The generated tokens hold what the screens rely on: eight run statuses that match the wire's,
// each with a glyph and a word, and every type style mapped to a Dynamic Type text style.

import OrreryDesign
import OrrerySession
import OrreryWire
import XCTest

final class GeneratedTokensTests: XCTestCase {
    func testTheRunStatusesAreTheWiresEight() {
        XCTAssertEqual(OrreryRunStatus.allCases.map(\.rawValue), MobileDisplayStatus.allCases.map(\.rawValue))
        XCTAssertEqual(OrreryRunStatus.allCases.count, 8)
    }

    func testEveryStatusHasAGlyphAndAWord() {
        for status in OrreryRunStatus.allCases {
            XCTAssertFalse(status.word.isEmpty, status.rawValue)
            XCTAssertFalse(status.glyph.isEmpty, status.rawValue)
            XCTAssertNotEqual(status.foreground, status.background, status.rawValue)
        }
        XCTAssertEqual(Set(OrreryRunStatus.allCases.map(\.glyph)).count, 8, "glyphs tell statuses apart")
    }

    func testEveryPhoneConnectionStateHasAPresentation() {
        for state in ConnectionState.allCases {
            let design = OrreryConnectionState(rawValue: state.rawValue)
            XCTAssertNotNil(design, state.rawValue)
            XCTAssertFalse(design?.word.isEmpty ?? true)
            XCTAssertFalse(design?.glyph.isEmpty ?? true)
        }
    }

    func testColoursHaveBothThemes() {
        XCTAssertEqual(OrreryTheme.allCases, [.light, .dark])
        for token in OrreryColorToken.allCases {
            XCTAssertEqual(token.rgba(.light), token.light)
            XCTAssertEqual(token.rgba(.dark), token.dark)
        }
        XCTAssertEqual(OrreryColorToken.surfaceBase.light, OrreryRGBA(0xfa, 0xf8, 0xf4, 0xff))
    }

    func testTypeStylesKeepFamilyAndScale() {
        XCTAssertEqual(OrreryTextStyle.monoId.family, .mono)
        XCTAssertEqual(OrreryTextStyle.body.family, .sans)
        XCTAssertEqual(OrreryTextStyle.body.dynamicType, .body)
        XCTAssertEqual(OrreryTextStyle.allCases.count, 13)
    }

    func testSpacingIsOnTheGrid() {
        XCTAssertEqual(OrrerySpacing.space4, 16)
        XCTAssertEqual(OrrerySpacing.space0_5, 2)
    }
}
