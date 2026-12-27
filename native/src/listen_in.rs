//! A small interruptible speech queue for Listen In progress updates.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use crate::desktop::SpeechSpeed;

const MAX_PENDING_UPDATES: usize = 24;
const MAX_IDENTITY_CHARS: usize = 80;
const MAX_UPDATE_CHARS: usize = 400;
const MAX_MESSAGE_CHARS: usize = 600;

#[derive(Clone)]
pub(crate) struct ListenInSpeechQueue {
    inner: Arc<Inner>,
}

struct Inner {
    state: Mutex<State>,
    ready: Condvar,
}

struct State {
    generation: u64,
    pending: VecDeque<SpeechRequest>,
    closed: bool,
}

pub(crate) struct SpeechRequest {
    pub identity: String,
    pub text: String,
    pub speed: SpeechSpeed,
    pub generation: u64,
    progress_key: Option<String>,
    pub event_id: Option<String>,
}

impl Default for ListenInSpeechQueue {
    fn default() -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    generation: 0,
                    pending: VecDeque::new(),
                    closed: false,
                }),
                ready: Condvar::new(),
            }),
        }
    }
}

impl ListenInSpeechQueue {
    /// Keep the newest pending progress update from each source, so speech does not trail behind
    /// the desktop when many status changes arrive quickly.
    pub fn update(&self, identity: &str, text: &str, speed: SpeechSpeed) {
        let identity = bounded(identity, MAX_IDENTITY_CHARS);
        let text = bounded(text, MAX_UPDATE_CHARS);
        if identity.is_empty() || text.is_empty() {
            return;
        }

        let mut state = locked(&self.inner.state);
        if state.closed {
            return;
        }
        if let Some(index) = state
            .pending
            .iter()
            .position(|item| item.progress_key.as_deref() == Some(&identity))
        {
            state.pending.remove(index);
        } else if state.pending.len() == MAX_PENDING_UPDATES {
            let Some(index) = state.pending.iter().position(|item| item.progress_key.is_some()) else {
                return;
            };
            state.pending.remove(index);
        }
        let generation = state.generation;
        state.pending.push_back(SpeechRequest {
            identity: identity.clone(),
            text,
            speed,
            generation,
            progress_key: Some(identity),
            event_id: None,
        });
        self.inner.ready.notify_one();
    }

    /// Preserve actual agent messages in order. Progress may be replaced to make room, but an
    /// already queued message is never evicted for another message.
    pub fn message(&self, id: &str, identity: &str, text: &str, speed: SpeechSpeed) -> bool {
        let identity = bounded(identity, MAX_IDENTITY_CHARS);
        let id = bounded(id, 64);
        let text = bounded(text, MAX_MESSAGE_CHARS);
        if identity.is_empty() || id.is_empty() || text.is_empty() {
            return false;
        }

        let mut state = locked(&self.inner.state);
        if state.closed {
            return false;
        }
        if state.pending.iter().any(|item| item.event_id.as_deref() == Some(&id)) {
            return true;
        }
        if state.pending.len() == MAX_PENDING_UPDATES {
            let Some(index) = state.pending.iter().position(|item| item.progress_key.is_some()) else {
                return false;
            };
            state.pending.remove(index);
        }
        let generation = state.generation;
        state.pending.push_back(SpeechRequest {
            identity,
            text,
            speed,
            generation,
            progress_key: None,
            event_id: Some(id),
        });
        self.inner.ready.notify_one();
        true
    }

    /// Mute and stop cancel the current utterance and every update that was waiting behind it.
    pub fn cancel(&self) {
        let mut state = locked(&self.inner.state);
        state.generation = state.generation.wrapping_add(1);
        state.pending.clear();
        self.inner.ready.notify_all();
    }

    /// Puts a speech request back after a competing utterance finishes, but only if mute, stop,
    /// or a newer response has not changed the generation since the worker took it.
    pub fn requeue_if_current(&self, request: &SpeechRequest) -> bool {
        let mut state = locked(&self.inner.state);
        if state.closed || state.generation != request.generation {
            return false;
        }
        if let Some(event_id) = &request.event_id {
            if state.pending.iter().any(|item| item.event_id.as_deref() == Some(event_id)) {
                return true;
            }
            if state.pending.len() == MAX_PENDING_UPDATES {
                let Some(index) = state.pending.iter().position(|item| item.progress_key.is_some()) else {
                    return false;
                };
                state.pending.remove(index);
            }
            state.pending.push_back(SpeechRequest {
                identity: request.identity.clone(),
                text: request.text.clone(),
                speed: request.speed,
                generation: request.generation,
                progress_key: None,
                event_id: Some(event_id.clone()),
            });
        } else {
            if let Some(index) = state
                .pending
                .iter()
                .position(|item| item.progress_key.as_deref() == Some(&request.identity))
            {
                state.pending.remove(index);
            } else if state.pending.len() == MAX_PENDING_UPDATES {
                let Some(index) = state.pending.iter().position(|item| item.progress_key.is_some()) else {
                    return false;
                };
                state.pending.remove(index);
            }
            state.pending.push_back(SpeechRequest {
                identity: request.identity.clone(),
                text: request.text.clone(),
                speed: request.speed,
                generation: request.generation,
                progress_key: Some(request.identity.clone()),
                event_id: None,
            });
        }
        self.inner.ready.notify_one();
        true
    }

    pub fn close(&self) {
        let mut state = locked(&self.inner.state);
        state.generation = state.generation.wrapping_add(1);
        state.pending.clear();
        state.closed = true;
        self.inner.ready.notify_all();
    }

    pub fn next(&self) -> Option<SpeechRequest> {
        let mut state = locked(&self.inner.state);
        loop {
            if let Some(item) = state.pending.pop_front() {
                return Some(item);
            }
            if state.closed {
                return None;
            }
            state = self.inner.ready.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    pub fn is_current(&self, generation: u64) -> bool {
        locked(&self.inner.state).generation == generation
    }

    #[cfg(test)]
    fn pending(&self) -> Vec<(String, String)> {
        locked(&self.inner.state)
            .pending
            .iter()
            .map(|item| (item.identity.clone(), item.text.clone()))
            .collect()
    }
}

fn bounded(text: &str, max_chars: usize) -> String {
    let text = text.trim();
    let mut chars = text.chars();
    let mut bounded: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        bounded.push('…');
    }
    bounded
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_progress_is_coalesced_per_identity_in_latest_update_order() {
        let queue = ListenInSpeechQueue::default();
        queue.update("Muse", "first", SpeechSpeed::Normal);
        queue.update("Claude", "waiting", SpeechSpeed::Fast);
        queue.update("Muse", "latest", SpeechSpeed::Double);

        assert_eq!(
            queue.pending(),
            vec![
                ("Claude".to_owned(), "waiting".to_owned()),
                ("Muse".to_owned(), "latest".to_owned())
            ]
        );
        let latest = queue.next().unwrap();
        assert_eq!(latest.identity, "Claude");
        assert_eq!(latest.speed, SpeechSpeed::Fast);
        assert_eq!(queue.next().unwrap().text, "latest");
    }

    #[test]
    fn cancel_discards_waiting_updates_and_invalidates_the_active_generation() {
        let queue = ListenInSpeechQueue::default();
        queue.update("Muse", "working", SpeechSpeed::Double);
        let current = queue.next().unwrap();
        queue.update("Muse", "finished", SpeechSpeed::Double);

        queue.cancel();

        assert!(!queue.is_current(current.generation));
        assert!(queue.pending().is_empty());
    }

    #[test]
    fn queue_stays_bounded_and_each_update_has_bounded_text() {
        let queue = ListenInSpeechQueue::default();
        for number in 0..(MAX_PENDING_UPDATES + 8) {
            queue.update(&format!("Agent {number}"), &"x".repeat(MAX_UPDATE_CHARS + 20), SpeechSpeed::Fast);
        }

        let pending = queue.pending();
        assert_eq!(pending.len(), MAX_PENDING_UPDATES);
        assert!(pending.iter().all(|(_, text)| text.chars().count() <= MAX_UPDATE_CHARS + 1));
    }

    #[test]
    fn agent_messages_remain_ordered_and_progress_is_evicted_first_at_capacity() {
        let queue = ListenInSpeechQueue::default();
        queue.update("OpenDive", "working", SpeechSpeed::Fast);
        for number in 0..MAX_PENDING_UPDATES {
            assert!(queue.message(&format!("event-{number}"), "Muse Code", "review", SpeechSpeed::Double));
        }

        let pending = queue.pending();
        assert_eq!(pending.len(), MAX_PENDING_UPDATES);
        assert!(pending.iter().all(|(identity, _)| identity == "Muse Code"));
        assert!(!queue.message("overflow", "Claude Code", "late", SpeechSpeed::Double));
    }

    #[test]
    fn closing_the_queue_wakes_the_worker_and_rejects_late_messages() {
        let queue = ListenInSpeechQueue::default();
        queue.close();

        assert!(queue.next().is_none());
        assert!(!queue.message("event", "Muse Code", "late", SpeechSpeed::Double));
    }

    #[test]
    fn cancellation_cannot_be_undone_by_a_worker_requeue() {
        let queue = ListenInSpeechQueue::default();
        assert!(queue.message("event", "Muse Code", "reply", SpeechSpeed::Double));
        let request = queue.next().unwrap();

        queue.cancel();

        assert!(!queue.requeue_if_current(&request));
        assert!(queue.pending().is_empty());
    }
}
