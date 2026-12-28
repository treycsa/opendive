//! A small interruptible speech queue for Listen In progress updates.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use crate::desktop::SpeechSpeed;

const MAX_PENDING_UPDATES: usize = 24;
const MAX_IDENTITY_CHARS: usize = 80;
const MAX_UPDATE_CHARS: usize = 400;
const MAX_MESSAGE_CHARS: usize = 600;
const MAX_SPEAKERS: usize = 24;
const SPEAKER_VOICE_COUNT: u8 = 5;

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
    progress_revision: u64,
    pending: VecDeque<SpeechRequest>,
    recent_event_ids: VecDeque<String>,
    speaker_voice_slots: HashMap<String, u8>,
    next_speaker_voice_slot: u8,
    closed: bool,
}

pub(crate) struct SpeechRequest {
    pub identity: String,
    pub text: String,
    pub speed: SpeechSpeed,
    pub voice_slot: u8,
    pub generation: u64,
    progress_revision: u64,
    progress_key: Option<String>,
    pub event_id: Option<String>,
}

impl Default for ListenInSpeechQueue {
    fn default() -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    generation: 0,
                    progress_revision: 0,
                    pending: VecDeque::new(),
                    recent_event_ids: VecDeque::new(),
                    speaker_voice_slots: HashMap::new(),
                    next_speaker_voice_slot: 0,
                    closed: false,
                }),
                ready: Condvar::new(),
            }),
        }
    }
}

impl ListenInSpeechQueue {
    /// Assign one of the supported voices to this speaker for this OpenDive app session.
    pub fn set_voice_slot(&self, identity: &str, voice_slot: u8) -> Result<(), &'static str> {
        let identity = bounded(identity, MAX_IDENTITY_CHARS);
        if identity.is_empty() {
            return Err("A participant name is required.");
        }
        if voice_slot >= SPEAKER_VOICE_COUNT {
            return Err("That Listen In voice is unavailable.");
        }

        let mut state = locked(&self.inner.state);
        if state.closed {
            return Err("Listen In speech is closed.");
        }
        if !state.speaker_voice_slots.contains_key(&identity) && state.speaker_voice_slots.len() == MAX_SPEAKERS {
            return Err("The app session already has the maximum number of assigned participant voices.");
        }
        state.speaker_voice_slots.insert(identity.clone(), voice_slot);
        for request in &mut state.pending {
            if request.identity == identity {
                request.voice_slot = voice_slot;
            }
        }
        Ok(())
    }

    /// Keep the newest pending progress update from each source, so speech does not trail behind
    /// the desktop when many status changes arrive quickly. A newer update also invalidates stale
    /// progress the worker already dequeued but has not started playing.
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
        state.progress_revision = state.progress_revision.wrapping_add(1);
        let progress_revision = state.progress_revision;
        let voice_slot = speaker_voice_slot(&mut state, &identity);
        state.pending.push_back(SpeechRequest {
            identity: identity.clone(),
            text,
            speed,
            voice_slot,
            generation,
            progress_revision,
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
        if state.recent_event_ids.iter().any(|known| known == &id) {
            return true;
        }
        if state.pending.iter().any(|item| item.event_id.as_deref() == Some(&id)) {
            return true;
        }
        state.progress_revision = state.progress_revision.wrapping_add(1);
        // A public agent reply is more useful to hear promptly than stale status speech. Keep
        // every queued agent reply in order, but drop pending progress. The revision also
        // invalidates a progress request the worker already dequeued but has not started playing.
        state.pending.retain(|item| item.progress_key.is_none());
        if state.pending.len() == MAX_PENDING_UPDATES {
            return false;
        }
        let generation = state.generation;
        let progress_revision = state.progress_revision;
        let voice_slot = speaker_voice_slot(&mut state, &identity);
        state.pending.push_back(SpeechRequest {
            identity,
            text,
            speed,
            voice_slot,
            generation,
            progress_revision,
            progress_key: None,
            event_id: Some(id.clone()),
        });
        if state.recent_event_ids.len() == MAX_PENDING_UPDATES {
            state.recent_event_ids.pop_front();
        }
        state.recent_event_ids.push_back(id);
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
        if state.closed
            || state.generation != request.generation
            || (request.progress_key.is_some() && state.progress_revision != request.progress_revision)
        {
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
                voice_slot: request.voice_slot,
                generation: request.generation,
                progress_revision: request.progress_revision,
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
                voice_slot: request.voice_slot,
                generation: request.generation,
                progress_revision: request.progress_revision,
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

    /// Whether a dequeued request may begin playing. New agent messages supersede progress that
    /// has not started yet, while agent replies keep their FIFO order until mute or stop.
    pub fn should_play(&self, request: &SpeechRequest) -> bool {
        let state = locked(&self.inner.state);
        !state.closed
            && state.generation == request.generation
            && (request.progress_key.is_none() || state.progress_revision == request.progress_revision)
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

fn speaker_voice_slot(state: &mut State, identity: &str) -> u8 {
    if let Some(slot) = state.speaker_voice_slots.get(identity) {
        return *slot;
    }
    if state.speaker_voice_slots.len() == MAX_SPEAKERS {
        return stable_overflow_voice_slot(identity);
    }
    let start = state.next_speaker_voice_slot % SPEAKER_VOICE_COUNT;
    let slot = (0..SPEAKER_VOICE_COUNT)
        .map(|offset| (start + offset) % SPEAKER_VOICE_COUNT)
        .find(|candidate| !state.speaker_voice_slots.values().any(|assigned| *assigned == *candidate))
        .unwrap_or(start);
    state.next_speaker_voice_slot = (slot + 1) % SPEAKER_VOICE_COUNT;
    state.speaker_voice_slots.insert(identity.to_owned(), slot);
    slot
}

fn stable_overflow_voice_slot(identity: &str) -> u8 {
    identity
        .bytes()
        .fold(0x811c_9dc5_u32, |hash, byte| hash.wrapping_mul(0x0100_0193) ^ u32::from(byte)) as u8
        % SPEAKER_VOICE_COUNT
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
    fn agent_messages_skip_waiting_progress_without_reordering_agent_messages() {
        let queue = ListenInSpeechQueue::default();
        queue.update("OpenDive", "waiting for an agent", SpeechSpeed::Normal);
        assert!(queue.message("event-1", "Muse", "opening position", SpeechSpeed::Double));
        queue.update("Fleet", "node is still connected", SpeechSpeed::Fast);
        assert!(queue.message("event-2", "Claude Code", "challenge and evidence", SpeechSpeed::Double));

        assert_eq!(
            queue.pending(),
            vec![
                ("Muse".to_owned(), "opening position".to_owned()),
                ("Claude Code".to_owned(), "challenge and evidence".to_owned())
            ]
        );
        assert_eq!(queue.next().unwrap().event_id.as_deref(), Some("event-1"));
        assert_eq!(queue.next().unwrap().event_id.as_deref(), Some("event-2"));
    }

    #[test]
    fn new_agent_message_invalidates_dequeued_progress_that_has_not_started() {
        let queue = ListenInSpeechQueue::default();
        queue.update("OpenDive", "old status", SpeechSpeed::Normal);
        let waiting = queue.next().unwrap();
        assert!(queue.should_play(&waiting));

        assert!(queue.message("event-1", "Muse", "new public reply", SpeechSpeed::Double));

        assert!(!queue.should_play(&waiting));
        assert_eq!(queue.next().unwrap().event_id.as_deref(), Some("event-1"));
    }

    #[test]
    fn newer_progress_invalidates_old_dequeued_progress() {
        let queue = ListenInSpeechQueue::default();
        queue.update("OpenDive", "first status", SpeechSpeed::Normal);
        let old = queue.next().unwrap();

        queue.update("OpenDive", "newest status", SpeechSpeed::Fast);

        assert!(!queue.should_play(&old));
        let newest = queue.next().unwrap();
        assert!(queue.should_play(&newest));
        assert_eq!(newest.text, "newest status");
    }

    #[test]
    fn agent_message_duplicate_is_ignored_after_its_first_turn_is_dequeued() {
        let queue = ListenInSpeechQueue::default();
        assert!(queue.message("event-1", "Muse", "one public reply", SpeechSpeed::Double));
        assert_eq!(queue.next().unwrap().event_id.as_deref(), Some("event-1"));

        assert!(queue.message("event-1", "Muse", "one public reply", SpeechSpeed::Double));
        assert!(queue.pending().is_empty());
    }

    #[test]
    fn closing_the_queue_wakes_the_worker_and_rejects_late_messages() {
        let queue = ListenInSpeechQueue::default();
        queue.close();

        assert!(queue.next().is_none());
        assert!(!queue.message("event", "Muse Code", "late", SpeechSpeed::Double));
    }

    #[test]
    fn each_listen_in_identity_gets_a_stable_distinct_voice_slot() {
        let queue = ListenInSpeechQueue::default();
        assert!(queue.message("1", "Muse", "opening", SpeechSpeed::Double));
        assert!(queue.message("2", "Claude Code", "challenge", SpeechSpeed::Double));
        assert!(queue.message("3", "Codex", "reply", SpeechSpeed::Double));
        assert!(queue.message("4", "Muse", "follow-up", SpeechSpeed::Double));

        let first = queue.next().unwrap();
        let second = queue.next().unwrap();
        let third = queue.next().unwrap();
        let fourth = queue.next().unwrap();

        assert_eq!(first.voice_slot, 0);
        assert_eq!(second.voice_slot, 1);
        assert_eq!(third.voice_slot, 2);
        assert_eq!(fourth.voice_slot, first.voice_slot);
    }

    #[test]
    fn user_voice_assignment_changes_queued_and_future_messages_for_one_identity() {
        let queue = ListenInSpeechQueue::default();
        assert!(queue.message("1", "Muse", "already queued", SpeechSpeed::Normal));

        queue.set_voice_slot("Muse", 4).unwrap();
        assert_eq!(queue.next().unwrap().voice_slot, 4);

        assert!(queue.message("2", "Muse", "later reply", SpeechSpeed::Normal));
        assert_eq!(queue.next().unwrap().voice_slot, 4);
        assert!(queue.message("3", "Claude Code", "other reply", SpeechSpeed::Normal));
        assert_eq!(queue.next().unwrap().voice_slot, 1);
    }

    #[test]
    fn automatic_voice_slots_skip_an_explicitly_assigned_voice() {
        let queue = ListenInSpeechQueue::default();
        queue.set_voice_slot("Muse", 2).unwrap();

        assert!(queue.message("1", "Muse", "assigned", SpeechSpeed::Normal));
        assert!(queue.message("2", "Claude Code", "automatic", SpeechSpeed::Normal));
        assert_eq!(queue.next().unwrap().voice_slot, 2);
        assert_eq!(queue.next().unwrap().voice_slot, 0);
    }

    #[test]
    fn user_voice_assignment_rejects_empty_names_and_unknown_slots() {
        let queue = ListenInSpeechQueue::default();
        assert!(queue.set_voice_slot("  ", 1).is_err());
        assert!(queue.set_voice_slot("Muse", SPEAKER_VOICE_COUNT).is_err());
        assert!(queue.pending().is_empty());
    }

    #[test]
    fn voice_slots_remain_stable_after_the_bounded_identity_map_fills() {
        let queue = ListenInSpeechQueue::default();
        for index in 0..=MAX_SPEAKERS {
            let identity = format!("agent-{index}");
            assert!(queue.message(&index.to_string(), &identity, "reply", SpeechSpeed::Double));
            queue.next().unwrap();
        }

        assert!(queue.message("repeat", "agent-24", "follow-up", SpeechSpeed::Double));
        let first = queue.next().unwrap().voice_slot;
        assert!(queue.message("repeat-again", "agent-24", "again", SpeechSpeed::Double));
        let second = queue.next().unwrap().voice_slot;
        assert_eq!(first, second);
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
