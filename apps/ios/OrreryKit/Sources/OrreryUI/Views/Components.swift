// The small pieces every screen shares: a status as glyph and word, the view-only notice, the
// freshness notice, the blocked state and a key-value row. Colours, type and spacing come from
// OrreryDesign's generated tokens only.

#if canImport(SwiftUI)
import OrreryDesign
import OrrerySession
import OrreryWire
import SwiftUI

/// A run status: its glyph and its word, coloured by its token. Never colour alone (rule 4).
/// The glyph is hidden from VoiceOver; the word is read.
public struct StatusLabel: View {
    let status: OrreryRunStatus

    public init(_ status: MobileDisplayStatus) {
        self.status = status.design
    }

    public var body: some View {
        HStack(spacing: OrrerySpacing.space1) {
            OrreryGlyph(status.glyph, style: .labelStrong, color: status.foreground)
            Text(status.word)
                .strikethrough(status == .cancelled)
                .lineLimit(1)
        }
        .orreryText(.labelStrong)
        .foregroundStyle(Color.orrery(status.foreground))
        .padding(.horizontal, OrrerySpacing.space1_5)
        .padding(.vertical, OrrerySpacing.space0_5)
        .background(Color.orrery(status.background), in: RoundedRectangle(cornerRadius: OrreryRadius.radiusXs))
        .layoutPriority(1)
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Status \(status.word)")
    }
}

/// A connection state: glyph and word.
public struct ConnectionLabel: View {
    let state: OrreryConnectionState

    public init(_ state: ConnectionState) {
        self.state = state.design
    }

    public var body: some View {
        HStack(spacing: OrrerySpacing.space1) {
            OrreryGlyph(state.glyph, style: .bodyStrong, color: state.foreground)
            Text(state.word).wrapsFully()
        }
        .orreryText(.bodyStrong)
        .foregroundStyle(Color.orrery(state.foreground))
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Connection \(state.word)")
    }
}

/// Whether the screens below show the view-only notice, and whether it says the data is synthetic.
/// CompanionRootView sets it for every tab; ScreenColumn reads it.
struct ViewOnlyNoticeContext: Equatable {
    var synthetic: Bool
    /// Whether this phone may send commands (#476), which changes what the notice says.
    var access: CommandAccess = .readOnly
}

extension EnvironmentValues {
    @Entry var viewOnlyNotice: ViewOnlyNoticeContext? = nil
}

/// The permanent explanation of what this phone may do: view only, or commands confirmed one at a
/// time. The first thing on every screen.
public struct ViewOnlyNotice: View {
    let synthetic: Bool
    let access: CommandAccess
    @State private var expanded = false

    public init(synthetic: Bool, access: CommandAccess = .readOnly) {
        self.synthetic = synthetic
        self.access = access
    }

    public var body: some View {
        Button {
            expanded.toggle()
        } label: {
            VStack(alignment: .leading, spacing: OrrerySpacing.space1) {
                Text(access.title)
                    .orreryText(.labelStrong)
                    .foregroundStyle(Color.orrery(.inkPrimary))
                    .wrapsFully()
                if synthetic {
                    Text(Words.syntheticPreview + ". Nothing here came from a daemon.")
                        .orreryText(.caption)
                        .foregroundStyle(Color.orrery(.inkSecondary))
                        .wrapsFully()
                }
                if expanded {
                    Text(access.detail)
                        .orreryText(.caption)
                        .foregroundStyle(Color.orrery(.inkSecondary))
                        .wrapsFully()
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, OrrerySpacing.space4)
            .padding(.vertical, OrrerySpacing.space3)
            .background(Color.orrery(.surfaceSunken), in: RoundedRectangle(cornerRadius: OrreryRadius.radiusLg))
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("view-only-notice")
        .accessibilityHint(expanded ? "Hides the explanation" : "Explains what this phone may do")
    }
}

/// The line above content that may not be current, with Retry when a read could help.
struct FreshnessNoticeView: View {
    let notice: FreshnessNotice
    let onRetry: @MainActor () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: OrrerySpacing.space2) {
            Text(notice.text)
                .orreryText(.label)
                .foregroundStyle(Color.orrery(.inkPrimary))
                .wrapsFully()
            if notice.offersRetry {
                Button("Retry") { onRetry() }
                    .orreryButton()
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("freshness-notice")
    }
}

/// What is shown instead of content that may not be shown.
struct BlockedStateView: View {
    let notice: BlockedNotice
    let onRetry: @MainActor () -> Void

    var body: some View {
        ScreenColumn {
            VStack(alignment: .leading, spacing: OrrerySpacing.space3) {
                HStack(spacing: OrrerySpacing.space2) {
                    if let glyph = notice.stateView.glyph {
                        OrreryGlyph(glyph, style: .heading, color: notice.stateView.foreground)
                    }
                    Text(notice.title).wrapsFully()
                }
                .orreryText(.heading)
                .foregroundStyle(Color.orrery(notice.stateView.foreground))
                .accessibilityAddTraits(.isHeader)
                Text(notice.detail)
                    .orreryText(.body)
                    .foregroundStyle(Color.orrery(.inkPrimary))
                    .wrapsFully()
                if notice.offersRetry {
                    Button("Retry") { onRetry() }
                        .orreryButton()
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityIdentifier("blocked-state")
    }
}

/// The named loading state. Never "no runs" before a read has answered.
struct LoadingStateView: View {
    var body: some View {
        ScreenColumn {
            ProgressView("Loading")
                .orreryText(.body)
                .frame(maxWidth: .infinity)
        }
    }
}

/// An empty or no-results state: glyph, word and one sentence.
struct EmptyStateRow: View {
    let kind: OrreryStateView
    let text: String

    var body: some View {
        HStack(alignment: .top, spacing: OrrerySpacing.space2) {
            if let glyph = kind.glyph {
                OrreryGlyph(glyph, style: .body, color: kind.foreground)
            }
            Text(text).wrapsFully()
        }
        .orreryText(.body)
        .foregroundStyle(Color.orrery(kind.foreground))
    }
}

/// One key and value. Lays out side by side at ordinary sizes and stacked at accessibility
/// sizes: the declared compact and large variants, never a clipped row. At ordinary sizes a
/// value too long to stand on one line beside its key (a workspace id) goes under the key,
/// left-aligned on a line of its own, rather than wrapping into a ragged right-aligned block:
/// wrapped that way, the audit failed the id's contrast though its ink and ground hold AA.
struct FactRowView: View {
    let fact: FactRow
    @Environment(\.dynamicTypeSize) var dynamicTypeSize

    var body: some View {
        Group {
            if dynamicTypeSize.isAccessibilitySize {
                stacked
            } else {
                ViewThatFits(in: .horizontal) {
                    HStack(alignment: .firstTextBaseline, spacing: OrrerySpacing.space3) {
                        label
                        Spacer(minLength: OrrerySpacing.space2)
                        value.multilineTextAlignment(.trailing)
                    }
                    stacked
                }
            }
        }
        .accessibilityElement(children: .combine)
    }

    private var stacked: some View {
        VStack(alignment: .leading, spacing: OrrerySpacing.space1) {
            label
            value.multilineTextAlignment(.leading)
        }
    }

    private var label: some View {
        Text(fact.label)
            .orreryText(.label)
            .foregroundStyle(Color.orrery(.inkSecondary))
            .wrapsFully()
    }

    private var value: some View {
        Text(verbatim: fact.value)
            .orreryText(fact.machine ? .monoId : .body)
            .foregroundStyle(Color.orrery(.inkPrimary))
            .wrapsFully()
    }
}

/// A row that puts its status beside its text at ordinary sizes and under it at accessibility
/// sizes, so the largest Dynamic Type never clips a word.
struct AdaptiveStatusRow<Leading: View>: View {
    let status: MobileDisplayStatus?
    @ViewBuilder let leading: () -> Leading
    @Environment(\.dynamicTypeSize) var dynamicTypeSize

    var body: some View {
        if dynamicTypeSize.isAccessibilitySize {
            VStack(alignment: .leading, spacing: OrrerySpacing.space1) {
                leading()
                if let status { StatusLabel(status) }
            }
        } else {
            HStack(alignment: .firstTextBaseline, spacing: OrrerySpacing.space2) {
                leading()
                Spacer(minLength: OrrerySpacing.space2)
                if let status { StatusLabel(status) }
            }
        }
    }
}

/// A section's header or footer in the screen's own type and ink. The system's grey header text
/// does not meet contrast on surface-base, so no section uses it.
struct SectionCaption: View {
    let text: String
    var isHeader = false

    init(_ text: String, isHeader: Bool = false) {
        self.text = text
        self.isHeader = isHeader
    }

    var body: some View {
        Text(text)
            .orreryText(isHeader ? .labelStrong : .caption)
            .foregroundStyle(Color.orrery(.inkSecondary))
            .textCase(nil)
            .wrapsFully()
            .accessibilityAddTraits(isHeader ? .isHeader : [])
    }
}

/// A screen's scrolling column of sections, led by the view-only notice. Not a `List`: the
/// accessibility audit found text in list cells that did not follow a Dynamic Type change. The
/// notice scrolls with the screen rather than standing over it: pinned over the content, it hid
/// rows the audit then measured behind it, and at the largest sizes it took half the screen.
/// A plain stack, not a lazy one: a lazy stack unloads the rows that scroll out of view, and the
/// audit then could not find text it had listed a moment before ("element not resolvable").
struct ScreenColumn<Content: View>: View {
    @ViewBuilder let content: () -> Content
    @Environment(\.viewOnlyNotice) private var viewOnlyNotice

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: OrrerySpacing.space6) {
                if let viewOnlyNotice {
                    ViewOnlyNotice(synthetic: viewOnlyNotice.synthetic, access: viewOnlyNotice.access)
                }
                content()
            }
            .padding(OrrerySpacing.space4)
        }
        .background(Color.orrery(.surfaceBase))
    }
}

/// A group of rows on a raised card, with an optional header above and footer below. Each row
/// is padded and divided from the next by a hairline; an empty group draws no card.
struct CardSection<Content: View>: View {
    let header: String?
    let footer: String?
    @ViewBuilder let content: () -> Content

    init(header: String? = nil, footer: String? = nil, @ViewBuilder content: @escaping () -> Content) {
        self.header = header
        self.footer = footer
        self.content = content
    }

    var body: some View {
        VStack(alignment: .leading, spacing: OrrerySpacing.space2) {
            if let header {
                SectionCaption(header, isHeader: true)
                    .padding(.horizontal, OrrerySpacing.space4)
            }
            Group(subviews: content()) { rows in
                if !rows.isEmpty {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(rows) { row in
                            if row.id != rows.first?.id {
                                Rectangle()
                                    .fill(Color.orrery(.borderHairline))
                                    .frame(height: 1)
                                    .padding(.leading, OrrerySpacing.space4)
                                    .accessibilityHidden(true)
                            }
                            row
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .padding(.horizontal, OrrerySpacing.space4)
                                .padding(.vertical, OrrerySpacing.space3)
                        }
                    }
                    .background(
                        Color.orrery(.surfaceRaised), in: RoundedRectangle(cornerRadius: OrreryRadius.radiusLg))
                }
            }
            if let footer {
                SectionCaption(footer)
                    .padding(.horizontal, OrrerySpacing.space4)
            }
        }
    }
}

/// A row that opens a destination: the row, then a chevron that VoiceOver skips.
struct LinkRow<Label: View>: View {
    let route: CompanionRoute
    @ViewBuilder let label: () -> Label

    var body: some View {
        NavigationLink(value: route) {
            HStack(spacing: OrrerySpacing.space2) {
                label()
                    .frame(maxWidth: .infinity, alignment: .leading)
                Image(systemName: "chevron.right")
                    .orreryText(.label)
                    .foregroundStyle(Color.orrery(.inkSecondary))
                    .accessibilityHidden(true)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

extension View {
    /// Text that wraps onto as many lines as it needs, never cut at a line limit: the answer at
    /// the largest Dynamic Type sizes. Not pinned to its ideal height with `fixedSize`: the
    /// accessibility audit read text pinned that way as not following a Dynamic Type change.
    func wrapsFully() -> some View {
        lineLimit(nil)
    }

    /// A button in the accent, large enough to hit at every text size.
    func orreryButton() -> some View {
        buttonStyle(.bordered)
            .controlSize(.large)
            .orreryText(.labelStrong)
            .tint(Color.orrery(.accent))
    }
}
#endif
