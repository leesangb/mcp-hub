use super::*;

/// Shared sessions keep their subscriptions across reconnects. A private
/// legacy session has its own URI namespace and dies with its agent.
pub(super) enum Lease {
    Shared(SourceRef, String),
    Private(Arc<Peer>, String),
}
impl Lease {
    pub async fn acquire(
        s: &SourceRef,
        p: &Arc<Peer>,
        raw: &str,
        private: bool,
    ) -> std::result::Result<Self, V> {
        if private {
            p.watch(raw).await?;
            return Ok(Self::Private(p.clone(), raw.into()));
        }
        let mut subscriptions = s.watches.lock().await;
        if let Some(count) = subscriptions.get_mut(raw) {
            *count += 1;
        } else {
            p.watch(raw).await?;
            subscriptions.insert(raw.into(), 1);
        }
        Ok(Self::Shared(s.clone(), raw.into()))
    }
    pub async fn release(self) {
        match self {
            Self::Private(p, raw) => {
                let _ = p.unwatch(&raw).await;
            }
            Self::Shared(s, raw) => {
                let mut subscriptions = s.watches.lock().await;
                if let Some(count) = subscriptions.get_mut(&raw) {
                    *count -= 1;
                    if *count == 0 {
                        subscriptions.remove(&raw);
                        if let Some(p) = s.peer() {
                            let _ = p.unwatch(&raw).await;
                        }
                    }
                }
            }
        }
    }
}
