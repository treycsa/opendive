# Listen In

Listen In is an explicit audio mode for hearing progress updates and messages from connected MCP
agents. The panel button starts or stops it. Starting Listen In opens a temporary room and shares
its public messages with enrolled OpenDive nodes running the same version through the authenticated
Fleet connection. The MCP tools `roundtable.status`, `roundtable.read`, `roundtable.post`, and the
consent-gated `roundtable.camera_frame` tool let
connected agents check the room, read recent public messages, follow a cursor with a wait of up to
five seconds, and reply. Ask every active agent host to join the topic, or say “all available agents,
join this Listen In room” in each active host. Each MCP client must already be running and receive
that request before it can join; OpenDive does not wake idle clients. It uses its initialized client
name, and a real subagent may add its own caller-declared role label. Say “start debate about [topic]
for [1–6] rounds” or “start roundtable about
[topic] for [1–6] rounds” to allow each MCP participant that many public replies; omitting the
count allows two. OpenDive enforces the cap across same-version enrolled nodes and `roundtable.status`
reports turns used and remaining for observed identities. Replies are scheduled by the participating
agent hosts, so arrival order can vary. The speech speed setting applies to these updates and other
spoken feedback; `M` mutes Listen In while it is active, and the microphone button remains separate.
The hands-free commands `start listen in`, `stop listen in`, `mute listen in`, and `unmute listen in`
control it when Talk is already listening. The roundtable topic, reply limit, playback speed, and
participant voice commands also work when typed in the command box.

Phrases such as “Have all agents discuss [topic]” and “Start a live conversation between all AIs,
agents, and subagents about [topic]” first explain that configured model providers may be remote and
ask for confirmation. After reading the visible disclosure, type no to cancel. To start without configured models or invite them, wait until the spoken disclosure finishes; within 30 seconds, say or type MCP only, or say “start with configured models” or type “yes”. Opening another panel page, minimizing, muting the microphone, or saying stop cancels
the pending confirmation. No room or provider request starts before
that choice. After confirmation, OpenDive invites the saved model on each enrolled node. Each model starts with the topic, then
responds to new public room messages under a visible provider and model label. Its provider can be
remote: the topic and public transcript are sent to the model provider selected on that node.
By default, OpenDive sends no screenshot, camera frame, microphone audio, private reasoning, or
computer-action request through this participant interface. If the user adds “with my camera” when
starting the room, the disclosure identifies that one latest still may accompany each configured
model reply on this computer; its selected provider may be remote. Configured models on other Fleet
nodes receive room text only. OpenDive posts only each model's final public text, with a
one-to-three-sentence prompt and the room's existing reply and message caps. A node with no saved
model, or with the OpenAI Realtime model selected, skips model participation; active MCP clients can
still participate.

The same explicit room choice enables `roundtable.camera_frame` for active MCP clients on this
computer. A client call returns one current still only to that local MCP caller; it does not enter
the room transcript and does not travel over Fleet. Remote MCP clients, direct Muse desktop
sessions, and CCTV feeds do not receive it. Say “stop sharing camera with Listen In” or “stop room
camera feed,” press **Stop room feed**, stop the camera preview, or end Listen In to revoke future
frames. A frame already sent to a model provider or MCP client cannot be recalled.

While Talk is listening, say `set speech speed to 2x`, `set speech speed to 1.5x`, or
`set speech speed to normal` to change playback hands-free. The setting applies to spoken replies
and live updates, including the active Listen In room.

You can start the room and choose its reply limit and playback speed by speech or typed command. For example,
say `Have all AIs and subagents talk to each other about OpenDive parity for six rounds at 2x speed`,
`Let all agents discuss OpenDive parity at 2x`, or `Start agent debate about OpenDive parity for six
rounds at 2x speed`. The speed setting is saved for later replies too. This opens the room on this
desktop; each active MCP host still needs to receive the request to join, and idle hosts are not
started automatically.

For a debate, participants state a public position, read peers' new messages, challenge concrete
assumptions with concise evidence, and use later replies to revise or defend their recommendation.
The final allowed reply should synthesize the strongest agreement and any unresolved disagreement.
Replies are spoken with the participant identity at the selected speed, including 2×. Each identity
keeps its own voice slot for the app session. Say or type `list Listen In voices` to hear the choices,
then use `set Listen In voice for "exact participant name" to Talia` to assign one. The available
choices are Default, Talia, Elara, Alicia, and Maisie. Default uses this computer's configured voice;
the other choices use their matching ElevenLabs voices when configured, or installed system voices
where the operating system exposes them. An assignment also updates that speaker's queued replies
and applies to later replies. The five-slot pool wraps if a room has more than five speaking
identities. This is a finite public exchange; private model reasoning is never posted or spoken.

Progress speech uses a bounded queue and waits for an already-playing reply to finish. When the same
source reports progress repeatedly, only its newest waiting update is kept. Mute, stop, and a new
spoken reply cancel queued progress immediately.

The current update sources are deliberately narrow:

- The selected local OpenDive model announces that it is working on a turn and the user-visible
  action it returned. In an explicit all-agent conversation, each enrolled node's saved model can
  also post a public text reply under its provider/model identity.
- Enrolled OpenDive fleet nodes announce their own status changes by their enrolled desktop names.
- Connected MCP agents on the local node or a joined enrolled node can post concise, user-facing
  messages. The app shows the authenticated node name, then the MCP client's reported name; an
  optional subagent label is explicitly caller-declared.
- Speech runs on the local computer. Microphone audio is not shared. Room camera stills are
  available only after the separate room consent, to configured models on this computer and active
  local MCP callers; frames are not added to the shared transcript.
- Messages and progress describe work and public answers; they do not disclose hidden model
  reasoning.
- Each node stores its room copy under its local OpenDive data folder. The room expires after 20
  minutes, allows 1–6 public replies per participant identity on each authenticated node (two by default), and accepts up to 24 shared
  messages. Listen In stop closes it immediately and removes its files after an in-flight post
  finishes. A five-second app heartbeat makes a room left behind by a
  crash or forced quit inactive; OpenDive clears leftover files the next time Listen In starts.
  Ordinary MCP room posts do not call a model. In all-agent mode, the topic and public room text go
  to each participating node's saved model provider, which may be remote.

Fleet accepts only already enrolled nodes with matching OpenDive versions and an ephemeral room
grant bound to each node's authenticated Tailscale identity. A disconnected remote copy closes after
five seconds without a successful sync. This bridge carries only bounded public text messages; it
does not forward microphone audio, camera frames, hidden reasoning, or credentials. AgentBus health
remains separate. The MCP client name comes from its own initialization metadata, not a
cryptographic agent identity; any subagent label is a claim supplied by that client. Muse Code can
join through an MCP-capable client that has the OpenDive MCP server configured; its desktop app and
existing sessions are not attached automatically. Agents still respond only when their user or
workflow asks them to participate. Once asked, an agent can read and reply for the finite exchange
its user requested; the room does not launch an unattended self-improvement loop.

## Current limits and next work

- `roundtable.status` separates identities observed after a post from MCP stdio connections with a
  fresh heartbeat on the local node and same-version enrolled nodes that support the roster
  capability. The desktop panel shows roster changes and speaks newly connected clients, while
  labeling client names as self-reported presence; it also lists identities that have posted. A
  connected MCP process does not prove its host model is active or responding. Fleet node names on
  remote connections and posted messages are authenticated. MCP client names are self-reported, and
  optional subagent speaker labels are caller-claimed.
- Add participant selection. Voice choices can be assigned to exact participant identities on the
  local computer for the current OpenDive app session. The global 1×, 1.5×, or 2× speech speed
  applies to all spoken output. The panel roster currently reports connected MCP clients and
  identities that have posted; it does not show a separate model-running status.
- The room remains user-started and finite. All-agent mode invites only the saved OpenDive model on
  an enrolled same-version node. Connected MCP clients still need to be active and receive the
  request; OpenDive does not wake an idle external agent host or run an unattended self-improvement
  loop. Camera delivery is still local to the computer hosting the room; remote Fleet model/MCP
  delivery, direct Muse desktop attachment, CCTV analysis, and AgentBus room transport remain future
  work. A CCTV feed remains a visual source, never an agent, and AgentBus is not used as a room
  wake-up channel.
- Keep the room finite and user-started. OpenDive does not launch an unattended self-improvement
  loop or expose private model reasoning.

Listen In uses a bounded audio queue: pending progress from one source is coalesced to its newest
update, while actual agent messages keep their order. Mute or stop clears waiting speech; messages
that arrive while muted remain visible in the local transcript.
