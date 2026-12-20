import Foundation

/// A report carries its own quota observation. Keep its totals and rows together.
struct CloudStorageTotals: Equatable {
    let committed: UInt64
    let reserved: UInt64
    let limit: UInt64?

    init(committed: UInt64, reserved: UInt64, limit: UInt64?, status: String? = nil) {
        self.committed = committed
        self.reserved = reserved
        self.limit = status == "unknown" ? nil : limit
    }

    var used: UInt64 {
        let (sum, overflow) = committed.addingReportingOverflow(reserved)
        return overflow ? .max : sum
    }

    var remaining: UInt64? { limit.map { $0 > used ? $0 - used : 0 } }
}

/// One category in `CloudStorageBreakdown`.
struct CloudStorageCategory: Decodable, Equatable, Sendable {
    let reserved: UInt64
    let committed: UInt64
    let items: UInt64

    var total: UInt64 {
        let (sum, overflow) = reserved.addingReportingOverflow(committed)
        return overflow ? .max : sum
    }
}

enum CloudBreakdownKind: String, Identifiable, Equatable, Sendable {
    case backups
    case links
    case email
    case channels
    case vault
    case fileRequests
    case pendingRelease
    case other

    var id: String { rawValue }
}

struct CloudBreakdownRow: Identifiable, Equatable, Sendable {
    let kind: CloudBreakdownKind
    let bytes: UInt64
    let share: Double

    var id: CloudBreakdownKind { kind }
}

/// Read-only per-category breakdown returned by the mobile engine.
struct CloudStorageBreakdown: Decodable, Equatable, Sendable {
    let reserved: UInt64
    let committed: UInt64
    let storageLimit: UInt64?
    let available: UInt64?
    let status: String
    let backups: CloudStorageCategory
    let links: CloudStorageCategory
    let vault: CloudStorageCategory
    let email: CloudStorageCategory
    let channels: CloudStorageCategory
    let fileRequests: CloudStorageCategory
    let pendingRelease: CloudStorageCategory
    let other: CloudStorageCategory
    let cleanupErrors: UInt64
    let reconciled: Bool

    var totals: CloudStorageTotals {
        CloudStorageTotals(committed: committed, reserved: reserved, limit: storageLimit, status: status)
    }
    var used: UInt64 { totals.used }

    /// Individual relay requests have timeouts, but a report spans multiple
    /// paged inventories. Cancelling the read also cancels its core operation.
    static func read(
        timeout: Duration = .seconds(60),
        fetch: @escaping @MainActor @Sendable () async throws -> Self
    ) async throws -> Self {
        try await withThrowingTaskGroup(of: Self.self) { group in
            group.addTask { try await fetch() }
            group.addTask {
                try await Task.sleep(for: timeout)
                throw URLError(.timedOut)
            }
            defer { group.cancelAll() }
            guard let report = try await group.next() else { throw CancellationError() }
            return report
        }
    }

    func rows() -> [CloudBreakdownRow] {
        var entries: [(CloudBreakdownKind, UInt64)] = [
            (.backups, backups.total),
            (.links, links.total),
            (.email, email.total),
            (.channels, channels.total),
            (.vault, vault.total),
            (.fileRequests, fileRequests.total),
        ]
        if pendingRelease.total > 0 || pendingRelease.items > 0 {
            entries.append((.pendingRelease, pendingRelease.total))
        }
        if other.total > 0 || other.items > 0 {
            entries.append((.other, other.total))
        }
        let summed = entries.reduce(UInt64(0)) { acc, item in
            let (next, overflow) = acc.addingReportingOverflow(item.1)
            return overflow ? .max : next
        }
        let denominator = Double(max(used, summed))
        return entries
            .enumerated()
            .sorted { lhs, rhs in
                if lhs.element.1 != rhs.element.1 { return lhs.element.1 > rhs.element.1 }
                return lhs.offset < rhs.offset
            }
            .map { _, item in
                let share = denominator > 0 ? Double(item.1) / denominator : 0
                return CloudBreakdownRow(kind: item.0, bytes: item.1, share: share)
            }
    }

    #if DEBUG
    static var fixture: Self {
        let limit: UInt64 = 256 * 1024 * 1024
        let linksBytes: UInt64 = 3_984_588
        let emailBytes: UInt64 = 1_363_149
        let total = linksBytes + emailBytes
        return CloudStorageBreakdown(
            reserved: 0,
            committed: total,
            storageLimit: limit,
            available: limit - total,
            status: "within_limit",
            backups: CloudStorageCategory(reserved: 0, committed: 0, items: 0),
            links: CloudStorageCategory(reserved: 0, committed: linksBytes, items: 3),
            vault: CloudStorageCategory(reserved: 0, committed: 0, items: 0),
            email: CloudStorageCategory(reserved: 0, committed: emailBytes, items: 2),
            channels: CloudStorageCategory(reserved: 0, committed: 0, items: 0),
            fileRequests: CloudStorageCategory(reserved: 0, committed: 0, items: 0),
            pendingRelease: CloudStorageCategory(reserved: 0, committed: 0, items: 0),
            other: CloudStorageCategory(reserved: 0, committed: 0, items: 0),
            cleanupErrors: 0,
            reconciled: true
        )
    }
    #endif
}
