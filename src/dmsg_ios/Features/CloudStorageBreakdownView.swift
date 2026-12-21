import SwiftUI

/// Highlighted account cloud storage card showing used, available and total
/// quota with the shared segmented storage bar.
struct CloudStorageHighlightView: View {
    let title: LocalizedStringKey
    let totals: CloudStorageTotals
    var idPrefix = "storage.highlight"

    private var overLimit: Bool { totals.limit.map { totals.used > $0 } ?? false }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Label(title, glyph: .sync)
                    .font(.headline)
                    .foregroundStyle(overLimit ? .red : Theme.forest)
                Spacer(minLength: 8)
                if let limit = totals.limit {
                    Text(verbatim: String.localizedStringWithFormat(String(localized: "of %@"), isolatedLimit(limit)))
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .monospacedDigit()
                }
            }
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    usedLabel
                    availableLabel
                }
                VStack(alignment: .leading, spacing: 4) {
                    usedLabel
                    availableLabel
                }
            }
            if let limit = totals.limit, limit > 0 {
                CloudStorageBar(used: totals.committed, reserved: totals.reserved, limit: limit, track: Theme.card)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Theme.fill, in: RoundedRectangle(cornerRadius: Theme.radius, style: .continuous))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier(idPrefix)
    }

    private var usedLabel: some View {
        Text(verbatim: String.localizedStringWithFormat(String(localized: "%@ used"), isolatedLimit(totals.used)))
            .font(.subheadline.weight(.semibold))
            .monospacedDigit()
            .accessibilityIdentifier("\(idPrefix).used")
    }

    @ViewBuilder
    private var availableLabel: some View {
        if let remaining = totals.remaining {
            Text(verbatim: String.localizedStringWithFormat(String(localized: "%@ available"), isolatedLimit(remaining)))
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(overLimit ? .red : Theme.forest)
                .monospacedDigit()
                .accessibilityIdentifier("\(idPrefix).available")
        }
    }
}

/// Isolates binary byte quantities (`5.1 MiB`) as LTR runs inside RTL strings.
func isolatedLimit(_ bytes: UInt64) -> String {
    "\u{2066}\(fileLimit(bytes))\u{2069}"
}

struct CloudStorageBar: View {
    let used: UInt64
    let reserved: UInt64
    let limit: UInt64
    var track: Color = Theme.fill

    var body: some View {
        let total = Double(max(limit, 1))
        let usedShare = min(Double(used) / total, 1)
        let reservedShare = min(Double(reserved) / total, 1 - usedShare)
        let overLimit = used > limit || (limit - min(limit, used)) < reserved
        GeometryReader { proxy in
            HStack(spacing: 0) {
                Rectangle()
                    .fill(overLimit ? Color.red : Theme.forest)
                    .frame(width: proxy.size.width * usedShare)
                Rectangle()
                    .fill(Color.orange)
                    .frame(width: proxy.size.width * reservedShare)
                Rectangle().fill(track)
            }
        }
        .frame(height: 10)
        .clipShape(Capsule())
        .accessibilityElement()
        .accessibilityLabel("Cloud storage")
        .accessibilityValue(Text((usedShare + reservedShare).formatted(.percent.precision(.fractionLength(0)))))
    }
}

/// On-demand read-only breakdown disclosure; fetches from the relay only once expanded.
struct CloudStorageBreakdownDisclosure: View {
    @Binding var breakdown: CloudStorageBreakdown?
    let revision: UInt64
    let refreshing: Bool
    var idPrefix = "storage.breakdown"

    @Environment(SessionModel.self) private var model
    @State private var expanded = false
    @State private var error: String?
    @State private var request: Task<Void, Never>?
    private var loading: Bool { refreshing || request != nil }

    private struct Input: Equatable {
        let expanded: Bool
        let refreshing: Bool
        let revision: UInt64
        let epoch: UInt64
    }

    private var input: Input {
        Input(expanded: expanded, refreshing: refreshing, revision: revision, epoch: model.epoch)
    }

    var body: some View {
        DisclosureGroup(isExpanded: $expanded) {
            HStack(alignment: .center, spacing: 8) {
                Text("How your cloud quota is currently used across features.")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 8)
                Button { load() } label: {
                    Image(systemName: "arrow.clockwise")
                        .font(.subheadline)
                        .frame(minWidth: 44, minHeight: 44)
                }
                .buttonStyle(.borderless)
                .disabled(loading)
                .accessibilityLabel("Refresh")
                .accessibilityIdentifier("\(idPrefix).refresh")
            }

            if loading && breakdown == nil {
                ProgressView("Loading…")
                    .accessibilityIdentifier("\(idPrefix).loading")
            }

            if let error {
                NoticeBar(text: error)
                    .accessibilityIdentifier("\(idPrefix).error")
                SettingsAction("Retry") { load() }
                    .disabled(loading)
                    .accessibilityIdentifier("\(idPrefix).retry")
            }

            if let breakdown {
                let rows = breakdown.rows()
                if breakdown.used == 0 && rows.allSatisfy({ $0.bytes == 0 }) {
                    Text("No cloud storage is currently used.")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .accessibilityIdentifier("\(idPrefix).empty")
                } else {
                    ForEach(rows) { row in
                        categoryRow(row)
                    }
                }

                if breakdown.pendingRelease.total > 0 {
                    if breakdown.cleanupErrors > 0 {
                        NoticeBar(text: String(localized: "Some deleted items reported a relay cleanup error. Space will return once cleanup succeeds."))
                            .accessibilityIdentifier("\(idPrefix).cleanup-error")
                    } else {
                        Text("Deleted items release cloud storage once background cleanup finishes.")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                            .accessibilityIdentifier("\(idPrefix).pending")
                    }
                }

                if !breakdown.reconciled {
                    Text("Totals changed while reading the ledger. Refresh for a settled snapshot.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .accessibilityIdentifier("\(idPrefix).unsettled")
                }
            }
        } label: {
            Text("Storage breakdown")
                .font(.body)
                .accessibilityIdentifier("\(idPrefix).toggle")
        }
        // A cached summary can appear before its refresh finishes. Make one
        // decision for the new summary and expansion state, even if both change.
        .onChange(of: input, initial: true) { old, next in
            let invalidated = old.epoch != next.epoch || old.revision != next.revision
            if invalidated {
                cancel()
                breakdown = nil
                error = nil
            }
            if old.epoch != next.epoch { expanded = false; return }
            guard next.expanded, !next.refreshing else { cancel(); return }
            if invalidated || breakdown == nil { load() }
        }
        .onAppear {
            if expanded, !refreshing, breakdown == nil, error == nil { load() }
        }
        .onDisappear { cancel() }
    }

    private func categoryRow(_ row: CloudBreakdownRow) -> some View {
        let warn = row.kind == .pendingRelease
        let active = row.bytes > 0
        return VStack(alignment: .leading, spacing: 5) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Label(title(for: row.kind), glyph: glyph(for: row.kind))
                    .font(active ? .body.weight(.medium) : .body)
                    .foregroundStyle(warn ? .red : .primary)
                    .tint(warn ? .red : active ? Theme.forest : .secondary)
                    .accessibilityIdentifier("\(idPrefix).row.\(row.kind.rawValue)")
                Spacer(minLength: 8)
                Text(verbatim: isolatedLimit(row.bytes))
                    .font(active ? .subheadline.weight(.semibold) : .subheadline)
                    .foregroundStyle(warn ? .red : active ? .primary : .secondary)
                    .monospacedDigit()
            }
            if row.kind == .links && active {
                Text("Includes shared files and feedback screenshots")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if active {
                GeometryReader { proxy in
                    ZStack(alignment: .leading) {
                        Capsule().fill(Theme.fill)
                        Capsule()
                            .fill(warn ? Color.red : Theme.forest)
                            .frame(width: max(1, proxy.size.width * row.share))
                    }
                }
                .frame(height: 5)
            }
        }
        .accessibilityElement(children: .contain)
    }

    private func title(for kind: CloudBreakdownKind) -> LocalizedStringKey {
        switch kind {
        case .backups: "Cloud backups"
        case .links: "Links"
        case .email: "Email"
        case .channels: "Channels"
        case .vault: "Vault and account"
        case .fileRequests: "Collect files"
        case .pendingRelease: "Pending cleanup"
        case .other: "Other"
        }
    }

    private func glyph(for kind: CloudBreakdownKind) -> AppGlyph {
        switch kind {
        case .backups: .cloudUp
        case .links: .link
        case .email: .mail
        case .channels: .channels
        case .vault: .vault
        case .fileRequests: .cloudDown
        case .pendingRelease: .cloudOff
        case .other: .database
        }
    }

    private func cancel() {
        request?.cancel()
        request = nil
    }

    private func load() {
        guard expanded, !loading, model.unlocked, !model.localAccount else { return }
        let epoch = model.epoch
        error = nil
        request = Task {
            defer { if !Task.isCancelled { request = nil } }
            do {
                let next = try await CloudStorageBreakdown.read { [model] in
                    try await model.cloudStorageBreakdown()
                }
                guard !Task.isCancelled, epoch == model.epoch, model.unlocked else { return }
                breakdown = next
            } catch {
                guard !Task.isCancelled, epoch == model.epoch, model.unlocked else { return }
                model.reportBackground(error)
                self.error = (error as? URLError)?.code == .timedOut
                    ? String(localized: "Some usage could not be refreshed. Unavailable values are not zero.")
                    : CoreErrorMessage.message(error)
            }
        }
    }
}
