import Foundation
@preconcurrency import DMsgCore

/// Single user-facing error mapping layer for Rust `MobileError.Failure` codes
/// and Foundation/Cocoa I/O errors across workspaces. Never exposes raw
/// `error.localizedDescription` strings to the UI.
@MainActor
enum CoreErrorMessage {
    enum Context {
        case generic
        case session
        case email
        case feedback
        case letter
    }

    static func message(_ error: Error, context: Context = .generic) -> String {
        switch context {
        case .email:
            return emailFailure(error)
        case .feedback:
            return feedbackFailure(error)
        case .letter:
            return letterFailure(error)
        case .session:
            return sessionFailure(error)
        case .generic:
            return genericFailure(error)
        }
    }

    private static func genericFailure(_ error: Error) -> String {
        if let error = error as? CocoaError {
            if error.code == .fileWriteOutOfSpace { return String(localized: "Not enough storage on this device.") }
            if error.code == .fileReadTooLarge { return String(localized: "This file exceeds the size limit for this operation.") }
        }
        if case MobileError.Failure(let code) = error {
            switch code {
            case "EMAIL_BODY_EVICTED":
                return String(localized: "Message body cleared. Reconnect to download it again.")
            case "RECOVERY_INCOMPLETE":
                return String(localized: "The inbox key has not synced to this device. Sync the device that enabled receiving, then retry here.")
            case "INTEGRITY_FAILED":
                return String(localized: "A record or device key could not be verified. Your workspace has not been erased.")
            case "CLOCK_SKEW":
                return String(localized: "This device’s date or time is off. Set it automatically, then try again.")
            case "NETWORK_UNAVAILABLE", "UNAVAILABLE":
                return String(localized: "Connection unavailable. Your saved content stays on this device.")
            default:
                return String(localized: "The operation could not be completed.") + " (\(code))"
            }
        }
        return String(localized: "The operation could not be completed. Please try again.")
    }

    private static func sessionFailure(_ error: Error) -> String {
        if let error = error as? CocoaError {
            if error.code == .fileWriteOutOfSpace { return String(localized: "Not enough storage on this device.") }
            if error.code == .fileReadTooLarge { return String(localized: "This file exceeds the size limit for this operation.") }
        }
        if case MobileError.Failure(let code) = error {
            switch code {
            case "TEST_DEPLOYMENT_UNAVAILABLE":
                return String(localized: "The test deployment is not configured.")
            case "APP_INTEGRITY_UNAVAILABLE":
                return String(localized: "App verification is unavailable on this device. Your saved content remains available.")
            case "FORBIDDEN":
                return String(localized: "The operation was cancelled or is not permitted.")
            case "VERSION_CONFLICT":
                return String(localized: "The record changed. Refresh and review your edits before saving again.")
            case "EXECUTION_UNKNOWN":
                return String(localized: "The result is not confirmed. Reconcile this request before retrying.")
            case "HARDWARE_UNAVAILABLE":
                return String(localized: "Device authentication is temporarily unavailable. Your keys are kept; try again when this device is unlocked.")
            case "HARDWARE_KEY_INVALIDATED":
                return String(localized: "This device key is no longer usable. Use another authorized device or account recovery. Your workspace has not been erased.")
            case "INTEGRITY_FAILED":
                return String(localized: "A record or device key could not be verified. Your workspace has not been erased.")
            case "HARDWARE_AUTHORIZATION_REQUIRED", "POLICY_STALE":
                return String(localized: "Security requirements changed. Review the request again before approving it.")
            case "APPROVAL_KEY_REQUIRED":
                return String(localized: "This account requires a registered approval key. Set up this device in Hardware security, or ask another authorized device.")
            case "CLOCK_SKEW":
                return String(localized: "This device’s date or time is off. Set it automatically, then try again.")
            case "NETWORK_UNAVAILABLE":
                return String(localized: "Connection unavailable. Your saved content stays on this device.")
            case "UNAVAILABLE":
                return String(localized: "This operation is temporarily unavailable. Your saved data is kept.")
            case "LOCAL_STORAGE_UNAVAILABLE":
                return String(localized: "Local storage is unavailable. Unlock this device and try again; do not reset the workspace to recover an interrupted operation.")
            case "SYNC_BUSY":
                return String(localized: "Sync is waiting for the server.")
            case "QUOTA_EXCEEDED":
                return String(localized: "This operation exceeds its size or capacity limit. Secret snapshots on this device are limited to 8 MiB.")
            case "UNSUPPORTED_PROTOCOL":
                return String(localized: "This action is not supported on this device. Secret snapshots must use their dedicated import flow.")
            default:
                return String(localized: "The operation could not be completed.") + " (\(code))"
            }
        }
        return String(localized: "The operation could not be completed. Please try again.")
    }

    private static func emailFailure(_ error: Error) -> String {
        if case MobileError.Failure(let code) = error {
            switch code {
            case "FORBIDDEN":
                return String(localized: "Sending was refused. Review recipient identities and your sending permissions.")
            case "REKEY_REQUIRED":
                return String(localized: "The recipient’s receiving settings need updating. Ask them to unlock dMsg and sync, then retry this letter.")
            case "POLICY_STALE":
                return String(localized: "Sending or receiving settings have changed. Retry this letter. If it still fails, both you and the recipient should unlock dMsg and sync before trying again.")
            case "EMAIL_RECIPIENT_KEY_MISSING":
                return String(localized: "Recipient has not published a dMsg Email key yet.")
            case "EMAIL_OUTBOUND_PLAN_REQUIRED":
                return String(localized: "Sending to external email addresses requires a paid plan. You can still email dMsg users by @handle or account ID.")
            case "EMAIL_SENDER_REQUIRED":
                return String(localized: "Select an outbound email address in Sender, or set up a handle, alias, or custom domain in Email settings.")
            case "EMAIL_RECIPIENT_INVALID":
                return String(localized: "Enter a valid email address, @handle, or account ID.")
            case "EMAIL_RECIPIENT_HANDLE_CHANGED":
                return String(localized: "The recipient’s name now points to another account. Check the recipient and send again.")
            case "EMAIL_RECIPIENT_RESET":
                return String(localized: "The recipient reset their encryption. Confirm it is still them, then send again.")
            case "EMAIL_RECIPIENT_BLOCKED":
                return String(localized: "You have blocked this recipient.")
            case "EMAIL_RECIPIENT_PLAN_CHANGED":
                return String(localized: "Delivery to this recipient has changed. Review the message and send again.")
            case "EMAIL_RECIPIENT_NOT_FOUND":
                return String(localized: "Recipient not found. Check the @handle or account ID and try again.")
            case "INVALID_INPUT":
                return String(localized: "Check the recipients, sender, and message details, then try again.")
            case "EMAIL_TOO_LARGE":
                return String(localized: "This message is too long.")
            case "EMAIL_OUTBOUND_REFUSED":
                return String(localized: "dMsg can’t send external email for you right now. You may have reached your sending limit, or sending from this address may be paused.")
            default: break
            }
        }
        return genericFailure(error)
    }

    private static func letterFailure(_ error: Error) -> String {
        if case MobileError.Failure(let code) = error {
            switch code {
            case "VERSION_CONFLICT":
                return String(localized: "Your previous letter is still pending. Ask the recipient to archive it on desktop or choose “Allow another letter” in the letter menu on iOS, then retry this letter.")
            case "REKEY_REQUIRED":
                return String(localized: "The recipient’s receiving settings need updating. Ask them to unlock dMsg and sync, then retry this letter.")
            case "POLICY_STALE":
                return String(localized: "Sending or receiving settings have changed. Retry this letter. If it still fails, both you and the recipient should unlock dMsg and sync before trying again.")
            default: break
            }
        }
        return genericFailure(error)
    }

    private static func feedbackFailure(_ error: Error) -> String {
        if case MobileError.Failure(let code) = error {
            if code == "QUOTA_EXCEEDED" {
                return String(localized: "Could not send feedback right now. Support accepts at most one pending email every 24 hours until reviewed, or cloud storage quota is full. Wait and retry later.")
            }
            if code == "FEEDBACK_LEGACY_PENDING_CONTACT" {
                return letterFailure(MobileError.Failure(code: "VERSION_CONFLICT"))
            }
        }
        return emailFailure(error)
    }
}
