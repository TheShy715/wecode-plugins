//! FIFO starts at callback dequeue, not at the scheduler's first poll of a spawned worker.
use super::{Admission, BridgeError, Key};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tokio::sync::{Notify, OwnedSemaphorePermit};

type Queue = Arc<Mutex<VecDeque<Arc<Notify>>>>;
pub(super) type Queues = std::collections::HashMap<String, Queue>;
pub(super) struct Turn {
    queue: Queue,
    token: Arc<Notify>,
}
impl Turn {
    pub fn reserve(queue: &Queue) -> Result<Self, BridgeError> {
        let token = Arc::new(Notify::new());
        let mut q = queue.lock().map_err(|_| BridgeError::Storage)?;
        if q.is_empty() {
            token.notify_one();
        }
        q.push_back(token.clone());
        Ok(Self {
            queue: queue.clone(),
            token,
        })
    }
    pub async fn wait(&self) {
        self.token.notified().await
    }
}
impl Drop for Turn {
    fn drop(&mut self) {
        if let Ok(mut q) = self.queue.lock()
            && let Some(i) = q.iter().position(|n| Arc::ptr_eq(n, &self.token))
        {
            q.remove(i);
            if i == 0
                && let Some(next) = q.front()
            {
                next.notify_one();
            }
        }
    }
}
pub struct Prepared {
    pub(super) media: bool,
    pub(super) key: Key,
    pub(super) fence: i64,
    pub(super) ready: Option<Admission>,
    pub(super) turn: Option<Turn>,
    pub(super) _capacity: Option<OwnedSemaphorePermit>,
}
