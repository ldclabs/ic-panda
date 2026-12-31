import SwiftUI

extension View {
    /// Puts a workspace's scope bar under the search field, with the list scrolling beneath it.
    /// The system's scroll edge effect ends at the search field, so the bar brings the page's
    /// colour and carries it to the top of the screen, behind the search field and the toolbar.
    /// `away` hides the bar and keeps its place: taking it out would push the list along.
    func scopeBar<Bar: View>(away: Bool = false, @ViewBuilder _ bar: () -> Bar) -> some View {
        safeAreaInset(edge: .top, spacing: 0) {
            bar().background { Theme.paper.ignoresSafeArea(edges: .top) }
                .opacity(away ? 0 : 1).motion(Motion.exit, reduced: Motion.exit, value: away)
                .allowsHitTesting(!away).accessibilityHidden(away)
        }
    }

    /// Fades a horizontally scrolling row at both ends, so a clipped tab reads as more to scroll.
    func edgeFade() -> some View {
        mask(LinearGradient(stops: [.init(color: .clear, location: 0), .init(color: .black, location: 0.04),
                                    .init(color: .black, location: 0.96), .init(color: .clear, location: 1)],
                            startPoint: .leading, endPoint: .trailing))
    }

    /// The capsule of a browse bar tab, also for a tab that opens a menu. A `sliding` tab leaves
    /// its capsule to `slidingTabCapsule()` on the row, so a new selection slides there.
    func browseTabShape(selected: Bool, sliding: Bool = false) -> some View {
        padding(.horizontal, 12).frame(minHeight: 44)
            .foregroundStyle(selected ? Theme.forest : Color.secondary)
            .background(selected && !sliding ? Theme.fill : .clear, in: Capsule())
            .anchorPreference(key: SelectedTabBounds.self, value: .bounds) { selected && sliding ? $0 : nil }
            .contentShape(Capsule())
    }

    /// Draws the selected sliding tab's capsule behind a row of exclusive tabs. Animate the
    /// row on its selection (`Motion.move`) and the capsule glides from tab to tab.
    func slidingTabCapsule() -> some View {
        backgroundPreferenceValue(SelectedTabBounds.self) { anchor in
            // Anchors resolve in unmirrored coordinates, so the capsule is placed left to right
            // even in a right-to-left language, where the reader would mirror its origin and offset.
            GeometryReader { proxy in
                if let anchor {
                    let frame = proxy[anchor]
                    Capsule().fill(Theme.fill).frame(width: frame.width, height: frame.height).offset(x: frame.minX, y: frame.minY)
                }
            }.environment(\.layoutDirection, .leftToRight)
        }
    }
}

extension View {
    /// The bars of a workspace list on a phone: its scope tabs under the search field, and all of
    /// them out of the way while the list scrolls down. Two round buttons stay: `tab` brings the
    /// bars back, `action` is what the list adds. Apply it inside `searchable`. The page says when
    /// they may `retreat`, and never on a wide screen: a sidebar takes itself for a compact one.
    func workspaceBars<Bar: View, Action: View>(_ tab: AppTab, retreat: Bool, @ViewBuilder scopes: () -> Bar,
                                                @ViewBuilder action: () -> Action) -> some View {
        modifier(WorkspaceBars(tab: tab, retreat: retreat, scopes: scopes(), action: action()))
    }
}

private struct WorkspaceBars<Bar: View, Action: View>: ViewModifier {
    let tab: AppTab
    let retreat: Bool
    let scopes: Bar
    let action: Action
    @Environment(\.dynamicTypeSize) private var textSize
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOver
    @Environment(\.isSearching) private var searching
    @State private var away = false
    @State private var track = Track()

    /// Where the list last turned; a class, so that following a scroll redraws nothing.
    private final class Track { var turn: CGFloat = 0 }

    private struct Position: Equatable {
        /// How far the first row is above the top of the screen.
        let y: CGFloat
        /// What the bars take at the top.
        let bars: CGFloat
        let end: CGFloat
        let long: Bool
    }

    private var usable: Bool { retreat && !searching && !textSize.isAccessibilitySize && !voiceOver }

    func body(content: Content) -> some View {
        content
            .onScrollGeometryChange(for: Position.self) { scroll in
                Position(y: scroll.contentOffset.y, bars: scroll.contentInsets.top, end: scroll.contentSize.height - scroll.containerSize.height,
                         long: scroll.contentSize.height > scroll.containerSize.height * 1.5)
            } action: { old, position in follow(position, from: old) }
            .scopeBar(away: away) { scopes }
            .overlay(alignment: .top) { if away { statusBackdrop } }
            .safeAreaInset(edge: .bottom, spacing: 0) { if away { buttons } }
            .toolbarVisibility(away ? .hidden : .automatic, for: .navigationBar, .tabBar)
            .motion(Motion.move, value: away)
            .onChange(of: usable) { _, usable in if !usable { away = false } }
    }

    /// iOS 26 fades the rows under the clock; earlier systems would print them through it.
    @ViewBuilder private var statusBackdrop: some View {
        if #unavailable(iOS 26) { Color.clear.frame(height: 0).background(Theme.paper, ignoresSafeAreaEdges: .top) }
    }

    private var buttons: some View {
        HStack {
            Button { away = false } label: { Label(tab.title, glyph: tab.icon) }.accessibilityIdentifier("bars.show")
            Spacer()
            action.menuStyle(.button)
        }.buttonStyle(RoundBarButton()).padding(.horizontal, 20).padding(.vertical, 4)
            .popping()
    }

    /// Once the first row has left the screen, a short way down sends the bars away and a shorter way
    /// up brings them back.
    private func follow(_ position: Position, from old: Position) {
        guard usable, position.long, position.y > 0 else {
            if away { away = false }
            track.turn = position.y
            return
        }
        // The bars coming and going may move the list; that is nobody scrolling.
        guard position.bars == old.bars else { track.turn = position.y; return }
        // Beyond the last row the list only springs back.
        guard position.y < position.end else { return }
        track.turn = away ? max(track.turn, position.y) : min(track.turn, position.y)
        guard away ? track.turn - position.y > 24 : position.y - track.turn > 40 else { return }
        away.toggle()
        track.turn = position.y
    }
}

private struct RoundBarButton: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.labelStyle(.iconOnly).font(.title3).foregroundStyle(Theme.forest)
            .frame(width: 52, height: 52).contentShape(Circle())
            .glassSurface(in: Circle(), interactive: true, fallback: Theme.card)
            .opacity(configuration.isPressed ? 0.7 : 1)
    }
}

private struct SelectedTabBounds: PreferenceKey {
    static var defaultValue: Anchor<CGRect>? { nil }
    static func reduce(value: inout Anchor<CGRect>?, nextValue: () -> Anchor<CGRect>?) { value = value ?? nextValue() }
}

/// One tab of the bar under the search field in Vault, Files and Messages.
struct BrowseTab<Content: View>: View {
    let selected: Bool
    /// One of a row of exclusive tabs whose capsule slides (`slidingTabCapsule()`).
    var sliding = false
    let action: () -> Void
    @ViewBuilder let label: Content

    var body: some View {
        Button(action: action) { HStack(spacing: 5) { label }.browseTabShape(selected: selected, sliding: sliding) }
            .buttonStyle(.plain).accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// Tabs that switch a workspace between its scopes. Where they do not fit they
/// drop their icons, and then become a menu.
struct BrowseScopes<Value: Hashable>: View {
    struct Option {
        let value: Value
        let title: LocalizedStringKey
        let icon: Image
        let identifier: String
        var badge: Int = 0
    }

    let title: LocalizedStringKey
    @Binding var selection: Value
    let options: [Option]
    @Environment(\.dynamicTypeSize) private var textSize
    @State private var choosingScope = false

    var body: some View {
        if textSize.isAccessibilitySize { menu }
        else {
            ViewThatFits(in: .horizontal) {
                tabs(icons: true)
                tabs(icons: false)
                menu
            }.frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func tabs(icons: Bool) -> some View {
        HStack(spacing: 6) {
            ForEach(options, id: \.value) { option in
                BrowseTab(selected: selection == option.value, sliding: true) { selection = option.value } label: {
                    if icons { option.icon.accessibilityHidden(true) }
                    Text(option.title)
                    if option.badge > 0 {
                        let count = option.badge > 99 ? "99+" : option.badge.formatted()
                        Text(verbatim: count).font(.caption2.bold().monospacedDigit()).foregroundStyle(Theme.paper)
                            .padding(.horizontal, 5).frame(minWidth: 18, minHeight: 18)
                            .background(Theme.forest, in: Capsule())
                            .accessibilityHidden(true)
                    }
                }
                .accessibilityValue(option.badge > 0 ? option.badge.formatted() : "")
                .accessibilityIdentifier(option.identifier)
            }
        }.slidingTabCapsule().motion(Motion.move, value: selection)
            .padding(.leading, 16).fixedSize(horizontal: true, vertical: false)
    }

    private var menu: some View {
        let current = options.first { $0.value == selection } ?? options[0]
        let otherUnread = options.filter { $0.value != selection }.reduce(0) { $0 + $1.badge }
        return Button { choosingScope = true } label: {
            HStack(spacing: 8) {
                Text(current.title).fixedSize(horizontal: false, vertical: true)
                if otherUnread > 0 {
                    let count = otherUnread > 99 ? "99+" : otherUnread.formatted()
                    Text(verbatim: count).font(.caption2.bold().monospacedDigit()).foregroundStyle(Theme.paper)
                        .padding(.horizontal, 5).frame(minWidth: 18, minHeight: 18)
                        .background(Theme.forest, in: Capsule())
                        .accessibilityHidden(true)
                }
                Image(systemName: "chevron.down").font(.callout).accessibilityHidden(true)
            }.frame(maxWidth: .infinity, minHeight: 44, alignment: .leading).padding(.horizontal, 16)
                // As tall as the tabs it stands in for; only large text, which may wrap, needs more.
                .padding(.vertical, textSize.isAccessibilitySize ? 8 : 0)
                .contentShape(Rectangle())
        }
        .accessibilityIdentifier(current.identifier)
        .confirmationDialog(title, isPresented: $choosingScope, titleVisibility: .visible) {
            ForEach(options, id: \.value) { option in
                Button { selection = option.value } label: {
                    if option.badge > 0 {
                        Text(option.title) + Text(verbatim: " (\(option.badge.formatted()))")
                    } else { Text(option.title) }
                }.accessibilityIdentifier(option.identifier + ".choice")
            }
            Button("Cancel", role: .cancel) {}
        }
    }
}
