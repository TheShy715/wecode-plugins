//! Local, opt-in completion notices, separate from a short passive reply.
//! Reopening a panel or a stored conversation never starts one of these watches.
use crate::{
    bridge::{Bridge, Inbound, Reply, State},
    reply::{ReplyTarget, STREAM_BYTES},
};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::{
    task::{Id, JoinSet},
    time::{Instant, sleep_until, timeout_at},
};

// Local resource/retention policy, not a claim about a WeCom reply window.
const MAX_WATCHES: usize = 8;
const MAX_AGE: Duration = Duration::from_secs(12 * 60 * 60);
const FIRST_POLL: Duration = Duration::from_secs(2);
const SLOW_POLL: Duration = Duration::from_secs(60);

pub(crate) struct FileNotice {
    pub domain: &'static str,
    pub digest: [u8; 32],
    pub still_approved: Box<dyn Fn() -> bool + Send + Sync>,
}

pub(crate) struct Pending {
    pub input: Inbound,
    pub target: ReplyTarget,
    pub admitted: Reply,
    pub file: Option<FileNotice>,
}

/// Owned by the running connection supervisor. Dropping it aborts all observers;
/// the durable original task is not canceled and an uncertain send is not retried.
pub struct Notifications {
    approved: bool,
    workers: JoinSet<()>,
    active: HashMap<Id, String>,
}
impl Notifications {
    pub fn new(approved: bool) -> Self {
        Self {
            approved,
            workers: JoinSet::new(),
            active: HashMap::new(),
        }
    }

    pub fn reap(&mut self) {
        while let Some(result) = self.workers.try_join_next_with_id() {
            let id = match result {
                Ok((id, ())) => id,
                Err(failure) => failure.id(),
            };
            self.active.remove(&id);
        }
    }

    /// `admitted` is the original foreground admission receipt, *not* a later
    /// read-only /status or cold observation. There is no caller-selected address.
    pub(crate) fn track(&mut self, bridge: Arc<Bridge>, pending: Pending) -> bool {
        let Pending {
            input,
            target,
            admitted,
            file,
        } = pending;
        self.reap();
        let Some(task) = admitted.task.as_deref() else {
            return false;
        };
        let scope = target.scope();
        if !self.approved
            || admitted.state != State::Working
            || admitted.replay
            || self.active.len() >= MAX_WATCHES
            || self.active.values().any(|e| *e == admitted.event)
            || !target.is_current()
            || input.msgid != scope.event()
            || input.bot != scope.bot()
            || input.sender != scope.sender()
            || input.generation.parse().ok() != Some(scope.generation())
            || input.group.as_deref() != scope.is_group().then_some(scope.chat())
            || file
                .as_ref()
                .is_some_and(|file| scope.is_group() || !(file.still_approved)())
        {
            return false;
        }
        let event = admitted.event.clone();
        let task = task.to_owned();
        let key = event.clone();
        let job = self.workers.spawn(async move {
            watch(bridge, input, target, event, task, file).await;
        });
        self.active.insert(job.id(), key);
        true
    }
}

async fn watch(
    bridge: Arc<Bridge>,
    input: Inbound,
    target: ReplyTarget,
    event: String,
    task: String,
    file: Option<FileNotice>,
) {
    let allowed = || file.as_ref().is_none_or(|file| (file.still_approved)());
    let deadline = Instant::now() + MAX_AGE;
    let mut delay = FIRST_POLL;
    loop {
        sleep_until((Instant::now() + delay).min(deadline)).await;
        if !target.is_current() || Instant::now() >= deadline || !allowed() {
            return;
        }

        // Only read the task bound to this callback. This is never a SendMessage
        // or a new model request. Re-observation errors do not start new tasks.
        let observation = async {
            match &file {
                Some(file) => {
                    bridge
                        .observe_media(&input, file.domain, &file.digest)
                        .await
                }
                None => bridge.observe(&input).await,
            }
        };
        let Ok(Ok(result)) = timeout_at(deadline, observation).await else {
            return;
        };
        if result.event != event || result.task.as_deref() != Some(task.as_str()) {
            return;
        }
        match result.state {
            State::Working => {
                delay = (delay * 2).min(SLOW_POLL);
                continue;
            }
            State::Completed => {}
            // Stop, rejection, unknown outcome or a changed host are never
            // turned into confident completion messages.
            _ => return,
        }

        // Atomically claim the *same* final-delivery key used by passive replies;
        // original task, latest conversation, known completion and no Stop must
        // all still hold. From the claim onward a lost ACK is not a retry token.
        if !target.is_current() || Instant::now() >= deadline || !allowed() {
            return;
        }
        let claim = match &file {
            Some(file) => {
                bridge.begin_media_notification(&input, file.domain, &file.digest, &result)
            }
            None => bridge.begin_notification(&input, &result),
        };
        if !matches!(claim, Ok(true)) {
            return;
        }
        // Distinguish a locally withdrawn grant before any socket attempt from
        // a send with no ACK. Both retain the one durable final claim.
        if !allowed() {
            let _ = bridge.finish_unsent_notification(&result);
            return;
        }
        let confirmed = if target.is_current() && Instant::now() < deadline {
            matches!(
                timeout_at(deadline, target.notify(&notice(&result.text))).await,
                Ok(Ok(()))
            )
        } else {
            false
        };
        let _ = bridge.finish_delivery(&result, confirmed);
        return;
    }
}

fn notice(original: &str) -> String {
    const LEAD: &str = "WeCode 任务已完成。";
    if original.trim().is_empty() {
        return LEAD.to_owned();
    }
    if original.len() > STREAM_BYTES - LEAD.len() - 2 {
        return format!("{LEAD}完整结果请在 WeCode 原任务中查看。");
    }
    format!("{LEAD}\n\n{original}")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn completion_preserves_actual_unicode_artifact_and_never_truncates_as_if_complete() {
        assert_eq!(
            notice("输出：图层 🪶"),
            "WeCode 任务已完成。\n\n输出：图层 🪶"
        );
        assert_eq!(notice(""), "WeCode 任务已完成。");
        let large = "🐦".repeat(STREAM_BYTES / 4);
        let text = notice(&large);
        assert!(text.contains("原任务") && text.len() < STREAM_BYTES);
        assert!(!text.contains('🐦'));
    }
}
