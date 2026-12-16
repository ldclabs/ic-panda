import SwiftUI
@preconcurrency import DMsgCore

/// Tapping the value copies it and a hidden value has its own reveal button, as in
/// Passwords. The menu keeps the rarer actions.
struct VaultDetailField: View {
    let field: VaultField
    let value: String?
    let remaining: Int?
    let expires: Date?
    let busy: Bool
    let readOnly: Bool
    let live: Bool
    let copied: Bool
    let reveal: () -> Void
    let copy: () -> Void
    let enlarge: () -> Void
    let reference: (() -> Void)?
    @Environment(\.dynamicTypeSize) private var size
    @Environment(\.layoutDirection) private var direction
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.openURL) private var openURL
    /// Counts values shown (a reveal, a new code), so each one develops once.
    @State private var reveals = 0

    private var text: String { field.concealed && value == nil ? "••••••••" : value ?? field.value }
    private var layout: AnyLayout {
        size.isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading, spacing: 4)) : AnyLayout(HStackLayout(spacing: 8))
    }

    var body: some View {
        layout {
            if readOnly { content }
            else {
                Button(action: copy) { content }
                    .buttonStyle(.plain).disabled(busy)
                    .accessibilityLabel(Text("Copy") + Text(verbatim: " · " + vaultFieldTitle(field)))
                    .accessibilityValue(spokenValue)
                    .accessibilityIdentifier("vault.copy.\(field.id)")
                    .contextMenu { actions }
            }
            if !readOnly {
                HStack(spacing: 0) {
                    if let remaining, let expires, value != nil { VaultCodeCountdown(remaining: remaining, expires: expires) }
                    // Showing a hidden value is the common action after copying, so it sits on the row.
                    if field.concealed && !live {
                        Button(action: reveal) {
                            Image(systemName: value == nil ? "eye" : "eye.slash").dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                                .frame(width: 44, height: 44).contentShape(Rectangle())
                        }.buttonStyle(.borderless).foregroundStyle(.secondary).disabled(busy)
                            .accessibilityLabel(Text(LocalizedStringKey(value == nil ? "Reveal" : "Hide")) + Text(verbatim: " · " + vaultFieldTitle(field)))
                            .accessibilityIdentifier("vault.reveal.\(field.id)")
                    }
                    Menu { actions } label: {
                        Image(systemName: copied ? "checkmark.circle.fill" : "ellipsis")
                            .font(.body).dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                            .contentTransition(reduceMotion ? .identity : .symbolEffect(.replace))
                            .foregroundStyle(copied ? Theme.forest : Color.secondary)
                            .frame(width: 44, height: 44).contentShape(Rectangle())
                    }
                        .buttonStyle(.borderless).menuOrder(.fixed).disabled(busy)
                        .opacity(busy ? 0 : 1)
                        .overlay { if busy { ProgressView().accessibilityHidden(true) } }
                        .accessibilityLabel(Text("Actions") + Text(verbatim: " · " + vaultFieldTitle(field)))
                        .accessibilityValue(copied ? Text("Copied") : Text(verbatim: ""))
                        .accessibilityIdentifier("vault.field.more.\(field.id)")
                }
            }
        }.listRowInsets(EdgeInsets(top: 12, leading: 16, bottom: 12, trailing: 8))
    }

    private var content: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(vaultFieldTitle(field)).font(.footnote).foregroundStyle(.secondary).accessibilityHidden(true)
            Text(verbatim: text).font(field.concealed ? .body.monospaced() : .body)
                .foregroundStyle(field.kind == "url" && !field.concealed ? Theme.forest : Color.primary)
                .fixedSize(horizontal: false, vertical: true)
                .develop(value != nil, trigger: reveals)
                .onChange(of: value) { old, new in if new != nil && new != old { reveals &+= 1 } }
                .environment(\.layoutDirection, vaultFieldIsLTR(field, value: text) ? .leftToRight : direction)
                .accessibilityLabel(vaultFieldTitle(field)).accessibilityValue(spokenValue)
                .accessibilityIdentifier("vault.value.\(field.id)")
        }.frame(maxWidth: .infinity, minHeight: 44, alignment: .leading).contentShape(Rectangle())
    }

    @ViewBuilder private var actions: some View {
        if let url = vaultWebsiteURL(field) {
            Button("Open website", systemImage: "arrow.up.right.square") { openURL(url) }
                .accessibilityIdentifier("vault.open.\(field.id)")
        }
        Button("Show in Large Type", systemImage: "textformat.size", action: enlarge)
            .accessibilityIdentifier("vault.enlarge.\(field.id)")
        if let reference {
            Divider()
            Button("Field reference", systemImage: "link", action: reference)
                .accessibilityIdentifier("vault.reference.\(field.id)")
        }
    }

    private var spokenValue: String {
        if field.concealed && value == nil { return String(localized: "Hidden value") }
        if field.kind == "otp" { return text.map(String.init).joined(separator: " ") }
        return text
    }
}

struct VaultCodeCountdown: View {
    let remaining: Int
    let expires: Date
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            Circle().stroke(Theme.fill, lineWidth: 3)
            if reduceMotion {
                CodeCountdownRing(progress: CGFloat(min(max(remaining, 0), 30)) / 30)
            } else {
                // A new sweep for each code, so it starts from that code's time left.
                CodeCountdownSweep(expires: expires).id(expires)
            }
            Text(remaining.formatted()).font(.caption2.monospacedDigit()).countMotion(remaining)
        }.frame(width: 30, height: 30)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Remaining").accessibilityValue(remaining.formatted())
    }
}

private struct CodeCountdownRing: View {
    let progress: CGFloat

    var body: some View {
        Circle().trim(from: 0, to: progress)
            .stroke(Theme.forest, style: StrokeStyle(lineWidth: 3, lineCap: .round))
            .rotationEffect(.degrees(-90))
    }
}

/// Renders the time left first, then runs it down in one linear animation. Both
/// values set in the same update would merge into the last one and never animate.
private struct CodeCountdownSweep: View {
    let expires: Date
    @State private var progress: CGFloat

    init(expires: Date) {
        self.expires = expires
        _progress = State(initialValue: CGFloat(max(0, min(30, expires.timeIntervalSinceNow))) / 30)
    }

    var body: some View {
        CodeCountdownRing(progress: progress).onAppear {
            withAnimation(Motion.countdown(duration: max(0, min(30, expires.timeIntervalSinceNow)))) { progress = 0 }
        }
    }
}
