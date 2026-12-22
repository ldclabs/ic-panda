//! One reading of a failure for every queue that submits again by itself:
//! content sync, channel messages, mail, mailbox marks and contact rules.
use dmsg_types::Error;

/// What makes a waiting retry worth starting early.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryCause {
    /// The person unlocked: login and keys may be what the attempt lacked.
    Unlock,
    /// The connection came back, which only helps a transient failure.
    Network,
}

/// Whether, and when, another attempt can help.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retry {
    /// The connection or the relay's moment. It passes by itself.
    Transient,
    /// The relay asked to wait this many milliseconds.
    Cooldown(u64),
    /// A login or an approved device is missing.
    Login,
    /// This session ended first. The failure says nothing about the item.
    Interrupted,
    /// A verdict on this item. Another attempt alone changes nothing.
    Refused,
}

impl Retry {
    /// Read a failure that was just returned.
    pub fn of(error: &Error) -> Self {
        match crate::transport::retry_after(error) {
            Some(wait) => Self::Cooldown(wait),
            None => Self::of_code(&crate::error_code(error)),
        }
    }

    /// Read a stored error code, whose cooldown is kept beside it.
    pub fn of_code(code: &str) -> Self {
        match code {
            "UNAVAILABLE"
            | "NETWORK_UNAVAILABLE"
            | "EXECUTION_UNKNOWN"
            | "RESULT_EXPIRED"
            | "POLICY_STALE" => Self::Transient,
            "SYNC_BUSY" => Self::Cooldown(60_000),
            "AUTH_REQUIRED" => Self::Login,
            "LOCKED" | "CANCELLED" => Self::Interrupted,
            _ => Self::Refused,
        }
    }

    /// The queue may submit the item again without asking the person.
    pub fn automatic(self) -> bool {
        self != Self::Refused
    }

    /// Whether `cause` makes a waiting attempt worth starting at once; a
    /// cooldown the relay asked for stays.
    pub fn early(self, cause: RetryCause) -> bool {
        match cause {
            RetryCause::Unlock => !matches!(self, Self::Cooldown(_)),
            RetryCause::Network => matches!(self, Self::Transient | Self::Interrupted),
        }
    }

    /// The pause before attempt `failures + 1`, without jitter. Anything the
    /// next attempt is unlikely to change waits longer.
    pub fn delay(self, failures: u32) -> u64 {
        match self {
            Self::Cooldown(wait) => wait,
            Self::Transient | Self::Interrupted => match failures {
                0 | 1 => 5_000,
                2 => 15_000,
                3 => 30_000,
                n => 60_000u64.saturating_mul(1 << (n - 4).min(3)).min(300_000),
            },
            Self::Login | Self::Refused => match failures {
                0 | 1 => 15 * 60_000,
                2 => 30 * 60_000,
                _ => 60 * 60_000,
            },
        }
    }
}

/// The next item of a queue would meet the same failure. A lost reply says
/// nothing about the others.
pub(crate) fn ends_pass(error: &Error) -> bool {
    Retry::of(error).automatic() && *error != Error::ExecutionUnknown
}

/// The earlier of two optional times.
pub(crate) fn sooner(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_queue_reads_a_failure_the_same_way() {
        let network = Error::Unavailable("network: offline".into());
        assert_eq!(Retry::of(&network), Retry::Transient);
        assert_eq!(
            Retry::of(&crate::transport::busy(42_000)),
            Retry::Cooldown(42_000)
        );
        assert_eq!(Retry::of(&Error::AuthRequired), Retry::Login);
        assert_eq!(Retry::of(&Error::Locked), Retry::Interrupted);
        assert_eq!(Retry::of(&Error::Forbidden), Retry::Refused);
        // A rate limit is no verdict: the item goes out by itself once it ends.
        assert!(Retry::of_code("SYNC_BUSY").automatic());
        assert!(!Retry::of_code("SYNC_BUSY").early(RetryCause::Unlock));
        assert!(Retry::of_code("AUTH_REQUIRED").early(RetryCause::Unlock));
        assert!(!Retry::of_code("AUTH_REQUIRED").early(RetryCause::Network));
        assert!(!Retry::of_code("VERSION_CONFLICT").automatic());
        assert_eq!(Retry::Transient.delay(1), 5_000);
        assert_eq!(Retry::Transient.delay(9), 300_000);
        assert_eq!(sooner(None, Some(3)), Some(3));
        assert_eq!(sooner(Some(2), Some(3)), Some(2));
    }
}
