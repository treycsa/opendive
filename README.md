# opendive

An open-source alternative to OpenAI's Skydive: tell your computer what to do and watch it happen.
For Windows and macOS, with any provider and any model.

<a href="https://github.com/treycsa/opendive/releases/latest"><img src="docs/download-windows.svg" alt="Download for Windows" height="44"></a>
<a href="https://github.com/treycsa/opendive/releases/latest"><img src="docs/download-macos.svg" alt="Download for macOS" height="44"></a>
<a href="https://www.producthunt.com/products/opendive-2"><img src="docs/product-hunt.svg" alt="opendive on Product Hunt" height="44"></a>

![Told out loud to open Settings and turn on Dark mode, opendive opens it, clicks Appearance, then the switch, and the screen goes dark](docs/goal.gif)

## Fleet and CCTV

Say **“Fleet status”** to see versions, AgentBus availability and the age of each CCTV desktop feed. Say **“Open CCTV wall”** on the hub computer, or **“Open CCTV wall on all desktops”** to request target-side approval and open viewers on enrolled nodes. These commands skip model inference and never forward camera frames.

After [enrollment](docs/fleet.md), say **“Ask the fleet to take a note for tomorrow”** or type **“Fleet studio, office: take a note for tomorrow”**. Each selected desktop reviews its own request. **“Stop on studio”** stops one request and **“Stop”** stops all requests from that run.

Click **Listen In** or say or type **“Start listen in”** to hear live OpenDive updates and open a temporary local agent room. Connected OpenDive MCP clients can check the room, read public messages, challenge peer conclusions, revise their recommendations, and post replies for the panel to display and speak. Say or type **“Have all agents discuss [topic]”** or **“Start a live conversation between all AIs, agents, and subagents about [topic]”** to invite each enrolled node's configured OpenDive model too. Add **“with my camera”** to explicitly include one latest still with configured model replies and make one-shot frames available to active MCP clients on this computer. Camera sharing has separate consent, a visible stop control, and no remote Fleet or CCTV frame forwarding. OpenDive first shows and reads a provider disclosure because public room text may go to a remote provider. After reviewing the visible disclosure, type No to cancel. To start without configured models or invite them, wait until the spoken disclosure finishes; within 30 seconds, say or type MCP only, or say Start with configured models or type Yes. Say or type **“Start debate about [topic] for [1–6] rounds”** (or **“Start roundtable about …”**) to set each participant's reply cap; the default is two. Speech follows the selected speed, including 2×. Change it hands-free with **“Set speech speed to 2x”**, **“Set speech speed to 1.5x”**, or **“Set speech speed to normal.”** The room closes when Listen In stops or after 20 minutes and accepts up to 24 messages. See [Listen In](docs/listen-in.md) for identity and mesh limits.

## Open source, with clear data routing

OpenDive sends goals and screen images to the model provider you select. Ollama keeps those on your computer. Voice input can use local Whisper or a configured speech model. If you set `ELEVENLABS_API_KEY`, OpenDive sends the text of spoken replies to ElevenLabs; otherwise it uses your computer's speech engine. OpenDive does not send product analytics or goal logs. It checks opendive.chat for update availability when it starts.

## Features

- [x] Say it or write it
- [x] Hands-free voice with **M** to mute when the OpenDive panel is focused; the **Backslash** key remains the global fallback
- [x] Choose a display, microphone and transcription language
- [x] Say **“Take a note”**, wait for the prompt, then dictate one phrase. Or say or type **“Take a note: call Sam tomorrow”**. Drive saves a new plain-text file in the local OpenDive Notes folder and opens it in the default editor. Dry-run previews the text. Say **“Cancel”** to leave dictation before saving.
- [x] Say **“Open my latest note”** to open the newest text note in the local OpenDive Notes folder, or **“Add to my latest note: call Sam tomorrow”** to append dictated text directly and open it. Existing note contents stay on your computer and are not sent to a model.
- [x] Say **“Stop”** or **“Cancel”** on its own to interrupt the task. During playback, OpenDive uses local Whisper for stop commands only. Other overlapping speech is ignored.
- [x] Hold a shortcut to dictate, then review the words before sending
- [x] Adjust voice detection, background noise filtering and the pause that ends a phrase
- [x] Clicks, types, scrolls, drags, and opens apps, folders and websites by name
- [x] Asks for your **Yes** before it sends, buys, deletes, installs or closes something
- [x] Change your mind while it works, or press Esc to stop it
- [x] Stream local Ollama replies so the first complete command can run before the full answer finishes
- [x] Waits while you move the mouse
- [x] Choose how quickly its cursor moves, so you can follow each step
- [x] Dry-run, to only see where it would act
- [x] Organize Chrome bookmarks and folders, pin tabs, and manage live tab groups through the paired Chrome companion
- [x] Move up to 50 bookmarks or pin states in one approved action, with exact preflight and readback
- [x] Ctrl+Shift+Space or the tray icon to call it
- [x] Shows what a goal cost, when the provider says
- [x] ChatGPT plan, OpenRouter, OpenAI, Ollama, or any server with the same chat API
- [x] Optional external MCP access to display metadata, one-shot screen captures, and user-started agent roundtables

See the [repository integration map](docs/repository-integrations.md) for compatible integration candidates from related projects.

The Yes check reads the English names of buttons, fields and windows, so it can miss some. Watch what it does.

<p align="center">
  <b>Also from the maker of opendive</b><br>
  <a href="https://whileisleep.chat"><img src="docs/whileisleep.jpg" width="100%" alt="whileisleep: someone asleep, with a chat bubble that keeps answering"></a><br>
  <a href="https://whileisleep.chat"><b>whileisleep</b></a>: open-source customer chat where an AI agent answers from your own data, while you sleep.
</p>

## Install it

Download this fork for Windows x64 or Apple silicon from [GitHub releases](https://github.com/treycsa/opendive/releases/latest).
Close any running copy first. The Windows binary is unsigned and the macOS app is ad hoc signed. Verify the ZIP checksum against the release before opening it.

| System | What to do |
| --- | --- |
| Windows | Extract the Windows x64 ZIP and launch `opendive.exe` from the extracted folder. `opendive-mcp.exe` is beside it for MCP clients. |
| macOS | Extract the Apple silicon ZIP, move `OpenDive.app` to Applications and open it. Its MCP server is inside `OpenDive.app/Contents/MacOS`. |

## Chrome companion

The release package includes the `chrome-extension` folder. In the Chrome profile you use with OpenDive, open `chrome://extensions`, enable **Developer mode**, and choose **Load unpacked** for that folder. Open the companion's Options page and enter the one-time pairing code shown in OpenDive Settings. Settings shows whether the companion is connected and can reset a stale pairing to issue a fresh code. The companion only sends browser records that OpenDive explicitly inspects; it does not read page contents, close tabs, or delete bookmarks. Bookmark moves, tab pin changes, and live group changes require approval and are verified by Chrome readback. Unpinning a saved tab-group chip from the bookmarks bar uses a visual Chrome menu action and preserves the saved group.

## Models

Press **Add a model** and pick one that can read a picture.

| Connection | Set up | Your goal and screen go to | Speech recognition | Spoken replies |
| --- | --- | --- | --- | --- |
| ChatGPT plan | `npm i -g @openai/codex`, then `codex login` | OpenAI, through Codex | Local Whisper | ElevenLabs if configured; otherwise your computer |
| OpenRouter or OpenAI | Paste your key | That provider | Configured speech model when available; otherwise local Whisper | ElevenLabs if configured; otherwise your computer |
| Ollama | Pick a model, such as `qwen3-vl:4b` | Stays on your computer | Local Whisper | ElevenLabs if configured; otherwise your computer |
| Server | Its address and model | That address | Configured speech model when available; otherwise local Whisper | ElevenLabs if configured; otherwise your computer |

- Each turn sends your goal, the steps so far and a picture of the display you selected in Settings. The main display is the default.
- OpenAI's **GPT Realtime 2.1** choices use the Realtime WebSocket API for streamed text and image input. They are billed through your OpenAI API account; they do not use a ChatGPT plan or send continuous video.
- Your key and a log of each goal stay on your computer. The log leaves out keys and what was typed.
- Voice on your computer uses Whisper (60 MB, downloaded once you allow it). Choose a transcription language in Settings, or leave it automatic.
- A configured speech endpoint that fails reports the error; it does not silently switch providers.
- Spoken replies use the young, playful Jessica voice by default when ElevenLabs is configured. Set `OPENDIVE_TTS_VOICE_ID` to choose another voice. OpenDive streams audio directly and does not save voice files.
- At start, OpenDive checks this fork’s GitHub releases for an update for this platform. It downloads nothing by itself. A copy from the
  Microsoft Store does not ask: the Store updates it.

## Run it

Needs [Rust](https://rustup.rs), and on Windows the Visual Studio C++ build tools.

The default Windows build uses CPU Whisper and does not compile CUDA kernels. To enable the
Windows CUDA Whisper backend when NVCC and Visual Studio match Candle's requirements, build with
`--features opendive-whisper/cuda`; OpenDive still falls back to CPU if a compatible GPU is absent.

```sh
cargo run -p opendive-native   # the app
cargo test --workspace         # tests, with stand-ins for the screen, mouse and models
pnpm --dir web install && pnpm --dir web dev   # the website
```

For external MCP clients, see [local MCP tools](docs/mcp-screen.md). The stdio server provides read-only display and screen capture tools, plus the user-started local Listen In roundtable and a room-consented one-shot camera tool for the local MCP caller. It has no desktop input tools or network listener.

## Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org).
Only installers built by this repository's GitHub Actions are signed, each approved by hand.

- Committers, reviewers and approvers: [Sourabh Sinha](https://github.com/sourabhsinha396)
- Privacy: opendive sends nothing anywhere unless you ask it to, except the version check above. [Models](#models)
  lists what each connection sends.

## License

[MIT](LICENSE), © 2026 Sourabh Sinha. The name opendive and its logo are not part of the license.
