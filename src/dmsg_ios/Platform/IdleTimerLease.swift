import UIKit

/// Ref-counted guard for `UIApplication.shared.isIdleTimerDisabled` so concurrent
/// long-running operations (account setup, device handover, nearby share) never
/// prematurely re-enable auto-lock while another operation is still active.
@MainActor
final class IdleTimerLease {
    private static var activeCount = 0
    private var released = false

    private init() {
        Self.activeCount += 1
        UIApplication.shared.isIdleTimerDisabled = true
    }

    static func acquire() -> IdleTimerLease { IdleTimerLease() }

    func release() {
        guard !released else { return }
        released = true
        Self.activeCount = max(0, Self.activeCount - 1)
        if Self.activeCount == 0 {
            UIApplication.shared.isIdleTimerDisabled = false
        }
    }

    deinit {
        if !released {
            Task { @MainActor in
                Self.activeCount = max(0, Self.activeCount - 1)
                if Self.activeCount == 0 {
                    UIApplication.shared.isIdleTimerDisabled = false
                }
            }
        }
    }
}
