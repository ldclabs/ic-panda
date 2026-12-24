//! Keeps what a device does to its account by itself apart from what its
//! person approves.
//!
//! The user home takes each approval sequence once, in order, and every
//! change moves the account's version. A new device adds its post-quantum
//! keys and moves the root to them during its first sync, beside whatever is
//! approved in those seconds, and an approval that read the account just
//! before would be refused or lost. So the device's own changes run alone and
//! what signs waits for them. Approvals still run side by side, and work that
//! does not sign, such as an unlock or a local read, never waits here.
//!
//! A stalled enrollment lets the person retry the approval after a bounded
//! wait. A long approval leaves the device's own changes to the next sync.

use crate::hold::Hold;
use dmsg_types::{Error, Result};
use futures_util::future::{Either, select};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

/// Two updates of the user home and their reads, with time to spare.
const SIGNING_WAIT: Duration = Duration::from_secs(15);
/// Most operations that sign are over sooner; one that asks the person is not.
const ALONE_WAIT: Duration = Duration::from_secs(5);
const RETRY: Duration = Duration::from_millis(50);

/// Shared by a client and its host. Take it before the client, never while
/// waiting on something that holds it.
#[derive(Clone, Default)]
pub struct Enrollment {
    signing: Arc<RwLock<()>>,
    /// Whether the device's keys are being added right now.
    adding_keys: Arc<AtomicBool>,
}

/// Held from reading the account until the home answered what was signed.
pub struct Signing {
    _shared: OwnedRwLockReadGuard<()>,
}

/// Nothing else signs with this device's sequence meanwhile.
pub struct Alone {
    _exclusive: OwnedRwLockWriteGuard<()>,
}

/// [`Alone`], while this device's keys are added.
pub(crate) struct AddingKeys {
    enrollment: Enrollment,
    _alone: Alone,
}

impl Drop for AddingKeys {
    fn drop(&mut self) {
        self.enrollment.adding_keys.store(false, Ordering::Release);
    }
}

impl Enrollment {
    /// Wait for the device's own changes and keep the next ones away.
    ///
    /// # Errors
    /// Returns `PolicyStale` if the account is still changing after the wait.
    pub async fn signing(&self) -> Result<Signing> {
        self.signing_with_timeout(SIGNING_WAIT).await
    }

    async fn signing_with_timeout(&self, wait: Duration) -> Result<Signing> {
        let read = Box::pin(self.signing.clone().read_owned());
        let timeout = Box::pin(futures_timer::Delay::new(wait));
        match select(read, timeout).await {
            Either::Left((guard, _)) => Ok(Signing { _shared: guard }),
            Either::Right(_) => Err(Error::PolicyStale),
        }
    }

    /// For a change the device makes by itself; `None` while something keeps
    /// signing. It never queues: a waiting writer would stop an operation
    /// inside another one.
    pub async fn alone(&self) -> Option<Alone> {
        let started = Instant::now();
        loop {
            if let Ok(guard) = self.signing.clone().try_write_owned() {
                return Some(Alone { _exclusive: guard });
            }
            if started.elapsed() >= ALONE_WAIT {
                return None;
            }
            futures_timer::Delay::new(RETRY).await;
        }
    }
}

/// [`Enrollment::signing`] of the client behind `h`.
pub(crate) async fn signing<H: Hold>(h: &H) -> Result<Signing> {
    let enrollment = h.with(|c| Ok(c.enrollment.clone())).await?;
    enrollment.signing().await
}

/// The right to add this device's keys, as [`Enrollment::alone`].
pub(crate) async fn adding_keys<H: Hold>(h: &H) -> Result<Option<AddingKeys>> {
    let enrollment = h.with(|c| Ok(c.enrollment.clone())).await?;
    Ok(enrollment.alone().await.map(|alone| {
        enrollment.adding_keys.store(true, Ordering::Release);
        AddingKeys {
            enrollment,
            _alone: alone,
        }
    }))
}

/// Wait until this device's keys are in, before reading again what they
/// changed. A root upgrade holds the client, so nobody else reads beside it
/// and its own reads must not wait for it.
pub(crate) async fn settled<H: Hold + ?Sized>(h: &H) -> Result<()> {
    let enrollment = h.with(|c| Ok(c.enrollment.clone())).await?;
    let started = Instant::now();
    while enrollment.adding_keys.load(Ordering::Acquire) && started.elapsed() < SIGNING_WAIT {
        futures_timer::Delay::new(RETRY).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{FutureExt, poll};

    #[tokio::test]
    async fn signing_waits_for_an_enrollment_and_stays_shared() {
        let enrollment = Enrollment::default();
        let alone = enrollment.alone().await.unwrap();
        let mut signing = Box::pin(enrollment.signing());
        assert!(poll!(&mut signing).is_pending());
        drop(alone);
        let first = signing.await.unwrap();

        // An enrollment waiting now must not stop what the signer runs inside.
        let mut enroll = Box::pin(enrollment.alone());
        assert!(poll!(&mut enroll).is_pending());
        let second = enrollment.signing().now_or_never().unwrap().unwrap();
        drop((first, second));
        assert!(enroll.await.is_some());
    }

    #[tokio::test]
    async fn a_timeout_never_allows_signing_beside_enrollment() {
        let enrollment = Enrollment::default();
        let alone = enrollment.alone().await.unwrap();
        assert!(matches!(
            enrollment.signing_with_timeout(Duration::ZERO).await,
            Err(Error::PolicyStale)
        ));
        drop(alone);
        let _signing = enrollment.signing().await.unwrap();
        assert!(enrollment.signing.try_write().is_err());
    }

    #[tokio::test]
    async fn a_reread_waits_for_the_keys_and_not_for_a_root_upgrade() {
        let dir = crate::testing::TempDir::new();
        let mut client = crate::testing::unlocked(&dir.0, false, None);
        let enrollment = client.enrollment();
        let h = client.hold();
        let keys = adding_keys(&h).await.unwrap().unwrap();
        let mut reread = Box::pin(settled(&h));
        assert!(poll!(&mut reread).is_pending());
        drop(keys);
        reread.await.unwrap();

        // The upgrade rereads the account itself.
        let _alone = enrollment.alone().await.unwrap();
        settled(&h).now_or_never().unwrap().unwrap();
    }

    /// A new device asks its user home for nothing while an approval signs.
    #[tokio::test]
    async fn a_new_device_enrolls_only_once_nothing_signs() {
        use crate::testing::{TempDir, ic_to, login, unlocked};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dir = TempDir::new();
        let mut client = unlocked(&dir.0, false, None);
        ic_to(
            &mut client,
            &format!("http://{}", listener.local_addr().unwrap()),
        );
        login(&mut client, 11).await;
        let signing = client.enrollment().signing().await.unwrap();
        let h = client.hold();
        let mut enroll = Box::pin(crate::account::sync_device_pq_keys(&h));
        let mut asked = Box::pin(listener.accept());
        let beside = tokio::time::timeout(Duration::from_millis(300), async {
            tokio::select! {
                _ = &mut enroll => panic!("enrolled beside an approval"),
                _ = &mut asked => panic!("asked the home beside an approval"),
            }
        });
        assert!(beside.await.is_err());
        drop(signing);
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                _ = &mut enroll => panic!("nobody answered yet"),
                asked = &mut asked => asked.map(|_| ()),
            }
        })
        .await
        .expect("the home is asked now")
        .unwrap();
    }
}
