# Listen In

Listen In is an explicit, local audio mode for hearing short progress updates while OpenDive works.
The panel button starts or stops it. The speech speed setting applies to these updates and other
spoken feedback; `M` mutes Listen In while it is active, and the microphone button remains separate.
The hands-free commands `start listen in`, `stop listen in`, `mute listen in`, and `unmute listen in`
control it when Talk is already listening.

The current update sources are deliberately narrow:

- The selected local OpenDive model announces that it is working on a turn and the user-visible
  action it returned.
- Enrolled OpenDive fleet nodes announce their own status changes by their enrolled desktop names.
- Speech runs on the local computer. No microphone audio or live camera frames are added to this
  feature.
- Updates describe work and state; they do not disclose hidden model reasoning.

This is not an AI roundtable yet. Native OpenDive's AgentBus connection reads health only, and the
fleet protocol reports request state rather than agent messages. It cannot currently receive a
live Muse, subagent, or other external agent transcript. The UI and speech controls must not invent
these identities or generate pretend exchanges.

## Work needed for an actual multi-agent conversation

1. Version an AgentBus message-stream interface with authenticated participant IDs, display names,
   turn IDs, cancellation, bounded message size, and reconnect behavior.
2. Add explicit participant discovery and per-run selection. A node joins only when its enrolled
   identity and the local user both authorize the session; CCTV feeds do not become participants.
3. Render the received transcript with timestamps and participant labels before enabling speech.
   Keep any private reasoning out; only explicit, user-facing agent messages are eligible.
4. Route each participant's message to its configured voice. Use one bounded audio queue, an
   interruptible stop, mute with `M`, and selectable playback speed so slow speech cannot build up.
5. Keep the conversation finite by default: user starts it, chooses the topic and participant set,
   sets a round cap, and stops it at any time. No unattended self-improvement loop starts on launch.

The transport adapter and participant protocol are prerequisites for real cross-agent debate. Until
they exist, the feature remains an audio view of actual OpenDive progress only.
