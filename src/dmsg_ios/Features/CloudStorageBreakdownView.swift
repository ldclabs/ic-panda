import SwiftUI

/// Highlighted account cloud storage card showing used, available and total
/// quota with the shared segmented storage bar.
struct CloudStorageHighlightView: View {
    let title: LocalizedStringKey
    let committed: UInt64
    let reserved: UInt64
    let limit: UInt64?
    var idPrefix = "storage.highlight"

    private var used: UInt64 {
        let (sum, overflow) = committed.addingReportingOverflow(reserved)
        return overflow ? .max : sum
    }

    private var remaining: UInt64? {
        limit.map { $0 > used ? $0 - used : 0 }
    }

    private var overLimit: Bool {
        if let limit { return used > limit }
        return false
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Label(title, glyph: .sync)
                    .font(.headline)
                    .foregroundStyle(overLimit ? .red : Theme.forest)
                Spacer(minLength: 8)
                if let limit {
                    Text(verbatim: String.localizedStringWithFormat(String(localized: "of %@"), isolatedLimit(limit)))
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .monospacedDigit()
                }
            }
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    usedLabel
                    if remaining != nil { availableLabel }
                }
                VStack(alignment: .leading, spacing: 4) {
                    usedLabel
                    if remaining != nil { availableLabel }
                }
            }
            if let limit, limit > 0 {
                CloudStorageBar(used: committed, reserved: reserved, limit: limit, track: Theme.card)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Theme.fill, in: RoundedRectangle(cornerRadius: Theme.radius, style: .continuous))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier(idPrefix)
    }

    private var usedLabel: some View {
        Text(verbatim: String.localizedStringWithFormat(String(localized: "%@ used"), isolatedLimit(used)))
            .font(.subheadline.weight(.semibold))
            .monospacedDigit()
            .accessibilityIdentifier("\(idPrefix).used")
    }

    @ViewBuilder
    private var availableLabel: some View {
        if let remaining {
            Text(verbatim: String.localizedStringWithFormat(String(localized: "%@ available"), isolatedLimit(remaining)))
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(overLimit ? .red : Theme.forest)
                .monospacedDigit()
                .accessibilityIdentifier("\(idPrefix).available")
        }
    }
}

/// Isolates binary byte quantities (`5.1 MiB`) as LTR runs inside RTL strings.
private func isolatedLimit(_ bytes: UInt64) -> String {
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
    var revision: UInt64 = 0
    var idPrefix = "storage.breakdown"

    @Environment(SessionModel.self) private var model
    @State private var expanded = false
    @State private var loading = false
    @State private var error: String?
    @State private var breakdown: CloudStorageBreakdown?
    @State private var activeRequest = UUID()

    var body: some View {
        DisclosureGroup(isExpanded: $expanded) {
            HStack(alignment: .center, spacing: 8) {
                Text("How your cloud quota is currently used across features.")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 8)
                Button { Task { await load() } } label: {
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
                SettingsAction("Retry") { Task { await load() } }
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
        .onChange(of: expanded) { _, isOpen in
            if isOpen && breakdown == nil && !loading {
                Task { await load() }
            }
        }
        .onChange(of: model.epoch) { _, _ in
            activeRequest = UUID()
            expanded = false
            loading = false
            error = nil
            breakdown = nil
        }
        .onChange(of: revision) { _, _ in
            activeRequest = UUID()
            breakdown = nil
            error = nil
            if expanded {
                Task { await load() }
            }
        }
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
                            .frame(width: proxy.size.width * row.share)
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

    private func load() async {
        guard model.unlocked, !model.localAccount else { return }
        let epoch = model.epoch
        let request = UUID()
        activeRequest = request
        loading = true
        error = nil
        defer { if activeRequest == request { loading = false } }
        do {
            let next = try await model.cloudStorageBreakdown()
            guard activeRequest == request, epoch == model.epoch, !Task.isCancelled else { return }
            breakdown = next
        } catch {
            guard activeRequest == request, epoch == model.epoch, !Task.isCancelled else { return }
            self.error = model.fileFailureMessage(error)
        }
    }
}
