use std::collections::HashMap;
use std::time::Duration;

use futures::StreamExt;
use tokio_util::time::DelayQueue;
use tokio_util::time::delay_queue::Key;

use crate::system_info::MacAddress;

/// Tracks per-node inactivity timeouts backed by a [`DelayQueue`].
#[derive(Default)]
pub(super) struct NodeTimeouts {
    queue: DelayQueue<MacAddress>,
    keys: HashMap<MacAddress, Key>,
}

impl NodeTimeouts {
    /// Arms a new timeout for `mac`, or resets its existing deadline to `duration` from now.
    pub(super) fn arm_or_reset(&mut self, mac: MacAddress, duration: Duration) {
        if let Some(key) = self.keys.get(&mac) {
            self.queue.reset(key, duration);
        } else {
            let key = self.queue.insert(mac, duration);
            self.keys.insert(mac, key);
        }
    }

    /// Cancels an active timeout for `mac`, returning `true` if one was pending.
    pub(super) fn cancel(&mut self, mac: &MacAddress) -> bool {
        if let Some(key) = self.keys.remove(mac) {
            self.queue.remove(&key);
            true
        } else {
            false
        }
    }

    /// Returns `true` if there are no pending timeouts.
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Returns `true` if `mac` currently has a pending timeout.
    #[cfg(test)]
    pub(super) fn has_pending(&self, mac: &MacAddress) -> bool {
        self.keys.contains_key(mac)
    }

    /// Awaits the next expired node and removes its key from tracking.
    pub(super) async fn next_expired(&mut self) -> Option<MacAddress> {
        let expired = self.queue.next().await?;
        let mac = expired.into_inner();
        self.keys.remove(&mac);
        Some(mac)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn test_arm_and_expire() {
        let mut timeouts = NodeTimeouts::default();
        let mac = MacAddress::Full(0x1122_3344_5566);
        timeouts.arm_or_reset(mac, Duration::from_secs(10));
        assert!(timeouts.has_pending(&mac));

        tokio::time::advance(Duration::from_secs(11)).await;
        let expired = tokio::time::timeout(Duration::from_secs(1), timeouts.next_expired())
            .await
            .unwrap();
        assert_eq!(expired, Some(mac));
        assert!(!timeouts.has_pending(&mac));
        assert!(timeouts.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn test_reset_extends_deadline() {
        let mut timeouts = NodeTimeouts::default();
        let mac = MacAddress::Full(0x1122_3344_5566);
        timeouts.arm_or_reset(mac, Duration::from_secs(10));

        tokio::time::advance(Duration::from_secs(7)).await;
        timeouts.arm_or_reset(mac, Duration::from_secs(10));

        tokio::time::advance(Duration::from_secs(7)).await;
        assert!(
            tokio::time::timeout(Duration::from_secs(1), timeouts.next_expired())
                .await
                .is_err()
        );

        tokio::time::advance(Duration::from_secs(3)).await;
        assert_eq!(timeouts.next_expired().await, Some(mac));
    }

    #[tokio::test(start_paused = true)]
    async fn test_cancel_prevents_expiration() {
        let mut timeouts = NodeTimeouts::default();
        let mac = MacAddress::Meshtastic(0x1234);
        timeouts.arm_or_reset(mac, Duration::from_secs(10));
        assert!(timeouts.cancel(&mac));
        assert!(!timeouts.has_pending(&mac));
        assert!(timeouts.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn test_cancel_unknown_or_expired_is_noop() {
        let mut timeouts = NodeTimeouts::default();
        let mac = MacAddress::Meshtastic(0x5678);
        assert!(!timeouts.cancel(&mac));

        timeouts.arm_or_reset(mac, Duration::from_secs(5));
        tokio::time::advance(Duration::from_secs(6)).await;
        assert_eq!(timeouts.next_expired().await, Some(mac));
        assert!(!timeouts.cancel(&mac));
    }

    #[tokio::test(start_paused = true)]
    async fn test_rearm_after_expiration() {
        let mut timeouts = NodeTimeouts::default();
        let mac = MacAddress::Full(0xaabb_ccdd_eeff);

        timeouts.arm_or_reset(mac, Duration::from_secs(5));
        tokio::time::advance(Duration::from_secs(6)).await;
        assert_eq!(timeouts.next_expired().await, Some(mac));

        // Re-arming must not panic on a stale key
        timeouts.arm_or_reset(mac, Duration::from_secs(5));
        assert!(timeouts.has_pending(&mac));
        tokio::time::advance(Duration::from_secs(6)).await;
        assert_eq!(timeouts.next_expired().await, Some(mac));
    }
}
