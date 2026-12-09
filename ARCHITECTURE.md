# Vuho Architecture — Decisions & Glossary

> Canonical architecture record for Vuho, produced via a `/grill-with-docs` session
> (one-decision-at-a-time interview → ADRs + glossary). **This document supersedes the
> aspirational parts of `scratchpad.md` wherever they conflict with a decision recorded here.**

## Context

Vuho is a local-first, fully-private WisprFlow-style dictation app for Apple Silicon macOS
(ANE + Metal) and, since ADR-024, a second platform, Linux (Sway/Wayland first), whose STT
engine, OS integration and UI build today (ADR-024 and its WP4 amendment) but have not yet run on a live compositor. **This document's early ADRs (001, 003, 005, 010) describe the original
architecture: Rust `TranscriptionEngine` → `libloading` → a Swift dylib → WhisperKit → CoreML.**
That architecture was built, then torn out and replaced with a pure-Rust stack — `cpal`
audio capture, a hand-rolled Parakeet-TDT decoder over native CoreML (`objc2-core-ml`), no
Swift, no FFI boundary at all. The superseded ADRs are kept verbatim below (with a banner)
for historical record; ADR-013/014/015 record what was actually built and learned instead.
Streaming (live partial transcripts) is mid-flight in a parallel workstream — see ADR-015 for
what's shipped vs. still in progress. The ADRs below resolve the open architectural forks.

---

## Glossary (ubiquitous language)

- **WhisperKit engine** *(retired terminology — see ADR-014)* — the Swift dynamic library that
  used to expose a C ABI (`@_cdecl`) loaded by Rust at runtime via `libloading`. Fully removed;
  kept here only because older ADR text below still uses the term.
- **STT engine port** — the Rust `TranscriptionEngine` trait that dictation orchestration talks
  to. `ParakeetEngine` (native CoreML, in-process — no dylib, no FFI) was the only
  implementation when this entry was written; `CanaryEngine` (ADR-022) and `VozEngine`
  (ADR-023) have since joined it, so ADR-004's variation-is-real argument now has three
  witnesses.
- **Session** — one dictation episode: hotkey-start → speak → hotkey-confirm-end → cleanup → inject.
  Boundaries are **explicit (hotkey-driven)**, not VAD-driven.
- **Committed / fresh tokens** — the current streaming/windowing vocabulary (replaces the old
  WhisperKit-specific "confirmed/unconfirmed segments" idea at the decoder level): `committed`
  is the token sequence already folded into the transcript by `stream::merge`; `fresh` is a
  window's newly-decoded tokens before overlap dedup. At the UI/event level,
  `DictationEvent::PartialTranscript { current_text, unconfirmed_text }` still carries a
  stable/live-tail distinction — see ADR-015.
- **Activity waveform** — in the target architecture this is **real** audio RMS from the
  `vuho-audio` capture thread (`CaptureHandle::level_rms`), not a cosmetic animation (ADR-013
  supersedes ADR-001 on this point). The GPUI overlay layer still applies decay/jitter for
  visual smoothing on top of that real signal.
- **Partial transcript** — the live `currentText` (confirmed + unconfirmed) surfaced to the overlay.
- **Overlay** — the always-on-top, semi-transparent, non-focus-stealing panel showing the partial
  transcript + activity waveform; since ADR-021 it is the panel's Overlay *tab*, and the panel is
  mouse-interactive rather than click-through. Must NOT take focus (so injection lands in the prior app).

---

## Decisions (ADRs)

### ADR-001 — WhisperKit owns the microphone; waveform is a cosmetic animation

**Status:** Superseded by ADR-013 (audio capture) and ADR-014 (STT engine). WhisperKit was
retired in its entirety; Rust (`vuho-audio`) now owns the microphone and the waveform is
driven by real capture-thread RMS, not a cosmetic animation. Kept verbatim below for
historical record.

**Decision:** The engine wraps WhisperKit's `AudioStreamTranscriber` using its default
`AudioProcessor` (AVAudioEngine captures the mic internally). Streaming, VAD-based chunking,
and segment confirmation are all delegated to WhisperKit. The overlay waveform is a cosmetic
activity animation reacting to streaming-update events, not real per-frame energy.

**Consequences:**
- The Rust `vuho-audio` cpal capture + rubato resampler are **vestigial for STT** (retired in ADR-010).
- `vad-rs` is **not needed** — WhisperKit's internal VAD handles chunking.
- Mic-permission handling moves to the Swift side.
- The engine needs a **streaming API** (start/stop + state callback), replacing/augmenting the
  current batch-only `vuho_transcribe`.
- Domain event `WaveformUpdate { samples }` will be reshaped toward an activity signal, not raw samples.
- **Device selection** (settings-window microphone dropdown) stays Swift-side too: `vuho_start_stream`
  takes a nullable device-name param, resolved to a `DeviceID` via `AudioProcessor.getAudioDevices()`
  (unstable IDs across reboots — the name is what's persisted). Because `AudioProcessor`'s
  `startRecordingLive`/`startStreamingRecordingLive`/`resumeRecordingLive` live in a `public extension`
  on the concrete class (not overridable by subclassing), selection needs a small wrapper —
  `StreamAudioProcessor: AudioProcessing` — that forwards every member and substitutes the
  configured `DeviceID` on the three device-taking calls. `vuho_list_input_devices` (static, no
  `vuho_init` needed) enumerates device names for the dropdown.
- **A stream handle means the microphone is live.** Because Swift owns the mic, Rust cannot check
  for itself whether audio is really flowing — it can only believe what the FFI tells it. So the
  boundary must not be able to lie: `vuho_start_stream` returns a non-zero handle **only** if the
  audio engine was confirmed running, and reports every failure via `out_status`
  (`vuho_stream_status_t`) + `out_error`. This needs a `StartGate`, because
  `AudioStreamTranscriber.startStreamTranscription()` conflates *start* and *run* (it doesn't
  return until the stream ends, and its `state.isRecording` is set *before* the throwing call and
  never reset — so neither awaiting it nor polling it can report a start). `StreamAudioProcessor`
  is therefore wrapped **unconditionally**, even with no device pinned: it sits on the real
  `startRecordingLive` call, which is the only honest place to observe the outcome.
- **Post-start deaths get their own channel.** A stream that dies mid-session cannot report through
  the state callback — the absence of state callbacks *is* the failure. Hence
  `vuho_stream_error_cb`, which Rust turns into `DictationEvent::Error`, aborting the session back
  to `Idle`. Note WhisperKit's `realtimeLoop` catches its own errors and `break`s, so a mid-stream
  death returns *normally*: detecting it needs a stop-flag comparison, not a `catch`.
- **No silent-stream watchdog.** A "live but quiet for N seconds" timer was rejected: it re-detects,
  more weakly, what the gate and error callback already report at the source with the real cause,
  and it would be calibrated against WhisperKit's internal loop timing. A user thinking for 20s is
  a valid session, not an error.

**Rejected alternatives:** (a) Rust owns mic and pushes audio to a custom `AudioProcessing`
conformer — more control but a high-rate audio-push FFI path and a custom AudioProcessor to
maintain; (b) Rust-driven batch chunking reinventing confirmed/unconfirmed tracking — a real
quality risk, reimplementing the one hard thing WhisperKit already solves.

### ADR-002 — macOS OS-integration lives in Rust via `objc2`, not Swift, not `arboard`

**Status:** Accepted. *(Amended by ADR-024: this is the macOS integration only. Linux has its own
integration (`vuho-os-integration/src/linux/`) behind the same compile-time fork; nothing here changes for macOS.)*

**Decision:** Global hotkey, text injection (NSPasteboard + CGEvent Cmd→V), and TIS
keyboard-language detection are implemented in Rust using the `objc2` family
(`objc2-app-kit`, `objc2-foundation`, `objc2-core-graphics`, plus Carbon/TIS as needed).
`arboard` is removed (resolves CONSTITUTION rule 7). **objc2-first**: only introduce an
additional, separate Swift library for a specific concern (e.g. injection or hotkey) if
objc2 genuinely cannot do it — not preemptively.

**Consequences:**
- *(Historical, at time of writing:)* the only Swift in the project was the WhisperKit engine
  (ADR-003); OS integration added no Swift. **Since superseded:** the WhisperKit engine was
  itself retired (ADR-014), so the project now has zero Swift/FFI anywhere — `objc2` is the
  only way any macOS API is called, in every crate, with no exception.
- `vuho-os-integration` gains real objc2 impls; `arboard` dep dropped; `objc2-*` become direct deps.
- Global hotkey works app-unfocused → likely CGEventTap (needs Accessibility permission) or a
  Carbon `RegisterEventHotKey`; to be settled during implementation. (See ADR-007 for the CapsLock wrinkle.)

### ADR-003 — Retire "shim"; it is the WhisperKit adapter behind an STT engine port

**Status:** Superseded by ADR-014. The WhisperKit adapter this ADR names no longer exists —
the engine is native CoreML in-process, with no Swift package/dylib/`@_cdecl` boundary to
rename at all. The renaming decision (retire "shim") remains historically correct; the thing
it renamed is gone. Kept verbatim below for historical record.

**Decision:** Rename away from "shim"/`VuhoShim`. The Swift dylib is the **WhisperKit STT
engine adapter**; Rust orchestration depends on an **STT engine port** (trait), with WhisperKit
as the first implementation. This keeps the door open for alternative engines without touching
the pipeline.

**Consequences:**
- Swift package/product/dylib and the `@_cdecl` symbol prefix get renamed (e.g. `WhisperKitEngine`
  / `vuho_whisperkit_*`); Rust FFI wrapper renamed to match.
- Introduces a real `TranscriptionEngine` trait; the FFI wrapper becomes one adapter. Port scope: ADR-004.

### ADR-004 — Abstraction only where variation is real: STT port, concrete everywhere else

**Status:** Accepted.

**Decision:** Introduce exactly one port — the `TranscriptionEngine` trait — because STT engines
are genuinely plural. Audio, text injection, global hotkey, and language detection stay concrete
macOS structs (single platform, single implementation). *(Amended by ADR-024: a second platform
is not a second port. Those concerns stay concrete per platform behind one compile-time fork per
crate, not behind traits.)* No full hexagonal port layer. YAGNI:
abstraction is earned by real variation, not symmetry.

**Consequences:**
- `vuho-stt-engine` exposes a `TranscriptionEngine` trait; the WhisperKit FFI wrapper implements it.
- Pipeline orchestration depends on the trait, not the concrete WhisperKit type.
- No `TextInjector`/`HotkeyListener`/`LanguageDetector` traits — direct concrete calls.

### ADR-005 — Build & FFI mechanics (delegated judgment)

**Status:** Superseded by ADR-014. There is no `swift build` step, no dylib, no `libloading`,
no C ABI boundary in the shipped architecture — `cargo build --release -p vuho-ui` requires
no Swift toolchain at all. Kept verbatim below for historical record.

**Decision:** `build.rs` automates `swift build` for the WhisperKit engine so `cargo build`
produces a current dylib (no more manual `cd shim && swift build`). Keep **runtime loading via
`libloading`** — it already works and cheaply supports the "swap the engine dylib" idea the STT
port opens, with no compile-time coupling to the Swift toolchain. Make dylib discovery
**app-bundle-aware** (search the bundle's `Frameworks/` dir; fall back to the dev build path).
**Drop `bindgen`** (unused; a ~6-function C ABI is cleaner hand-written and kept in sync with the
one hand-written header). Rationale: minimal moving parts, robust when shipped in a `.app`.

**Consequences:** `bindgen` removed from workspace deps; `build.rs` gains a swift-build step
(with a guard so non-macOS / CI-without-Swift degrades gracefully); dylib is bundled at package time.

### ADR-006 — Overlay: GPUI, decided by a PoC spike against explicit fork criteria

**Status:** Accepted (approach); overlay tech **pending a PoC**.

**Decision:** Attempt the overlay in GPUI (per CLAUDE.md) and **fork on a PoC**, not on faith.
Confirmed-supported primitives make GPUI viable: `WindowKind::PopUp`
(= macOS `NSWindowStyleMaskNonactivatingPanel`, non-activating), `focus: false`, and
`window_background: Transparent/Blurred`. The PoC must resolve what the public `WindowOptions`
API does NOT expose, using objc2 surgery on the underlying NSWindow if GPUI hands it out.

**PoC go/no-go criteria (in priority order):**
1. Show a transparent `PopUp` window that does **not** steal focus/activation from the frontmost app
   (verify by injecting text into another app while the overlay is visible).
2. Make it **click-through** (`setIgnoresMouseEvents(true)`) — requires reaching the NSWindow.
3. Raise it **above the menu bar / fullscreen spaces** (window level + `collectionBehavior`) via objc2.
4. Acceptable render/animation performance at overlay size.

**Fork:** criteria 1 met (2–3 achievable via objc2) → **GPUI**. Otherwise → **native NSPanel via
objc2** (fallback; total control, reuses the objc2 stack from ADR-002, no Metal-toolchain fight).
First resolve the current blocker: GPUI is commented out because the Metal/Xcode toolchain won't
build — the spike starts by getting GPUI to compile at all.

**Known risks:** no public field for level/click-through/collectionBehavior; popup-window freeze
bug [zed#42821](https://github.com/zed-industries/zed/issues/42821); GPUI may not expose its
NSWindow handle (would force the fallback). Transparency support: [zed#9610](https://github.com/zed-industries/zed/pull/9610).

### ADR-007 — Session control: tap CapsLock (default, configurable) toggles recording

**Status:** Accepted.

**Decision:** A single global hotkey — **CapsLock by default, configurable** — with a **tap-to-toggle**
gesture: tap to start recording (a "green light" indicator shows the recording state), tap again to
confirm end → cleanup → inject. No push-to-talk/hold mode. Two states (idle / recording), one gesture.

**Consequences:**
- `DictationCommand` gains `Toggle`, used by the chord preset and the status-bar menu — both are
  momentary gestures with no external state to stay in phase with.
- **CapsLock is level-triggered, not edge-triggered** (amended after a field bug: a dropped/discarded
  command on any of several paths — warmup discarding a command while the LED had already toggled, a
  status-bar Stop that doesn't touch the LED, a mic-permission failure that leaves the pipeline `Idle`
  with the LED lit — inverted the tap-to-toggle mapping for the rest of the run: CapsLock-off started
  dictation and CapsLock-on stopped it). The LED is the source of truth: rising edge (latch now set) →
  `DictationCommand::Start`, falling edge (now clear) → `DictationCommand::Stop`
  (`caps_lock_command` in `vuho-os-integration/src/macos/hotkey.rs`). The pipeline's `dispatch` already
  no-ops `(Start, Recording)` and `(Stop, Idle)`, so any desync self-heals at the next tap instead of
  persisting — sending an undifferentiated `Toggle` (whose start-vs-stop meaning depends on which edge
  produced it, invisible to the pipeline) is exactly what made a single dropped command permanent.
  LED → app only: the app does not write the CapsLock LED via IOKit, so a status-bar Stop can leave the
  LED lit; the next tap-off is then a harmless no-op rather than a spurious start.
- The overlay's "green light" is the recording-state indicator (distinct from the activity waveform).
- **CapsLock capture constraint:** CapsLock arrives as a `flagsChanged` event, not a normal keydown;
  intercepting it AND suppressing the native caps-lock toggle typically needs an **IOKit HID tap** or a
  **hidutil remap**, not a plain CGEventTap. This is the most likely place objc2 alone may be
  insufficient — the first candidate for the ADR-002 "add a small Swift lib only if objc2 fails" escape.
  A configurable key lets us fall back to a conventional chord (e.g. ⌥-Space) if CapsLock proves too costly.
  (Suppressing the native LED toggle remains out of scope — see the LED → app only note above.)

### ADR-008 — Bundle the CoreML model in the .app (offline from first launch)

**Status:** Superseded by ADR-020. The "no download, ever" invariant no longer holds for the
Homebrew-cask distribution shape — the model becomes a first-run download into a user-data
directory, verified against a repo-pinned lock. The DMG build still embeds the model exactly as
described here; the invariant now applies only to that trust boundary, not universally. Kept
verbatim below for historical record.

**Decision:** Embed the Parakeet-TDT CoreML model
(`FluidInference/parakeet-tdt-0.6b-v3-coreml`, itself a CoreML export of
`nvidia/parakeet-tdt-0.6b-v3`, ~490 MB) in the app bundle. No download, no network, ever. The
engine loads it from the bundle path via `resolve_model_folder()` (unchanged chokepoint,
below). *(Historical: the original decision named the WhisperKit `large-v3-turbo` model,
~1.5 GB; that engine and model are retired — see ADR-014.)*

**Consequences:**
- ~500–600 MB `.app` (down from the WhisperKit-era ~1.5 GB estimate); model updates ship as
  app updates. Fixed model for v1 (no selector — YAGNI).
- The dev-time model dir (`models/`) must NOT be committed to git (too large, gitignored) —
  it's a **packaging input**, fetched by `./scripts/fetch-model.sh` (idempotent,
  `huggingface-cli` with a `curl` fallback, pinned upstream revisions) and copied into the
  bundle's `Contents/Resources/` by `scripts/bundle-macos.sh` at package time.
- **Removes** the first-run-download failure path entirely from error recovery.

**Enforcement:** "no download, ever" is a property of the code, not a convention — unchanged
by the engine swap. Resolution lives in one Rust chokepoint —
`vuho_stt_engine::resolve_model_folder()` (`VUHO_MODEL_FOLDER` → bundle `Contents/Resources/`
→ workspace dev dir (`models/<VUHO_MODEL_NAME>`) → `ModelFolderMissing`) — and
`ParakeetEngine::load` takes the resolved folder, so an engine without one cannot be
constructed. Nothing in the CoreML loading path (`coreml.rs`) reads environment or falls back
to a network fetch; a missing model is an error at the chokepoint, full stop. *(Historical:
the retired Swift/WhisperKit side used to resolve paths itself and silently attempt a network
fetch into `~/Documents/huggingface/` on a plain `cargo run` — the bug this ADR's original
enforcement note was written to explain. That failure mode is structurally impossible now:
there is no Swift code left to resolve anything.)*

### ADR-009 — Language: keyboard input method is authoritative (delegated judgment)

**Status:** Accepted.

**Decision:** Per spec ("STT language always matches OS-native keyboard input method"), query
`TISCopyCurrentKeyboardInputSource` → `kTISPropertyInputSourceLanguages` (objc2/Carbon) at session
start, map to an engine-supported language code, and pass it to `TranscriptionEngine::transcribe`
as `Option<&str>`. *(Historical: this ADR originally named `DecodingOptions.language` and a
WhisperKit-auto-detect fallback — both WhisperKit-specific and retired with it, ADR-014.)*
**Current state:** the keyboard-language-is-authoritative decision stands and the language plumbs
through as real data (CONSTITUTION rule 2), not a hardcoded `"en"`; `ParakeetEngine::transcribe`
itself has no built-in auto-detect equivalent to fall back to yet, so an unrecognized keyboard
language currently falls back to `"en"` at the call site rather than to a model-level detector —
a smaller gap than the original ADR anticipated, tracked as a later refinement, not a defect.

### ADR-010 — Engine exposes batch AND streaming; Rust audio path retired (delegated judgment)

**Status:** Superseded by ADR-013. The premise (WhisperKit owns the mic, so `vuho-audio` is
dead weight) no longer holds — WhisperKit is gone, and with no engine left to own the
microphone internally, `vuho-audio` was **reinstated** as the sole owner of the audio path.
`cpal`, `rubato`, and a VAD (`voice_activity_detector`, Silero-based, replacing the
never-implemented `vad-rs` this ADR names) are all back in the dependency tree, by design.
Kept verbatim below for historical record.

**Decision:** The WhisperKit engine adapter exposes two entrypoints behind the `TranscriptionEngine`
trait: (1) **streaming** (`start`/`stop` + a state callback) — the product path (ADR-001); (2) a
**batch/file** transcribe — the deterministic, mic-less regression test path (replacing today's
`test-stt-ffi` buffer path with a file path, so no Rust-side audio handling is needed for tests).

**Consequences:**
- `vuho-audio` (cpal capture + rubato resampler + `AudioCapture`) is **deleted** — WhisperKit owns
  the mic and does its own audio loading; `cpal`, `rubato`, `vad-rs` drop out of the dep tree.
- WAV/PCM parsing in Rust is no longer needed (batch test passes a file path to WhisperKit); the
  `parse_wav_data`/`pcm_i16_to_f32` helpers retire with the crate.
- The engine's blocking `syncOnMain` (semaphore) stays fine for batch; **streaming** uses a persistent
  callback that marshals `AudioStreamTranscriber` state → a crossbeam channel → `DictationEvent`s,
  never blocking an OS thread.

### ADR-011 — End-of-session flow: post-process → clipboard → Cmd→V into prior app (delegated judgment)

**Status:** Accepted; amended by ADR-017 (adopted LLM cleanup, later reverted) — the cleanup step is now rule-based again.

**Decision:** On the second CapsLock tap: take the STT engine's final transcribed text →
post-process (`vuho_postprocess::postprocess(text, language)`) → write to `NSPasteboard` (objc2) → synthesize
Cmd→V via `CGEvent` into the previously-focused app. The overlay never takes focus (ADR-006), so
the paste lands in the right target. Optional start/stop earcons via `rodio`. *(Historical: the
cleanup step was originally `vuho-postprocess`'s rule-based `postprocess(text,
language)`. ADR-017 replaced it wholesale with an on-device LLM (LFM2.5-1.2B via Candle); that
experiment was reverted — rule-based post-processing remains.)*

**Consequences:** `vuho-os-integration` gains `inject_text` (currently missing despite an
`InjectionFailed` error variant); `arboard` replaced by objc2 `NSPasteboard`.

### ADR-012 — Error recovery matrix (delegated judgment)

**Status:** Accepted; amended for the Rust-owned audio path (ADR-013) — mic-permission
detection moved from "only discoverable via a failed engine start" to a direct, synchronous
Rust-side check; amended again for the model-download path (ADR-020), which turns the
model-download row below from N/A into a real recovery case.

- **Mic permission denied** → detected **Rust-side**, not inferred from an engine failure:
  `vuho_audio::permission::mic_authorization_status()` calls `AVCaptureDevice::
  authorizationStatusForMediaType` (objc2-av-foundation) directly. `Denied`/`Restricted` →
  `EngineError::MicPermissionDenied` → `DictationEvent::Error { recoverable: false }`, overlay
  prompts to grant; `NotDetermined` triggers `requestAccessForMediaType_completionHandler`
  (fire-and-forget — the modal system dialog can block on user input arbitrarily long, so the
  pipeline doesn't await it, it just re-checks on the next session start).
- **Injection blocked by Secure Input** (password fields) → leave text on clipboard + toast "copied,
  paste manually"; `recoverable: true`.
- **Engine load / ANE failure** → surface error. *(Historical: this line originally anticipated
  a WhisperKit GPU↔CPU compute-unit fallback knob. The retired engine's fallback concept doesn't
  apply to the current one: `ParakeetModels::load` assigns compute units per component at load
  time — `CpuOnly` for `Preprocessor`/`ParakeetDecoder`/`RNNTJoint`, `CpuAndNeuralEngine` for
  `ParakeetEncoder_15s` — as a fixed property of each `.mlmodelc`'s shape flexibility (see
  ADR-014), not a runtime-selectable fallback.)*
- **CapsLock capture unavailable** (no Accessibility/HID permission) → prompt for permission; allow
  reconfiguring to a conventional chord (ADR-007).
- **Model-download failures** (ADR-020) → network failure, hash mismatch, or insufficient disk
  space during `vuho-model-fetch::download` all map to `ModelStatus::Failed { message }`,
  surfaced in the readiness window (ADR-020's generalization of this ADR-016 gate) with a Retry
  button that re-issues the same download. A partial download lives at `<dir>.partial` and is
  never promoted to `<dir>` — the rename only happens after `Full` verification against
  `models.lock.json` succeeds — so a crash mid-download leaves `availability()` reporting
  `Missing`, plus a leftover `.partial`. `download()` removes that leftover `.partial` outright
  before the next attempt's transfer, rather than handing it to `hf-hub` to "resume": `hf-hub`
  1.0's `local_dir` mode skips any destination file that merely exists, with no size/hash check,
  so a truncated leftover would otherwise be silently treated as already-downloaded and fail
  verification identically on every retry. Never a corrupt `Ready`.

### ADR-013 — Rust owns the audio path; `vuho-audio` reinstated

**Status:** Accepted. Supersedes the mic-ownership consequence of ADR-001 and the
audio-path deletion in ADR-010.

**Decision:** With no engine left that owns the microphone internally (WhisperKit is gone —
ADR-014), Rust owns audio capture end-to-end via a **reinstated** `vuho-audio` crate. (ADR-010
deleted a predecessor crate of the same name and purpose; this is not a resurrection of old
code but a fresh implementation earning its place back on its own merits, once the premise
that justified deleting it — "WhisperKit owns the mic" — no longer held.)

- A dedicated `"vuho-audio-capture"` thread owns the `!Send` `cpal::Stream` for its entire
  lifecycle — build, `play()`, pump, drop — all on that one thread (CONSTITUTION rule 1: one
  owner per resource). The realtime audio callback does the minimum possible: convert to
  `f32` if needed, push into an `rtrb::Producer` ring buffer, and compute a block RMS into an
  `AtomicU32` (via `f32::to_bits`) for the waveform — no allocation, no resampling, nothing
  that can block or jitter on the realtime thread.
- The pump loop (same thread) drains the `rtrb::Consumer`, downmixes N channels to mono,
  feeds `rubato::FftFixedIn` to resample to 16 kHz (passthrough if the device is already
  16 kHz), and forwards fixed chunks over a bounded `crossbeam_channel` to the engine.
- `CaptureHandle::stop()` sets an `AtomicBool` and joins the thread (CONSTITUTION rule 9: the
  stopper owns the stop signal) — the thread observes the flag, drops the `cpal::Stream` on
  itself, flushes the resampler tail, and closes the chunk channel as the end-of-audio signal.
- **The waveform is now real, not cosmetic** (reverses the ADR-001 consequence):
  `CaptureHandle::level_rms()` is genuine per-block RMS of captured audio, not a
  streaming-update-driven animation. The GPUI overlay layer still applies decay/jitter for
  visual smoothing (see `crates/vuho-ui/src/overlay.rs`), but the input signal underneath it
  is real audio energy.
- **Device selection** stays name-based (unchanged decision from ADR-001, moved implementation):
  `cpal::default_host().input_devices()` filtered by device description name; an unresolved
  configured name falls back to the system default input device with a `log::warn!`, mirroring
  the old Swift-side behavior's spirit without a `DeviceID`-vs-name instability concern (cpal
  resolves fresh from the name every session start, no cached ID to go stale).
- **Mic permission is now Rust-side**, not Swift-side: `vuho_audio::permission` queries
  `AVCaptureDevice::authorizationStatusForMediaType` directly via `objc2-av-foundation` (see
  ADR-012's amendment).

**The "live handle means audio flowing" invariant is preserved, in-process.** ADR-001 needed a
`StartGate` specifically because Rust could only trust what an external Swift process *claimed*
over an FFI boundary that could lie by omission. That specific problem — a boundary that can't
be introspected — no longer exists (there is no boundary), but the invariant itself is still
worth keeping honest: `vuho_audio::start_capture` blocks (via a `bounded(1)` handshake channel,
≤2s) until the capture thread has actually called `cpal::Stream::play()` successfully, and
returns `Err` on any build/play failure or on timeout rather than handing back a handle that
might not really be capturing. A non-error `CaptureHandle` means the stream really started.

**Consequences:**
- `cpal`, `rubato`, `rtrb` are dependencies again (ADR-010 reversed on this point).
- `crates/vuho-stt-engine` depends on `vuho-audio` for both capture and device
  enumeration/permission — `list_input_devices()`/`request_mic_permission()` (frozen call-site
  signatures) now delegate to `vuho_audio::list_input_device_names()` /
  `vuho_audio::permission`, mapping `AudioError` → `EngineError`.
- The ort static-link gate in `scripts/bundle-macos.sh` (`otool -L … | grep -viE
  '/usr/lib|/System' | grep -q dylib` must find nothing) also covers `vuho-audio`'s
  transitive deps — cpal itself links only system CoreAudio frameworks, no bundled dylib.

**Rejected alternatives:** keeping audio ownership on the Swift side is no longer available as
an option — there is no Swift left in the project (ADR-014). Pushing raw audio across an FFI
boundary into a custom `AudioProcessing` conformer (ADR-001's rejected alternative (a)) is now
moot for the same reason.

### ADR-014 — Native CoreML via `objc2-core-ml` for ASR; `ort` retained solely for VAD

**Status:** Accepted. Supersedes ADR-001 (engine-side mic ownership), ADR-003 (WhisperKit
adapter naming), ADR-005 (Swift build/FFI mechanics). *(Amended by ADR-024: CoreML is the macOS
backend only; on Linux `ort` also runs the Parakeet ASR model, so "solely for VAD" holds on macOS
alone.)*

**Decision:** Speech recognition runs entirely in-process via native CoreML
(`objc2-core-ml`), loading `.mlmodelc` bundles directly with
`MLModel::modelWithContentsOfURL_configuration_error` — no Swift package, no dylib, no
`libloading`, no C ABI boundary of any kind. `.mlmodelc` directories load without a compile
step, including `ParakeetDecoder.mlmodelc`, which has **no `metadata.json`** — its interface is
read from `model.mil` instead, so `CoreMlModel::load` cannot require `metadata.json` to be
present.

**Ground truth: the model set actually shipped** (extracted from the `.mlmodelc` files
themselves — this is the fixed-15-second pipeline variant, **not** FluidAudio's split
`JointDecision` variant, which bakes argmax into the model and returns `token_id`/`duration`
directly):

| Model | Inputs | Outputs |
|---|---|---|
| `Preprocessor.mlmodelc` | `audio_signal` f32 `[1,240000]` (15 s @ 16 kHz, zero-padded), `audio_length` i32 `[1]` | `mel` f32 `[1,128,1501]`, `mel_length` i32 `[1]` |
| `ParakeetEncoder_15s.mlmodelc` | `audio_signal` f32 `[1,128,1501]` (the mel), `length` i32 `[1]` | `encoder_output` f32 `[1,188,1024]`, `encoder_output_length` i32 `[1]` |
| `ParakeetDecoder.mlmodelc` | `targets` i32 `[1,1]`, `target_lengths` i32 `[1]`=1, `h_in`/`c_in` f32 `[2,1,640]` | `decoder_output` f32 `[1,1,640]`, `h_out`/`c_out` f32 `[2,1,640]` |
| `RNNTJoint.mlmodelc` | `encoder_outputs` f32 `[1,1,1024]` (**one** frame), `decoder_outputs` f32 `[1,1,640]` — **no `encoder_length` input**, despite early planning notes assuming one | `logits` f32, 8198 elements |
| `parakeet_v3_vocab.json` | — | 8192 entries, ids 0–8191; blank id 8192 is **not** in the file |

`8198 = 8193 token logits (8192 vocab + blank@8192) + 5 duration logits`; duration = argmax
index directly (no lookup table). `RNNTJoint`'s `logits` output is actually **post-softmax
log-probabilities, not raw logits** — immaterial for greedy argmax decoding (argmax is
invariant under the monotonic log-softmax transform), but worth recording accurately since
"raw logits" was the working assumption during planning.

**Compute-unit assignment is a load-time, per-component decision, not a runtime fallback**
(verified against each bundle's actual `model.mil` signature, not just a summary table):
`Preprocessor` is `CPUOnly` (framing/FFT/mel-filterbank — all CPU ops, matching FluidAudio's
own choice); `ParakeetEncoder_15s` is `CPUAndNeuralEngine` (its inputs are **fixed** shape, so
the ANE can compile one plan — this is the one dispatch decision that actually matters for
performance); `ParakeetDecoder` and `RNNTJoint` are `CPUOnly` because both declare
`RangeDims`-flexible inputs, and loading either with the ANE enabled fails at *prediction*
time with a CoreML E5RT validation error inside the LSTM's `initial_h` shape check (the
compiled ANE plan locks onto the `RangeDims` ceiling instead of the actual per-step shape run
against it). These are small per-frame ops, so CPU-only for them is not a meaningful latency
cost.

**Why `ort`/ONNX Runtime cannot reach the ANE for this workload:** ORT's execution providers
that can dispatch to the Neural Engine need static shapes end-to-end; this model's per-window
mel-frame-count and per-step decoder-target dimensions don't freeze the way CoreML's own
compiler freezes them for the fixed-15s variant, so an ORT path here would fall back to CPU —
the entire reason to prefer native `objc2-core-ml` for the ASR path over `ort`, despite `ort`
already being a dependency (for VAD, see below) and therefore the path of least new surface
area. `ort` is retained **solely for VAD** (the `voice_activity_detector` crate, which embeds
Silero v5 and cannot load external weights), statically linked — verified by the
`scripts/bundle-macos.sh` gate (`otool -L "$APP/Contents/MacOS/vuho" | grep -viE
'/usr/lib|/System' | grep -q dylib` must find nothing). `models/silero-vad/` (fetched fp16
ONNX via `fetch-model.sh`) is provisioned on disk but **not loaded by the app today** — it
exists only as a placeholder for a future direct-`ort` Silero v6 swap, and is deliberately
**not** copied into the `.app` bundle by `bundle-macos.sh`.

**Hard-won lesson: pass `CoreML` model outputs straight through, never extract-and-rebuild.**
The single costliest bug of this rewrite was in `run_encoder`: the `Preprocessor`'s `mel`
output was extracted to a `Vec<f32>` and rebuilt into a fresh `MLMultiArray` before being fed
to the encoder. That round trip silently corrupted the mel content — for reasons never fully
isolated, since the rebuilt array's own strides checked out as standard row-major contiguous —
enough that the joint network only ever saw what looked like near-silence, which for a long
time looked exactly like a defective model or a decode-algorithm bug. It was neither. The
diagnostic method that actually found it was **golden-reference diffing**: an independent
Swift/CoreML script running the same four `.mlmodelc` files standalone, compared frame-for-frame
against the Rust path (`mel_length`, `encoder_output_length`, `encoder_output` mean/max, and
frame-0 joint logits, all to floating-point tolerance). The fix was to stop rebuilding the
array at all — pass the `Preprocessor`'s own `MLMultiArray` straight into the encoder call, as
CoreML's own API is designed for — which sidesteps the question of whether a manual
reserialization correctly accounts for the *model's* returned strides, rather than trying to
answer it. This was the original incident behind the PR4 gate; it is resolved.

**`Send`/`Sync` boundary:** a single documented newtype, `coreml::SendModel`, carries
`unsafe impl Send + Sync` for a loaded model set — justified because Apple documents `MLModel`
prediction as thread-safe, and because the one piece of interior-mutable state each backend
holds (`padded`) is a `Mutex<Vec<f32>>`, so concurrent `&self` access blocks rather than races.

> **Amended by ADR-022 — corrected on both counts.**
>
> *There are now two `unsafe impl` pairs, not one.* `SendModel<ParakeetModels>` was joined by
> `SendModel<CanaryModels>` when the second backend landed (`coreml.rs`). A blanket
> `unsafe impl<T> Send/Sync for SendModel<T>` is still **refused**: it would let any future `T`
> — including one holding non-thread-safe, non-`CoreML` state — become `Send`/`Sync` for free
> just by being wrapped here, silently widening this crate's one unsafe-impl invariant to types
> it was never audited against. The price of that refusal is that a generic wrapper cannot
> derive thread-safety, so `StreamingEngine<M>` carries `where SendModel<M>: Send + Sync`
> explicitly. That is the intended cost, not an oversight.
>
> *Amended by ADR-023: three pairs.* `SendModel<VozModels>` joined the other two, again written
> out per concrete type; the blanket impl is still refused for the same reason.
>
> *The original justification above was stale.* It said the impl was justified partly "because
> every caller in `parakeet/models.rs` serializes predictions onto one thread per session".
> `coreml.rs`'s own SAFETY note says the opposite, and is the accurate one: since the `Mutex`
> landed, the impl does **not** depend on that convention. A `Sync` type has to be sound under
> *any* concurrent access the type system permits, not only the access pattern today's callers
> happen to use. The sentence above is corrected accordingly.

**Consequences:**
- Zero Swift, zero FFI, zero `libloading` anywhere in the project (retires ADR-003's "WhisperKit
  adapter" framing and ADR-005's build mechanics in their entirety).
- `objc2-core-ml`, `objc2-av-foundation`, `block2`, `half` join the `objc2` family already
  mandated by CONSTITUTION rule 7.
- `cargo build` needs no Swift toolchain at all — `build.rs` for `vuho-stt-engine` no longer
  shells out to `swift build`.

### ADR-015 — Sliding-window streaming + token dedup

**Status:** Accepted — batch windowing + dedup **and** the live streaming session are shipped
(the `test-stt-ffi` gate and the non-ignored file-driven streaming test exercise them
end-to-end).

**Decision (shipped — batch path):** Audio is processed in a **15.0 s sliding window**
(`WINDOW_SAMPLES = 240 000` samples @ 16 kHz — exactly 15 s, not 14.96 s) with a **2.0 s
overlap** (`OVERLAP_SAMPLES = 32 000` samples = 25 encoder frames @ 80 ms/frame) and a 13 s
advance per window (`ADVANCE = WINDOW_SAMPLES − OVERLAP_SAMPLES`). The final window is
**end-aligned**: `start = total_len.saturating_sub(WINDOW_SAMPLES)`, floored to a frame
multiple, mirroring FluidAudio's last-chunk warmup behavior, when the remaining audio doesn't
fill a full advance step.

Decoder LSTM state is **fresh per window** (a zeroed state via `DecoderState::zeroed()` on
macOS, or the ONNX backend's zeroed `h`/`c`, for every window and for every partial re-inference of
the open window). This deliberately **rejects** the original
plan's carry-across-windows algorithm: FluidAudio's own `ChunkProcessor` decodes chunks in
parallel tasks with fresh state per chunk — cross-window continuity comes entirely from the
2 s **audio** overlap plus seam merging, never from carrying LSTM state. Carrying state was
the root cause of a characterized blank-lock bug (a mid-sentence LSTM prime mismatches the
next window's independently-computed encoder output, and since blank never steps the LSTM,
the mismatch never self-corrects — the window can stay blank for its entire 15 s span).
Within one window's greedy decode loop, the LSTM steps **only on non-blank emissions**.

Overlap dedup (`stream::merge::merge`) matches at **word granularity**, not token IDs: two
independently-decoded windows routinely pick different subword splits for the same word
("▁a"+"sk" vs "▁as"+"k") and disagree on seam-word capitalization/trailing punctuation, so
tokens are grouped into words via the vocab's word-boundary information (`Vocab::piece_info`),
compared case-folded and edge-punctuation-stripped, and the longest contiguous word run inside
the physical overlap region anchors the splice. `merge` returns `MergeOutcome
{ keep_committed, append }` — it may **truncate `committed` at the seam** to prefer the fresh
decode's boundary word, because the committed copy can carry an artifact (e.g. a stray
terminal period from a window that ended mid-phrase) that the fresh decode, with more trailing
context, does not.

> **Amended by ADR-024 — the decode loop takes a `TdtStep`, not a `StepModel`.** The old
> `StepModel { decode, joint }` assumed a separate prediction network and joint. The Linux ONNX
> export fuses them into one graph, so the loop is now generic over `TdtStep { type State; start;
> score; accept }`: `score` yields the joint's output for the next frame and never advances the
> prediction network; `accept` advances it and is called on non-blank emissions only (blank
> frames call `score` alone, preserving "the LSTM steps only on non-blank emissions"). CoreML
> primes the decoder with BLANK in `start`, runs the joint in `score` and the decoder in `accept`,
> which is the same call sequence as before; ONNX runs the fused graph in `score`, parks the new
> `h`/`c`, and commits them in `accept`. `DecoderState` (`{h, c, dec_out}`, `zeroed()`, no
> `new()`/`last_token`, `dec_out` not optional) is `pub(crate)` and macOS-only.

**Partial-transcript mapping (design decision, wiring is the in-progress part):**
`DictationEvent::PartialTranscript { current_text, unconfirmed_text }` is produced once by the
STT layer — `current_text` from the committed token sequence, `unconfirmed_text` from the open
window's freshly re-decoded (not yet committed) tokens — so the pipeline and UI never re-derive
the split themselves (CONSTITUTION rule 2). Open item: `vuho-ui/src/overlay.rs`'s
`split_transcript` still re-derives this at the UI layer today from the *batch*-era event shape,
which predates this ADR.

**Resolved — the cross-window continuity gap:** the once-`#[ignore]`d
`crates/vuho-stt-engine/tests/batch_multiwindow.rs` (`jfk.wav` ×3, ≈33 s, three windows) now
runs un-ignored and passes with no dropped or duplicated content at the seams. The fix was
the fresh-per-window decoder state above plus the word-granularity merge — **not**
FluidAudio's `TdtFrameNavigation` `initial_t`/`contextFrameAdjustment` navigation, which an
implementation attempt proved orthogonal to this bug (each batch window computes its own
independent encoder output at local frame 0; the windows overlap in audio, not in a shared
frame-index space).

**Shipped — the live streaming session** (`stream/session.rs`): `start_stream` prechecks mic
permission (`Denied`/`Restricted` → `EngineError::MicPermissionDenied` synchronously), starts
`vuho-audio` capture, and spawns the `"vuho-stt-session"` thread; `stop_stream` takes the
single `SessionHandle` owner, sets the stop flag, joins, and returns the final
`TranscriptionResult` (end-aligned final window over the tail). The loop: accumulates 16 kHz
chunks, VAD-gates re-inference (silence costs zero ANE work), emits `Activity` every ~50 ms
from capture RMS, re-infers the open window at an adaptive ≥1 s cadence from a fresh
(zeroed) decoder state, promotes fresh→committed on a ≥800 ms VAD endpoint without advancing the
window, and commits/advances at the 240 000-sample window boundary. The session loop is a
free function over an `AudioSource` seam and a chunk `Receiver`, so a non-ignored, model-gated
test drives it with `jfk.wav` in 100 ms chunks and asserts a `PartialTranscript` precedes the
final result. The engine emits only `PartialTranscript`/`Activity`/`Error`;
`SessionStarted`/`SessionCompleted` remain the pipeline's to emit.

### ADR-016 — Startup preflight permission gate (replaces reactive/stacked prompting)

**Status:** Accepted.

**Problem:** `make run` (`package` → ad-hoc codesign → `open Vuho.app`) showed **two**
Accessibility dialogs back-to-back even when Accessibility was already granted for Vuho.
Permissions were only discovered reactively, deep inside startup: `wire_production` →
`start_hotkey` → `HotkeyListener::start()` checked `sys::is_accessibility_trusted()` and
returned `Err`; on that `Err`, `permissions::prompt_accessibility()` fired the native
Accessibility dialog *and* an unconditional custom `NSAlert`, stacking both every time. Ad-hoc
signing (`--sign -`) makes this path hit on every single `make run`: each rebuild is a new
binary identity to TCC, so a grant that looks "already allowed" in System Settings doesn't
apply to the freshly-signed binary.

**Decision:** Check every required grant *before* doing any real work. `crates/vuho-ui/src/main.rs`
calls `permission_gate::missing_permissions()` immediately after the accessory activation
policy is set, before the overlay window or `wire_production` are created. If anything is
missing, `permission_gate::open_gate_window` shows **one** window listing exactly what's
missing, with one "Allow …" button per permission, and `main()`'s top-level closure returns —
no overlay, no model warmup, no hotkey start until the user grants everything and relaunches.
When nothing is missing, execution falls straight through to the unchanged production path with
zero dialogs. This also means the ~490 MB model's ANE warmup never starts until every
permission is confirmed, instead of the wasted load that happened today whenever Accessibility
was missing.

**The three checked permissions**, each with a pure (non-prompting) check for the gate's initial
scan and poll loop, plus a fire-and-forget "request" action for the gate's "Allow …" button:
- **Accessibility** — `vuho_os_integration::accessibility_trusted()` (wraps `AXIsProcessTrusted`).
- **Input Monitoring** — `vuho_os_integration::input_monitoring_trusted()`, new: `sys.rs` adds an
  `IOKit` extern block for `IOHIDCheckAccess`/`IOHIDRequestAccess`
  (`kIOHIDRequestTypeListenEvent`). `IOHIDCheckAccess` itself never prompts — only
  `IOHIDRequestAccess` does — which is what keeps the gate's initial all-granted check
  dialog-free.
- **Microphone** — `vuho_stt_engine::mic_permission_granted()`, a new pure sibling to the
  existing `request_mic_permission()` (which has the side effect of firing the native prompt on
  `NotDetermined`); delegates to `vuho_audio::mic_authorization_status()`.

**Self-relaunch requirement:** `CGEventTapCreate`'s documented behavior is that a live
Accessibility grant doesn't retroactively arm an already-created tap — a fresh process is
required (see the existing comment on `prompt_accessibility_trust`). Once every permission is
granted, the gate window's poll loop swaps its content for a single "Relaunch Vuho" button,
which re-execs `std::env::current_exe()` via `std::process::Command::spawn()` then
`std::process::exit(0)` — only exiting if the spawn actually succeeded, so a failed relaunch
doesn't strand the user with no window at all. This works identically for `cargo run`'s raw
binary and the packaged `.app`'s binary.

**Empirical deviation from the original plan:** the plan's straw-man for `HotkeyListener::start()`
was to hard-fail (`Err(OsError::Hotkey)`) whenever *either* Accessibility *or* Input Monitoring
was missing. A throwaway standalone probe binary calling
`IOHIDCheckAccess(kIOHIDRequestTypeListenEvent)` on the development machine — a machine whose
already-installed, ad-hoc-signed `Vuho.app` has Accessibility granted and a working CapsLock
hotkey, but where Input Monitoring had never been explicitly granted to anything — read `Denied`.
(TCC grants are scoped per code signature; a fresh, never-launched probe binary cannot directly
read another process's grant, and reading the system TCC database to check `Vuho.app`'s own
entry directly was not permitted in this environment — but a `Denied` result from *any* freshly
built, never-granted binary on this machine is the same result a freshly rebuilt `Vuho.app`
would get today, given ad-hoc signing resets grants on every rebuild, which is precisely the
scenario this ADR's gate exists to handle cleanly.) Hard-failing `start()` on that condition
would have regressed a setup that works today into a permanent gate. `HotkeyListener::start()` therefore
keeps Accessibility as its only hard gate; a missing Input Monitoring grant is logged as a
warning, not a hard failure. The preflight gate window still lists and offers to request Input
Monitoring regardless (all three permissions are always checked and offered there) — only the
hotkey listener's own hard-fail condition is narrowed.

**Consequences:**
- `permissions::prompt_accessibility()` drops its redundant `NSAlert` entirely (now just
  `vuho_os_integration::prompt_accessibility_trust()`), and the now-unused
  `ACCESSIBILITY_SETTINGS_URL` constant is removed with it. It remains as a defensive fallback
  for the two reactive call sites where a grant is revoked **mid-session**
  (`start_hotkey`'s error branch, `settings_window.rs`'s `select_hotkey` error branch) — a single
  native dialog (or none, if still trusted) there too.
- Ad-hoc rebuild signatures still reset TCC grants on every `make run` in local dev — the gate
  doesn't remove that cost, it makes each reset a single clean "one window, one click per
  permission, one relaunch" flow instead of stacked dialogs. `SIGN_ID` (`scripts/package.sh`)
  remains the only way to avoid the re-grant entirely across rebuilds.
- `--features demo` skips the gate entirely (cfg-gated at the `mod permission_gate;` declaration
  and the call site in `main()`), matching demo mode's existing `#[cfg(not(feature = "demo"))]`
  gating of hotkey/permission code — demo mode has no mic/hotkey/permissions involved.

**Denied-state handling (amendment):** the original gate's "Allow …" button always called each
permission's native `request()` prompt. macOS only actually shows that prompt when the grant is
still *NotDetermined* — once a grant is explicitly **Denied** (the user said no, or an MDM policy
blocked it), `IOHIDRequestAccess`/`request_mic_access_async` are silent no-ops and the user was
stuck in the gate with a button that visibly did nothing. The gate now models each permission's OS
status as a tri-state `Access { Granted, Promptable, Denied }` (CONSTITUTION rule 2 — data, not an
inferred bool) instead of `is_granted() -> bool`:
- **Microphone** (`AVFoundation`) and **Input Monitoring** (`IOHIDCheckAccess`, which already
  returns a tri-state `IOHIDAccessType` that the original bool wrapper threw away) both expose
  their real three-way status, mapped to `Access` by pure, unit-tested functions
  (`mic_access`, `input_monitoring_to_access` in `permission_gate.rs`).
- **Accessibility** is an OS-level asymmetry, not a shortcut taken here: `AXIsProcessTrusted` is a
  plain bool with no NotDetermined-vs-Denied distinction, so `accessibility_access` can only ever
  report `Granted` or `Promptable`. Its "Allow Accessibility" button therefore always re-fires
  `AXIsProcessTrustedWithOptions`, whose own native dialog already carries an "Open System
  Settings…" button when the grant was previously denied — the OS handles that case natively for
  this one permission.
- A row showing `Access::Denied` (Microphone/Input Monitoring only) renders an "Open System
  Settings" button instead of "Allow …", deep-linking straight to that permission's pane via
  `NSWorkspace` (`permissions::open_url`, made `pub(crate)` and reused rather than duplicated —
  CONSTITUTION rule 26). All three settings-pane URLs live in one place, `permissions.rs`:
  `MICROPHONE_SETTINGS_URL` (pre-existing, also used by `show_microphone_denied`),
  `ACCESSIBILITY_SETTINGS_URL` (re-added — it was removed as unused when this ADR first shipped,
  since nothing consumed it until this amendment), and `INPUT_MONITORING_SETTINGS_URL` (new,
  `Privacy_ListenEvent` — the Input Monitoring TCC service key found in
  `Security.prefPane`'s `PrivacyTCCServices.plist`; there is no scriptable UI element to derive
  this anchor from the way Microphone/Accessibility's anchors can be, so it is confirmed against
  public macOS deep-link references rather than driven end-to-end in this environment).

### ADR-017 — LLM-based transcript cleanup (Candle + LFM2.5-1.2B, Q6_K, Metal)

**Status:** Reverted. The LLM cleanup experiment was abandoned due to poor quality — hallucinations,
over-aggressive paraphrasing, and translation of unsupported languages. The rule-based
`vuho-postprocess` crate was restored in its place.

**History:** ADR-017 was originally accepted as a deliberate reversal of the project's
"no LLM" principle (`CLAUDE.md` point 3). It fully replaced the rule-based `vuho-postprocess`
crate with an on-device LLM — **LFM2.5-1.2B-Instruct** (`LiquidAI/LFM2.5-1.2B-Instruct-GGUF`,
quantized **Q6_K**, ~918 MiB) — via **Candle** (`candle-core`/`candle-transformers`'s
`quantized_lfm2` module, pure Rust, Metal backend). The `TextCleaner` trait lived in
`vuho-domain`, `vuho-cleanup` owned Candle, and a `CleanupWorker` thread ran post-process
off the command thread (ADR-017 / Bug 2 fix). The cleanup model was provisioned by
`fetch-model.sh lfm2` and bundled into `Contents/Resources/` at package time.

**Reversal rationale:** The LLM produced unacceptable output — hallucinating content, translating
unsupported languages instead of passing them through, and paraphrasing rather than cleaning.
The rule-based `vuho-postprocess` (filler removal, spacing normalization, newline collapse) was
restored. The `vuho-cleanup` crate, `TextCleaner` trait, `CleanupWorker` thread, `Processing`
event, and all Candle/CleanupModel dependencies were removed. The pipeline's `emit_result`
now calls `vuho_postprocess::postprocess` inline, the same thread that performs clipboard
write + ⌘V injection.

---

### ADR-018 — `PartialTranscript` carries producer-supplied `confirmed_text`/`unconfirmed_text`

**Status:** Accepted. Closes CONSTITUTION rule 2 ("no re-derivation of producer state in a
consumer") against a concrete violation that existed in the domain event shape itself, not just
in one call site.

**Decision:** `DictationEvent::PartialTranscript` carries two producer-owned `String` fields,
`confirmed_text` and `unconfirmed_text`, replacing the old two-field shape
`{ current_text, unconfirmed_text }` where `current_text` was the *whole* transcript
(confirmed + unconfirmed concatenated) and the UI had to reconstruct the confirmed-only prefix
itself via `current_text.strip_suffix(&unconfirmed_text)` — a re-derivation that silently broke
whenever the unconfirmed tail wasn't a literal suffix of the whole string (e.g. after the
seam-merge logic in ADR-015 rewrites a boundary word). `vuho-stt-engine`'s streaming
`Accumulator` (`stream/session.rs`) already computes both halves internally to drive the VAD/seam
logic; this ADR just stops throwing that split away before it reaches the domain event.

**Consequences:**
- `vuho-ui`'s `OverlayModel::handle_event` assigns both fields verbatim
  (`self.confirmed_text = SharedString::from(confirmed_text)`, same for `unconfirmed_text`) — zero
  string slicing, zero suffix-stripping, in the overlay. Falsifiable by grep: no `strip_suffix` or
  manual byte-index slicing remains anywhere in `vuho-ui/src` touching transcript text.
- Every event-construction call site across the workspace (`vuho-stt-engine`'s partial/commit/final
  emit points, test fixtures in `vuho-dictation`/`vuho-ui`) was updated to supply both fields
  explicitly — there is no default or derived value; a caller that doesn't know its confirmed text
  cannot construct the event with only the whole string.
- `DictationEvent`, `ErrorKind`, and `InjectionOutcome` all gained `#[non_exhaustive]` as part of
  the same domain-hardening pass (WP6) — later found (final review) to have the opposite of the
  intended effect: `#[non_exhaustive]` is for enums whose variants a crate's *external* consumers
  cannot exhaustively enumerate, and it works by *forcing* every downstream `match` to carry a
  wildcard arm, so a variant this crate adds later is silently caught by that wildcard instead of
  producing a compile error. Every consumer of these three enums lives inside this workspace, so
  the attribute was removed: an exhaustive `match` with no wildcard arm (`vuho-ui`'s `event_loop.rs`
  and `overlay.rs`) is what actually makes a future variant a compile error at every call site,
  which is what this consequence always intended to describe.

**Rejected alternatives:** keeping `current_text` as a third, redundant field alongside the two
producer-supplied halves (concatenation is trivial for a consumer that wants the whole string,
and a third field that must always agree with the other two is exactly the kind of duplicated,
driftable state CONSTITUTION rule 2 exists to eliminate) — rejected unless a real consumer needs
the concatenation, which none currently does.

---

### ADR-019 — Model manifest: one file, one crate, is the chokepoint for model identity + paths

**Status:** Accepted. Closes CONSTITUTION rule 26 ("one chokepoint, not two near-identical
copies") against a concrete instance: the Parakeet-TDT model name, its `CoreML` component list,
the cleanup model's name/assets, and the bundle ID (`tech.iurii.vuho`) were each duplicated
across `vuho-stt-engine`, `vuho-cleanup`, and four provisioning/packaging shell scripts
(`fetch-model.sh`, `bundle-macos.sh`, `package.sh`, `verify-app.sh`), kept in sync only by
"MUST match" comments a human had to notice and honor by hand. *(Corrected below: `vuho-cleanup`
was deleted when ADR-017's LLM cleanup experiment was reverted, so the `CleanupManifest`
accessor this ADR originally added no longer exists, and `resolve_model_folder`'s sole caller
today is `vuho-stt-engine`. The chokepoint decision this ADR records is unaffected — it just has
one caller instead of two now.)*

**Decision:** `models.manifest.json` (repo root) is the single source of truth for the
Parakeet-TDT model's upstream repo, pinned revision, component/asset file lists (asset roles are
**named fields** — not positional array entries, so no consumer can silently couple to array
ordering), directory name, override env-var names, and the macOS bundle ID; it also carries the
Silero VAD provisioning metadata `fetch-model.sh` uses. A new std-only crate, `vuho-model-paths`,
`include_str!`s the manifest at compile time, exposes typed accessors (`Manifest`, `SttManifest`,
`SileroManifest`, `ModelSpec`), and owns `resolve_model_folder` — the **one** copy of the env-var
→ `.app` bundle `Contents/Resources` → workspace-relative `models/` fallback chain. At the time
this ADR was accepted, that resolver replaced near-verbatim duplicates in
`vuho-stt-engine::resolve_model_folder` and `vuho-cleanup::resolve_cleanup_model_folder`
(including their private `non_empty_env`/`bundle_resources_dir`/`dev_model_dir` helpers); the
`vuho-cleanup` side no longer exists (see the status note above). The parsed manifest is cached
in a `OnceLock<Result<Manifest, serde_json::Error>>` — the `Result` is stored, not just the `Ok`
value, so a malformed manifest can never poison the lock into a permanently-unusable state
(CONSTITUTION rule 17); the caller-visible panic happens on every access via `.expect(...)`, not
just the first.

The four shell scripts read the same `models.manifest.json` at runtime through a new shared
`scripts/manifest-lib.sh` (`python3 -c` one-liners against the manifest, the same technique
`fetch-model.sh` already used before this ADR) instead of each hardcoding the same strings —
renaming a component in the manifest now breaks the Rust build (a resolver that can't find the
renamed file) **and** every script that provisions/packages/verifies it, loudly, in the same
place a human would look first.

**Consequences:**
- `vuho-stt-engine` depends on `vuho-model-paths`; its own `resolve_model_folder` function is a
  thin wrapper that builds a `ModelSpec` from the manifest and delegates. *(`vuho-cleanup` and
  its `resolve_cleanup_model_folder` no longer exist, per the status note above — at the time
  this ADR was accepted there were two such callers.)*
- Zero model names, revisions, component lists, or the bundle ID remain as literals anywhere in
  Rust source or the four scripts outside `models.manifest.json` itself (WP12's grep-falsifiable
  check).
- `vuho-model-paths` is deliberately std-only (`serde`/`serde_json` only) so it builds on any
  host, keeping the macOS-only boundary exactly at its two callers, not widening it.

**Rejected alternatives:** a build-time code-generation step (`build.rs` emitting Rust constants
from the manifest) — rejected as unnecessary indirection; `include_str!` + `serde_json` at
first-use is simpler, has no build-script maintenance burden, and the manifest is small enough
that runtime parsing cost is immaterial (measured: parsed once per process via the `OnceLock`,
not per call).

> **Amended by ADR-022 — the manifest holds N models, keyed by id, with named asset roles.**
>
> `stt` no longer describes one model. It carries `default_model`, the two env-var names, and a
> `models` map keyed by model id (`parakeet-tdt-0.6b-v3`, `canary-1b-v2`), each entry holding
> `display_name`, `backend`, `repo`, `revision`, `dir_name`, `min_macos`, and `assets`.
> *(`min_macos` was replaced by `requires` in ADR-024, see below.)*
> `models.lock.json` mirrors that shape (`schema_version: 2`, `models` keyed by the same ids),
> and `vuho-model-paths`'s invariant tests assert the two id sets are identical and that
> `default_model` names a model that exists.
>
> **`assets` is a named-role map, not a positional `components` array — and that closes a real
> violation of this ADR rather than restating it.** While the manifest listed components
> positionally, `parakeet/models.rs` hardcoded all five component filenames as `join()`
> literals; `validate_model_layout` read the manifest. Two lists, no test tying them together.
> The roles (`preprocessor`, `encoder`, `decoder`, `joint`, `projection`, `vocab`) give a
> backend a way to *ask* for a file instead of naming one, through the single chokepoint
> `vuho_stt_engine::asset_path(model_id, role, dir)`. Filenames now exist in exactly one place,
> and the ADR's grep-falsifiable rule holds against the backends themselves.
> `SttModel::components()` (the sorted `assets` values) remains the one list existence checks
> and download allow-patterns derive from.
>
> **Amended by ADR-023 — a third model, two more roles.** `models` now also holds `voz`
> (`backend: "voz_tdt"`), and the role list above is no longer exhaustive: `embedding`
> (`embedding.f16`) and `meta` (`meta.json`) joined `preprocessor`, `encoder`, `decoder`,
> `joint`, `projection` and `vocab`. `voz` has no `joint` because the joint is fused into its
> decoder. The invariant tests (same id sets in manifest and lock, `default_model` exists) cover
> it unchanged.
>
> **`silero` deliberately keeps its `components` array.** It is provisioned by
> `scripts/fetch-model.sh` only, has no Rust asset-role consumer, and no backend ever resolves a
> role against it — a role map there would be ceremony with no chokepoint behind it.

> **Amended by ADR-024 — the manifest is platform-aware.** Each model carries `requires`
> (`{"os":"macos","min_version":"15.0"}` or `{"os":"linux"}`) in place of `min_macos`, parsed into
> `vuho_model_paths::Requires`/`MacosVersion` at deserialize, so a malformed floor fails when the
> manifest loads. `default_model` is an object keyed by OS (`macos`: `parakeet-tdt-0.6b-v3`,
> `linux`: `parakeet-tdt-0.6b-v3-onnx`) and `SttManifest::default_model()` returns the host's.
> `Os` and `HOST_OS` are the one OS-identity chokepoint for the data crates. The user-data models
> directory on Linux is `$XDG_DATA_HOME/vuho/models`, else `~/.local/share/vuho/models`; the
> `.app` bundle candidate exists on macOS only. `vuho-model-fetch` reports
> `Support { Supported, NeedsMacos(version), OtherOs(os) }` instead of `supported_on_this_os:
> bool`.

### ADR-020 — The model is a user resource, provisioned once, verified against a repo-pinned lock

**Status:** Accepted. Supersedes ADR-008.

**Problem:** ADR-008's "bundle the model, no download ever" pins the Parakeet-TDT CoreML model
(~474 MB) inside `Contents/Resources/`, so `Vuho.app` is 504 MB. That is incompatible with
Homebrew cask distribution — a cask artifact is expected to be a thin download, not half a
gigabyte, and users installing via `brew install --cask` should not pay for a model they may
never launch the app to use. There are no Vuho releases today, and this bundle size is why: a
504 MB GitHub release asset for a private, low-traffic app is the wrong shape for the distribution
path the project actually wants (`brew install --cask vuho`).

**Decision:** The `.app` becomes model-optional. `vuho_model_paths::resolve_model_folder` gains a
fourth, lowest-priority candidate — `~/Library/Application Support/Vuho/models/<name>`
(`user_models_dir()`, the single definition of the download location) — after the existing
`$VUHO_MODEL_FOLDER` → `.app` bundle `Contents/Resources/<name>` → workspace `models/<name>`
chain. A new crate, `vuho-model-fetch`, downloads the model into that directory (`hf-hub` 1.0,
Xet-first with automatic HTTPS fallback, driven by an explicit user action — never automatically)
and verifies it against `models.lock.json`, a generated file committed to the repo alongside the
hand-edited `models.manifest.json` (ADR-019): the manifest still says *what* model and *which*
components; the lock adds the per-file sizes and SHA-256 hashes needed to tell a complete,
untampered download apart from a partial or corrupted one.

**The central invariant.** This is the load-bearing part of this ADR: **verification applies
only to bytes Vuho fetched over the network.** Out-of-band provisioning keeps ADR-008's existing
trust model exactly as it was — this ADR does not make Vuho suspicious of a model it didn't
download itself.

- `resolve_model_folder()` stays authoritative and is always called first.
- If the resolved path is **not** under `user_models_dir()` — the env override, the `.app`
  bundle's `Contents/Resources/`, or the workspace `models/` dev directory — the model is
  `Ready` with no sidecar check at all. Those three trees are provisioned out-of-band
  (`scripts/fetch-model.sh`, `scripts/bundle-macos.sh`) and trusted exactly as ADR-008 always
  trusted them.
- Only the one tree Vuho itself downloaded — under `user_models_dir()` — is verified against the
  lock before being declared `Ready`.

A sidecar-gated check applied uniformly to all four candidates would be wrong, not merely
redundant: `scripts/bundle-macos.sh` copies the model into `Contents/Resources/` with a bare
`cp -R` and writes no sidecar, and `scripts/fetch-model.sh` writes into `models/` the same way.
A uniform gate would therefore report `Missing` for the DMG build, for `cargo run`, for
`VUHO_MODEL_FOLDER`, and for `test-stt-ffi` — i.e. every path except the one this ADR actually
adds — and offer to re-download 474 MB on top of a model already sitting on disk. Scoping
verification to `user_models_dir()` is what keeps those paths behaving exactly as before.

**Consequences:**
- Two distribution shapes come out of one build script (`scripts/bundle-macos.sh`,
  `VUHO_BUNDLE_MODEL` flag): a DMG with the model embedded — offline from first launch, still
  fully supported — and a Homebrew cask without it — measured ≈40 MB on disk (≈15 MB as the
  gzipped release tarball; grows with the binary's own dependencies, so treat this as an order of
  magnitude, not a promise), first-run download. Neither
  is a new build system; both are the same script with the model-copy step made conditional.
- `vuho-model-fetch` is the **only** crate in the workspace permitted to perform network I/O —
  stated here as an invariant a future review can check by grepping the dependency graph for
  HTTP/TLS crates outside it, the same way ADR-019's "zero literals outside the manifest" is
  grep-falsifiable.
- ADR-012's error recovery matrix gains a real model-download row (see the fix to that ADR
  below) in place of the "N/A" it carried while the model could never fail to be present.
- Ad-hoc signing (no Apple Developer ID exists for this project) means every release is a new
  code identity to TCC, so users re-grant Microphone / Accessibility / Input Monitoring on every
  upgrade, cask or DMG. This is accepted and documented in the cask's `caveats`, not solved by
  this ADR — the durable fix (Developer ID + notarization) is out of scope.
- ADR-016's startup preflight gate generalizes into a readiness window that can show either a
  missing permission or a missing model. The two entry paths stay deliberately distinct: the
  model row is **never** shown on the pre-`wire_production` permission-gate path, because that
  path runs before `VuhoState` exists, and the Download button has nothing to send its command
  to without `VuhoState`'s command sender. A model-missing state is discovered only after
  `wire_production` runs, and is handled by the same readiness window through a second, separate
  entry point instead.

**Enforcement:** `vuho_model_paths::resolve_model_folder` remains the one chokepoint that decides
where the model lives (ADR-019, unchanged by this ADR); `vuho_model_fetch::availability()` is the
one chokepoint that decides whether the resolved path is trustworthy, and it is a thin layer on
top of the resolver, not a parallel path — it calls `resolve_model_folder()` first and only
inspects the lock when the resolved path is under `user_models_dir()`. `ParakeetEngine::load`
still takes an already-resolved folder (ADR-008's original enforcement point), so an engine
loaded from a `Failed` or `Downloading` model state remains structurally impossible: nothing
calls `ParakeetEngine::load` until `availability()` reports `Ready`.

**Rejected alternatives:** gating engine load on a sidecar-and-lock check for every resolved
path, regardless of which candidate produced it — the design this ADR explicitly rejects (see
"the central invariant" above): it would report `Missing` for every out-of-band-provisioned
path, which is the DMG build, `cargo run`, `VUHO_MODEL_FOLDER`, and `test-stt-ffi` — i.e.
everything except the one new path this ADR adds.

> **Amended by ADR-022 — per-model provisioning, plus delete. The central invariant is
> unchanged.**
>
> `availability(model_id) -> ModelAvailability` and `download(model_id, progress_tx)` now name
> the model they act on; `availability_all()` returns one row per manifest model, the default
> model first. `ModelAvailability` carries `id`, `display_name`, `status`, `source`,
> `total_bytes`, and `supported_on_this_os` — `ModelStatus` itself is untouched, so every
> existing `match` on it still compiles (ADR-018 kept it deliberately not `#[non_exhaustive]`).
>
> **Provenance is now carried, not inferred.** `vuho_model_paths::resolve_model` returns
> `Resolved { path, source }`, where `ModelSource` is tagged as `candidate_paths` produces each
> candidate — `EnvOverride` / `Bundle` / `DevTree` / `UserData`. Nothing re-derives "is this
> Vuho's tree?" from a path prefix afterwards. `resolve_model_folder` stays as a
> `.map(|r| r.path)` wrapper, so the one resolution chain remains one chain.
>
> **`delete(model_id)` is new, and it is restricted to `ModelSource::UserData`.** This is this
> ADR's central invariant read in the other direction: Vuho verifies only bytes it downloaded,
> and it removes only bytes it downloaded. A bundled, dev-tree, or `VUHO_MODEL_FOLDER` model
> belongs to whoever provisioned it, and `delete` refuses it with
> `FetchError::NotDeletable`. `ModelAvailability::deletable()` (`Ready` ∧ `source ==
> Some(UserData)`) is the one predicate both the UI and the delete path read. A second,
> belt-and-braces `path.starts_with(user_models_dir())` check runs immediately before the
> recursive removal; any sibling `<dir>.partial` goes with it.
>
> Verification itself is unchanged: `source != UserData` ⇒ `Ready` with no sidecar check;
> `source == UserData` ⇒ verified against the lock; an unresolvable model ⇒ `Missing` with
> `source: None`. The per-model sidecar written inside a download directory keeps its shape —
> the lock's `schema_version` bump guards only the repo-committed file.
>
> **Two models on disk is the reason Delete exists.** *(Amended by ADR-023: three now — voz is
> 485 MB in the same list.)* `models.lock.json`'s `total_bytes`,
> which is also what the Settings list renders: Parakeet 496 MB, Canary 569 MB. `scripts/bundle-macos.sh` now loops over `VUHO_BUNDLE_MODELS`
> (space-separated ids, defaulting to the manifest's `default_model`), so the DMG shape is
> unchanged unless it is explicitly widened; `VUHO_BUNDLE_MODEL=0` still embeds none.

### ADR-021 — Single-panel UI

**Status:** Accepted. Supersedes the three-window design; amends ADR-016 and ADR-020.

**Problem:** the UI had accreted three independent `NSWindow`s with no shared visual language or
lifecycle: the dictation overlay (`overlay.rs`, always present but hidden, `WindowKind::PopUp`,
click-through), a lazily-created settings window (`settings_window.rs`, `WindowKind::Normal`,
opened via `Cmd+Shift+S` or a status-bar menu item), and a separate permission/model readiness
window (`readiness.rs`, also `WindowKind::Normal`, opened either as ADR-016's startup gate or
ADR-020's model-download prompt). Each window duplicated construction boilerplate (dropdown
widgets, button styling, centering math), and the readiness window in particular existed in two
subtly different modes (`ReadinessMode::Gate`/`Production`) with their own poll loops, dismissal
tracking, and reopen logic. The status bar itself had two installs (`install`/`install_gate`) and
two delegate modes to match. None of the three windows shared a design system — `theme.rs` only
ever styled the overlay.

**Decision:** one window, `panel::PanelRoot`, painted **one way** — the tabbed panel (Overlay /
Settings) — always. There is no longer a second look the same window can take on: caps lock and
the tray both show the identical panel, and the entry point decides only which `Tab` is active,
never how the window is painted. This retires the ADR's original two-presentation design (`Hud`:
click-through, no tab strip, painting only the bottom of the frame; `Full`: near-opaque, tab strip,
filling the frame) in favor of the single presentation described below.

That original split is what caused the bug this revision exists to fix. Both presentations had
been made to share **one constant 460×480 frame** (`PANEL_WIDTH`/`PANEL_HEIGHT`) precisely so that
switching between them would never move the window. But the Hud arm painted only the bottom 180px
of that frame and left the rest transparent — and gpui's transparent-window path fills the
**entire** window rect with alpha 0.0001 regardless of what actually gets painted into it —
deliberately, and not an implementation detail we can style around: gpui sets that background
rather than `+[NSColor clearColor]`, its own source says, "to avoid broken shadow"
(`gpui-0.2.2/src/platform/mac/window.rs:1268`). macOS therefore shadowed the whole 460×480 rect
that non-zero alpha describes — painted or not — and the Hud showed a stray
rounded-rectangle outline floating roughly 300px above the visible 180px band, because the shadow
had no way to know the top 300px was never drawn. A window whose content always fills its own
frame cannot produce this: the shadow always hugs exactly what's painted, because painted and
frame are now the same rectangle.

**The active tab, not the entry point, decides the window's height.** `panel::panel_height(tab:
Tab) -> Pixels` replaces the constant `PANEL_HEIGHT`: `Tab::Overlay` is 216px (36px
`TAB_STRIP_HEIGHT` + the 180px the old Hud's chrome band occupied — the dictation content keeps
the footprint it always had, just now behind the same tab strip Settings uses), `Tab::Settings` is
480px (today's constant, unchanged). `PANEL_WIDTH` (460px) is shared by both tabs and unchanged.
`PANEL_BOTTOM_MARGIN` (120px above the primary display's bottom edge) is also unchanged in value,
but its role is now load-bearing rather than incidental: `panel_bounds`/`bottom_center_origin`
anchor the panel's **bottom** edge for whichever height the active tab asks for, so switching from
Overlay to Settings grows the window **upward** — the bottom edge never moves. That invariant is
what makes a tab switch mid-dictation (Overlay → Settings while recording, then back) read as one
window resizing in place, not two windows swapping position, and it is verified directly:
`both_tabs_share_a_bottom_edge` asserts `origin.y + size.height` is identical for both tabs on the
same display.

Applying that geometry is still one **surgery chokepoint** (`panel::apply_geometry`, replacing
`apply_presentation`): its entire body is `window_config::set_frame(panel_bounds(cx, tab))`. It
re-resolves against whichever display is primary *now* (so the panel follows a display change
since it was last shown — see `window_config::set_frame`'s G2 note) and is called both when the
panel is shown and whenever the active tab changes (the tab strip's own click handler, and the idle
status block's "Open Settings" button) — tab-switching is now a resize trigger in its own right,
not just a repaint.

**Click and focus model replaces click-through.** The panel is now always mouse-interactive:
`window_config::apply_window_config`'s `setIgnoresMouseEvents: true` call, and the `set_click_through`
toggle that used to flip it per presentation, are both deleted — there is no longer a presentation
that needs the desktop to see through it. In its place, `apply_window_config` sets
`setBecomesKeyOnlyIfNeeded: true` on the `NSPanel`: AppKit delivers clicks on the tab strip,
dropdowns, and buttons without the panel becoming the *key* window. This is the mechanism the whole
design leans on — key status is where AppKit routes keyboard input, and `inject_text`'s synthesized
⌘V depends on that destination being the app the user is dictating into, never the panel itself. No
control the panel renders takes text input (`SettingsTab` is dropdowns and buttons only), so
nothing in it legitimately needs key status in the first place. Because the panel can no longer
become key as a side effect of being shown or clicked, `window_config::make_key_and_order_front`
and `resign_key_keep_front` are deleted outright, and with them the entire G3(a)/G3(c) special-
casing `panel.rs` used to carry — a `grab_key: bool` computed from `OverlayModel::is_recording` at
every show/re-show call site, so that opening the panel mid-dictation wouldn't steal the ⌘V
destination. That computation is no longer meaningful: the panel is never a candidate to take key
status, recording or not, so every show/re-show site now just calls plain `order_front`.

> **Known regression, accepted deliberately:** `Esc`-to-close (`main.rs`'s `bind_close_panel`) and
> `Cmd+,` are gpui *window* keybindings, and gpui only dispatches window keybindings to the key
> window — so both stop firing while the panel is not key, which under `becomesKeyOnlyIfNeeded` is
> effectively always. The bindings are left in place (they still work in the one case the panel
> does become key) rather than deleted, because closing the gap can be revisited without touching
> this decision. The panel stays closable through two paths that don't need key status: the tab
> strip's "✕" button (`render_close_button`) and re-clicking an already-open tray icon
> (`open_from_tray`'s toggle). A global `CGEventTap`-based `Esc` is recorded as a possible follow-up
> in `TODO.md`, not built here — the plan for this revision scoped it out.

`on_session_started` (a session beginning while the panel is hidden shows it on the Overlay tab; a
session beginning while the panel is already open switches `active_tab` back to `Overlay` and
re-applies geometry, so a panel left open on Settings shrinks back down to the Overlay height
instead of a live transcript appearing behind a still-tall Settings frame) and `hide_after_session`
(the old outcome-duration auto-hide, renamed from `hide_if_hud`, gated on a new `PanelRoot` field
`auto_shown: bool` that plays the role `presentation == Hud` used to — set only when
`show_if_hidden` actually shows the panel itself, never when the user opened it explicitly) both
lose their key-status handling entirely, for the same reason above: there is no key status left to
resign. A finished session whose outcome still needs attention (`ClipboardOnly`/`Failed`) re-shows
the panel even if it was already dismissed mid-session, sharing the same `show_if_hidden` step
`on_session_started` uses (a no-op while the panel is already shown, whichever tab).

**Dismissal affordances**, all going through the one `hide`/`hide_root` implementation: the tab
strip's "✕" button, `Esc` where it still fires (see the regression note above), and clicking an
already-open tray icon a second time (`open_from_tray`'s toggle). `hide_root` also closes any open
Settings dropdowns (`SettingsTab::close_dropdowns`) so a dismiss-then-reopen never shows a stale
device list.

**The permission gate is now the panel's Settings tab (amends ADR-016).** `main.rs` builds the
settings store, the `StatusModel`/`SettingsTab` entities, and the panel itself *before* checking
`readiness::missing_permissions()`. If anything is missing, `wiring::wire_production` never runs
this launch — instead the panel opens on its Settings tab
(`panel::show_full(panel, Tab::Settings, cx)`), and the tray installs with `cmd_tx: None` (the
toggle item is a no-op; `CompositeStatus::toggle_enabled` also disables it). The permission rows
and, once every grant lands, the relaunch row (`CompositeStatus::RelaunchRequired`) live in
exactly the same Settings tab a fully-launched app's Cmd+, would open — there is no separate gate
window, and no separate `install_gate`/`DelegateMode::Gate`/`GateCommand` machinery in
`status_bar.rs`: one `install(cmd_tx: Option<Sender<DictationCommand>>, ui_tx)` call serves both
states, with `sync`'s existing `CompositeStatus::menu_title`/`toggle_enabled` already covering
`PermissionsMissing`/`RelaunchRequired`. A permissions poll (`panel::start_permissions_poll`)
replaces the old readiness window's `spawn_poll_loop`, writing `StatusModel::permissions_missing`
only when it actually changed. Its lifecycle is **not** simply tied to the panel's own visibility:
`show_full` spawns it (guarded against a duplicate spawn if one is already running) and seeds
`permissions_missing` synchronously first, so the Settings tab's very first paint is already
truthful instead of waiting on the poll's own first tick; the poll then keeps re-checking every
500 ms and self-terminates only once `!shown && permissions_missing.is_empty()` — i.e. the panel
is hidden *and* every permission has actually been granted. This keep-alive-while-non-empty rule
exists because the poll is the only thing that ever clears `permissions_missing`: if it stopped
the moment the panel was merely hidden, a permission granted after dismissal would leave the
tray/menu stuck reporting "Permissions…" forever, with nothing left running to notice the grant.
`hide_root` mirrors the same condition — it drops the task early only when permissions are already
empty, otherwise leaving it to keep converging past the dismiss.

**ADR-020's "model row never on the gate path" invariant is now enforced by a type, not a
window-selection branch.** The old readiness window kept the model row off the permission-gate
path by simply never calling `handle_model_status` from that entry point. The panel enforces the
same fact structurally: `StatusModel.model: Option<ModelStatus>` starts (and, on the
permissions-blocked path, stays) `None` for the process lifetime — `wire_production`, the only
code that ever calls `ui_tx.send(UiCommand::ModelStatus(..))` (via `wiring::send_phase_status`),
never runs on that path — and every render site that would show a model row
(`SettingsTab::render`'s model card, whose rows come from `StatusModel::models`, itself only
ever filled by `UiCommand::ModelList` from that same thread; `PanelRoot::render_idle_status`'s
`CompositeStatus::ModelMissing`/`Downloading`/`Verifying` arms) is downstream of that same
`Option`. A model row appearing on the gate path is therefore not a reachable state, not merely an
unexercised one.

**Consequences:**
- `settings_window.rs` is deleted outright (`SettingsView`, `open_settings_window`, the
  `VuhoState::settings_window` singleton field). `readiness.rs` sheds every window/render/poll
  item (`ReadinessView`, `ReadinessMode`, `open_permission_gate_window`,
  `reopen_or_front_gate_window`, `reopen_or_front_production_window`, `handle_model_status`,
  `spawn_poll_loop`, `spawn_gate_command_drain`, `GateCommand`, every `render_*`/`*_button`
  helper) and keeps only the data model both remaining callers need: `Permission`/`Access`/
  `missing_permissions`/`model_status_text`/`format_mb`/`relaunch`.
- `VuhoState` (the process-lifetime `Global` holding the settings store, hotkey listener, command
  channel, and settings-window handle) is deleted entirely — nothing needs a global anymore.
  `SettingsTab` owns the hotkey listener/command-sender it needs directly
  (`SettingsTab::connect_hotkey`, called once by `wiring::wire_production` after
  `wiring::start_hotkey` succeeds), and the Download/Retry button's `Sender<ProvisionCommand>` is
  constructor-injected into `SettingsTab::new` by `main.rs`, never reached through a global.
- `app_state::UiCommand` sheds `OpenSettings`/`OpenReadiness` (both already unreachable after
  WP4's tray click-split); `OpenPanel` now resolves to `panel::open_from_tray`, which shows the
  Overlay tab while a session has live content and whichever tab was last active otherwise.
- `overlay.rs`'s chrome and content were originally split (`overlay::hud_chrome` wrapped
  `OverlayModel::render_content` for the Hud arm; the Full presentation's Overlay tab embedded
  `render_content` directly, inside the panel's own opaque chrome). This revision deletes
  `overlay::hud_chrome` and its `HUD_CHROME_HEIGHT` constant outright — the panel's own chrome
  (`panel_chrome`, a `Div` builder shared by both the production and `--features demo` `Render`
  impls so the two cannot drift) is now the *only* chrome anywhere, and `render_content` always
  embeds into it. The two presentations' backgrounds (`overlay::PANEL_BG_OPACITY` = 0.65 for the
  old Hud, `panel.rs`'s `FULL_BG` at alpha 0.97 for the old Full) collapse into one `PANEL_BG`
  (same `theme::PANEL_HUE`/`SATURATION`/`LIGHTNESS`, alpha 0.95) plus the existing
  `PANEL_BORDER_OPACITY` border — one surface, one opacity, chosen to keep Settings' dropdowns and
  buttons legible while the panel still reads as a floating overlay rather than an opaque app
  window.
- `theme.rs` (previously overlay-only, with a blanket `dead_code` allow for the tokens
  `settings_tab.rs`/`controls.rs` were already coded against) is now the shared token set for
  every rendered surface across the panel; the allow stays because roughly a dozen of those tokens
  are consumed only by production-only (`#[cfg(not(feature = "demo"))]`) modules and are therefore
  genuinely unreachable in a `--features demo` build — a structural fact of a cfg-split consumer
  set, not unfinished wiring.
- `panel.rs`'s `hud_chrome_fits_within_the_shared_frame` test is deleted along with the subject it
  tested; two pure tests against `panel_bounds` take its place —
  `settings_tab_is_taller_than_overlay_tab` and `both_tabs_share_a_bottom_edge` (the latter is the
  real invariant a tab-driven resize must never break, described above).
  `bottom_center_origin_clamps_to_short_display` and the other `bottom_center_origin_*` tests are
  unchanged.

**Rejected alternative:** keeping the readiness window's two `ReadinessMode`s as-is and merely
retargeting the Settings tab to open it in the appropriate mode — rejected because it would have
preserved two independent "let the user finish setup" implementations
(`readiness.rs`'s row-building + `settings_tab.rs`'s, already written and better factored against
`StatusModel`) with no way for a future edit to keep both in sync short of reading both files
every time. Deleting the older one and keeping the single reads-`StatusModel` implementation is
the one-source-of-truth outcome CONSTITUTION rule 26 asks for.

### ADR-022 — Two selectable STT backends behind one `WindowInference` seam

**Status:** Accepted. Amends ADR-014 (a second `SendModel` impl pair), ADR-015 (`MergeBounds`
replaces the single `overlap_frames` parameter), ADR-019 (`assets` roles), and ADR-020
(per-model `availability`/`download`, plus `delete`). *(Amended by ADR-024: the seam gained a
fourth, Linux-only implementor, and `StreamingEngine<M>` now requires `M: WindowInference + Send +
Sync` and holds an `Arc<M>`.)*

**Problem:** Parakeet-TDT is one model with one contract. Its four `.mlmodelc` components, its
token positions, and its vocabulary were reachable from `stream::session`,
`stream::accumulator`, and `engine.rs` directly, as `&ParakeetModels`. A second model — NVIDIA
Canary-1B-v2, an attention encoder-decoder with a completely different decode loop — could
therefore only arrive as a second copy of the streaming lifecycle, or as a widened `ParakeetModels`.

**Decision:** one trait, `vuho-stt-engine/src/window_inference.rs`, is the only thing the shared
streaming pipeline knows about a backend:

```rust
pub(crate) trait WindowInference {
    fn infer_window(&self, samples: &[f32], global_frame_offset: usize, language: &str)
        -> Result<Vec<TokenAt>, EngineError>;
    fn piece_info(&self, id: u32) -> Option<(bool, &str)>;
    fn detokenize(&self, tokens: &[TokenAt]) -> String;
    fn merge_bounds(&self) -> MergeBounds;
}
```

`ParakeetModels` and `canary::models::CanaryModels` implement it (*amended by ADR-023:
`voz::models::VozModels` does too, and `VozEngine` is a third thin wrapper*). `StreamingEngine<M>`
(`streaming_engine.rs`) holds the whole backend-independent half — batch windowing, the
`"vuho-stt-session"` thread, the single live-session slot — so `ParakeetEngine` and
`CanaryEngine` are thin wrappers, not two copies of one lifecycle.

**The trait has no `Send + Sync` supertrait, deliberately.** `ParakeetModels` and `CanaryModels`
both hold `Retained<MLModel>` handles, which are `!Send`/`!Sync`; the supertrait would simply
fail to compile at both implementors. It is also unnecessary: a backend crosses a thread
boundary as `Arc<SendModel<M>>` (the per-concrete-type wrapper ADR-014 introduced), and the
`&dyn WindowInference` is only ever formed *inside* the session thread that already owns it.
The cost of `SendModel`'s per-concrete-type `unsafe impl`s is that `StreamingEngine<M>` cannot
derive thread-safety and must carry `where SendModel<M>: Send + Sync` explicitly. That clause is
written out for exactly this reason, not as a style choice.

**`TokenAt::frame` is renamed to `pos`, and its contract is now written down.** `pos` is a
session-global **1280-sample encoder-frame index**, supplied by the backend — not "an opaque
position in comparable units". `stream::merge` reads it as a frame index twice, and both reads
are destructive when it is not one: `search` bounds the seam hunt to `OVERLAP_FRAMES` either
side of `boundary_pos` (the last committed position), and the no-match fallback keeps all of
`committed` and drops every fresh token whose `pos` is at or before `boundary_pos`. A backend
whose positions restart or rescale between decodes therefore discards an entire decode silently
— a green suite and an empty transcript.

> **Amended by ADR-023 — the fallback reconciles a word the seam cuts.** The no-match fallback
> described above stopped at `boundary_pos` and could cut a fresh word in half, gluing a stray
> fragment onto the committed word ("ask" + "sk"). When the cut splits a fresh word, the
> fallback now reconciles that word with `committed`'s last word instead (`merge_without_word_run`),
> for every backend. Positions, `search` and the "drop at or before `boundary_pos`" rule are
> unchanged.
>
> **Amended by ADR-024 — a second reconciliation, `extends_cut_word`.** The int8 ONNX decode of
> jfk×3 showed the mirror case: the window edge cut a word and the decoder guessed an ending
> ("ask" heard as "asked"), so `committed`'s last word strictly *extends* the `fresh` word at the
> same position. The candidate is the first `fresh` word starting at, or one frame before,
> `committed`'s last word (`replace_guessed_extension`); when `committed`'s last word strictly
> extends it, within `tolerance`, `fresh`'s copy replaces `committed`'s guess from that word onward
> (`keep_committed` shrinks to before that word, the fresh words from there are appended). Review
> caught the first version, which took *any* fresh prefix within `tolerance`: a fresh "I" eight
> frames before a committed "it" would have cut "it" and replayed every word between. It is checked
> before the prefix rule above, is symmetric to it, applies to every backend, and is pinned by four
> model-free specifications in `stream::merge`
> (`a_fresh_word_replaces_committeds_guessed_extension_of_a_word_the_edge_cut`,
> `a_fresh_word_far_from_committeds_last_word_does_not_replace_it`,
> `a_fresh_prefix_of_committeds_last_word_starting_earlier_does_not_replay_the_words_between`,
> `a_fresh_word_starting_one_frame_before_committeds_guess_still_replaces_it`).

> **Corrected — the original claim here was false, and Canary shipped on it.** This ADR first
> said a backend with no acoustic alignment "supplies a fixed synthetic stride instead of a
> measured one, which is what makes the fallback safe rather than destructive". A fixed stride
> (`POS_STRIDE = 4`) is frame-comparable at exactly one token density — the ≈47 tokens per
> 188-frame window it was scaled to — and is destructive at every other. Measured by driving the
> real `merge` with synthetic token streams at both ends of the range (`canary::models`'s
> tests), with `OVERLAP_FRAMES = 25` and a 162-frame advance:
>
> - **≈20 tokens/window (slow speech).** The window's positions span 76 frames while its audio
>   spans 188, so the next window's very first token (`offset + 162`) already sits past
>   `boundary_pos + search`. The fresh side of the overlap comes out **empty**, no match is
>   possible, the fallback drops **0** tokens, and the shared 2 s is transcribed twice.
> - **≈80 tokens/window (fast speech).** Positions span 316 frames for the same 188 frames of
>   audio, so the fallback drops **39** fresh tokens where the overlap holds about 10 — several
>   seconds of speech deleted at any seam whose two decodes disagree about a word.
>
> **The fix is in the positions, not in `search`.** `canary::models::stamp_positions` spreads a
> window's tokens over the `valid_frames` its own encoder reports. That is still an *estimate* —
> Canary's decoder cannot produce a measured alignment — but it is an estimate on the right axis,
> and it is density-free where it applies: a 2 s overlap spans ≈25 frames whether it holds three
> tokens or eleven.
>
> **A plain interpolation is not enough, and measuring said so.** Uncapped, it deleted three words
> from `jfk.wav` ×3 — the existing seam gate. A Canary decode does not always reach the end of its
> window: window 0 there transcribes 13.4 s of its 15 s and stops, so spreading its 43 tokens over
> all 188 frames puts the last one 1.4 s past the last word it actually produced, and the fallback
> then drops fresh tokens carrying speech the committed side never had. The estimate is therefore
> capped at `POS_STRIDE_CEILING` (4 frames ≈ 320 ms per token): it interpolates whenever that
> packs tokens *closer* than the cap and holds to the cap otherwise. **The two error directions
> are not equally bad** — a token placed too late deletes speech, one placed too early at worst
> transcribes the overlap twice — so the estimate is deliberately biased early.
>
> **`merge`'s fresh-side search bound is anchored at `max(boundary_pos, fresh[0].pos)`.** An
> estimate biased early can leave the last committed position *before* the fresh window even
> begins, which under the old seam-only anchor emptied the fresh side of the overlap outright:
> nothing to match against, so the whole overlap was appended a second time. The fresh side's
> overlap is the head of `fresh`'s own window wherever the seam sits. Measured positions never
> reach the `max`, so Parakeet is untouched.
>
> **Residual limit, measured and accepted.** A *sparse* window whose two decodes share no word at
> all still drops nothing and transcribes its overlap twice: the cap holds its positions short of
> the window's end, and the fallback keys off the last committed position. This is the safe
> direction of the same trade-off, and it is pinned by
> `a_sparse_window_with_no_shared_word_still_duplicates_its_overlap` so it stays a decision. It is
> narrow — the overlap is the same audio decoded twice, so the two sides usually do share words,
> and when they do the seam splices correctly at every density
> (`an_agreed_seam_is_spliced_once_at_every_density`). Removing it needs a real per-token
> alignment, which this export does not expose.

**`MergeBounds { search, tolerance }` splits one previously overloaded parameter.** `merge`'s
single `overlap_frames` argument served three roles at once: the search bound on either side of
the overlap, the proximity conjunct in the word matcher (as `overlap_frames / 2`), and the
fallback drop threshold. Canary needs the second widened and the first left alone, which one
parameter cannot express. Parakeet passes `{ search: OVERLAP_FRAMES, tolerance: OVERLAP_FRAMES / 2 }`
— byte-identical to the previous behavior. Canary passes `{ search: OVERLAP_FRAMES, tolerance:
usize::MAX }`.

> **Empirical finding, recorded so it is not "fixed" back:** `search: usize::MAX` was
> implemented first, and it failed the multi-window seam test. An unbounded search makes the
> matcher consider the whole transcript, and on repetitive speech it then prefers a long
> spurious match far from the seam over the short true one; the re-splice deleted a whole
> repetition (a buffer holding the same utterance three times came back with it twice).
> **Widen `tolerance`, never `search`.** An interpolated position locates the overlap *region*
> but a single word only to within however far that window's speech departs from an even rate —
> seconds, on audio that starts or ends in silence — so the proximity gate must go; the region
> itself is reliable, so the physical overlap really is where the match belongs. `merge` uses
> `saturating_add` on both search predicates so `usize::MAX` degenerates to "consider the whole
> slice" instead of overflowing.

**Canary's contract** (`FluidInference/canary-1b-v2-coreml`, revision
`75c1b536fe7ca6b589d2395ed9a43169d71f543b`, int4, four fixed-shape `.mlmodelc` components):

- **Fixed 15 s window.** The preprocessor's input is a fixed `[1, 240 000]`, so the streaming
  path's growing open buffer is zero-padded into a reused `Mutex<Vec<f32>>` scratch and the
  **unpadded** sample count is passed separately as `audio_length` — the same shape
  `ParakeetModels::run_encoder` already used. Without it every streaming partial fails on a
  shape mismatch and only the final window works.
- **Attention encoder-decoder, no KV cache.** This export resubmits the whole `[1, S]` token
  tensor on **every** decode step, with `decoder_mask` marking how much of it is real; the
  hidden state to project is row `pos - 1` of the decoder's `[1, S, 1024]` output. The token
  tensor is **zero**-filled, not `pad_id`-filled — counter-intuitive against the shipped
  `metadata.json` (`pad_id: 2`) and load-bearing. Each step runs inside
  `objc2::rc::autoreleasepool`, because every step autoreleases MB-scale IOSurface-backed
  outputs and a long decode otherwise exhausts IOSurface allocation.
- **`S` is read from the model, never hardcoded.** `CoreMlModel::input_shape("input_ids")`'s
  last dimension supplies it, because different builds of this same export ship different
  sequence lengths; a decoder that declares none is a load failure, not a default.
- **A 10-token canary2 transcribe prompt** seeds the decode: `[▁, <|startofcontext|>,
  <|startoftranscript|>, <|emo:undefined|>, <src>, <tgt>, <|pnc|>, <|noitn|>, <|notimestamp|>,
  <|nodiarize|>]`, with the same language id in both the source and the target slot. Same
  source and target is what makes this transcription rather than translation.
- **Greedy argmax over 16 384 logits, EOS id 3.** The loop breaks on EOS and does not emit it;
  the prompt is stripped from the output.

**`CoreML` pads an array's last dimension, and a dense read of a padded array returns silent
garbage rather than an error.** The encoder declares `[1, 1024, 188]`; the stride probe
(`coreml::tests`, `#[ignore]`d, run against the shipped bundle) measured
`strides = [196608, 192, 1]` — the last dimension padded 188 → 192. The pre-existing
`to_f32_vec_into` computes its length as `shape().iter().product()` and does a flat copy, so it
would have read misaligned data and reported success. `MlArray::strides` and
`MlArray::gather_f32_into` exist for exactly this: both the encoder→decoder transpose
(`[1, 1024, 188]` channels-first → `[1, 188, 1024]`) and the single-hidden-row read are
expressed as offset lists computed from the array's **real** strides, and an offset past the
buffer `CoreML` reports is a typed error, never a garbage read.

**Measured performance** (this development machine, warm `CoreML` cache, `models/` on local
disk — re-measure before trusting these elsewhere): one 15 s window through
Preprocessor → Encoder → greedy decode ≈ **800 ms** (813 ms on a re-run while writing this
ADR); the `stop_stream` → final text path ≈ **803 ms** (826 ms on the same re-run) — a stop
runs exactly one end-aligned final-window inference, so the two numbers measure the same work,
and the second is the one a user actually feels on release; loading all four components ≈ **4 s**.
Each number comes from its own test's `println!`, so both are re-measurable rather than
remembered — but they come from **different** tests: the per-window figure from
`tests/canary_batch.rs`, which times `transcribe` and nothing else, and the stop-to-text figure
from `stream::session`'s `#[cfg(test)]`
`canary_streams_jfk_wav_and_reports_its_stop_to_result_latency`, which is the only one that
times from setting the stop flag to `join()` returning.

**All four Canary components load `CpuOnly` — and whether the ANE would be faster is
UNRESOLVED.** `CpuAndNeuralEngine` was the obvious first choice (fixed shapes, `<ios18>` int4
bundles) and was attempted. On a cold `CoreML` cache the encoder's ANE plan compilation ran
past **30 minutes** of `ANECompilerService` at ~100 % CPU without completing, with
`MLModel::load` blocked on XPC the whole time (the process itself burned 38 s of CPU in those
30 minutes — pure wait). It was **abandoned, not benchmarked**: no completed cold compile was
ever observed, so there is no ANE number to compare against. CPU-only meets the latency this
backend needs, and the shipped `metadata.json` asks for `CPU_ONLY` too (its `precision` and
`deployment_target` fields are stale, but this field agrees with reality). Anyone reverting
this must first measure a **completed** cold compile; the honest state of knowledge today is
that we do not know what the ANE would cost or save here.

**Transcribe only; an unsupported language is an error, never a fallback.** Canary must be
*told* the source language — there is no auto-detect — so a wrong prompt token yields fluent,
confident, wrong output. `canary::prompt` holds the 25 supported codes and their `<|xx|>` ids as
the single source of truth (`tests/canary_batch.rs` asserts every one of them against the
shipped `vocab.json`, so the check is not a table compared with itself), and
`transcribe_prompt` returns `None` for anything else. `infer_window` turns that `None` into
`EngineError::UnsupportedLanguage { model, language }`, which `vuho-dictation` surfaces as a
recoverable `DictationEvent::Error` with **no** `SessionStarted`. Silently prompting `<|en|>`
for a Japanese speaker would be exactly the hidden failure mode CONSTITUTION rule 2 forbids.
Speech *translation* (Canary's AST mode) is out of scope: it needs its own target-language UI
and degrades past 15 s. `vuho-os-integration::map_bcp47_to_whisper` was widened to all 25 codes
in the same change — without it the OS layer could not *report* 17 of them, and Canary would
have reached 8 of its 25 languages.

**The macOS 15 int4 floor.** *(Amended by ADR-023: voz also needs macOS 15, for its `<ios18>`
programs and the `functionName` selector rather than int4.)* Canary's encoder and decoder are
int4, which needs macOS 15; the
project floor is 14.0. `min_macos` in the manifest is compared against the running system
(`NSProcessInfo::isOperatingSystemAtLeastVersion`) and surfaces as
`ModelAvailability::supported_on_this_os`, so a macOS 14 user sees "Needs macOS 15" instead of
being offered a 569 MB download that cannot run. **Parakeet stays the manifest's
`default_model` and still works on 14.0+** — this ADR adds a choice, it does not raise the
floor.

**Consequences:**
- `TokenAt` and `frame_ms` move to `token.rs`, and `parakeet/vocab.rs` to `vocab.rs`: both are
  backend-independent now, and `Vocab` is sized against the vocabulary's own upper bound rather
  than Parakeet's `BLANK` constant.
- `test-stt-ffi` takes `--model <id>` and builds the backend the manifest names for that id.
  For a backend whose positions are synthetic it prints a segment **index** rather than a
  fabricated timestamp, so the diagnostic never shows plausible-but-meaningless times.
- Switching model in the Settings tab drops the `DictationSession` and reloads the engine
  (`ProvisionCommand::SelectModel`), then drains stale dictation commands so a hotkey press
  during the reload cannot leave the CapsLock LED on with no session behind it (ADR-007).
- **The model directory name is validated where it is produced.** `dir_name_for` returns
  `Result<String, InvalidDirName>` and accepts exactly one `Component::Normal`. `delete`'s
  `path.starts_with(user_models_dir())` guard is component-wise, so a `VUHO_MODEL_NAME` of
  `../../../../tmp/victim` joined onto the user directory passed both of that guard's checks
  while the OS resolved the `..` at `remove_dir_all` time onto an unrelated directory. Adding a
  Delete button is what turned that from a wrong path into a destructive one. Validating at the
  producer covers the download destination too, not just the removal, and it is a refusal —
  never a silent fall back to the manifest default, which would download into and later delete a
  directory the operator did not name. `ModelPathError` becomes an enum
  (`InvalidDirName`/`NotFound`) so `availability` can report the former as `Failed` with the
  offending value rather than as a `Missing` that offers a download failing identically forever.
- **The two env-var overrides are manifest-wide, not per model.** `env_folder`/`env_name` live
  on `SttManifest`, so `spec_for(id)` hands every id the same pair: with `VUHO_MODEL_FOLDER`
  set, `availability_all()` reports *every* model (both, when this was written; three since
  ADR-023) `Ready`/`EnvOverride` and selecting one the directory does not hold fails at load. Kept deliberately — the override exists for
  `test-stt-ffi --model <id>`, `cargo test`, and the packaging scripts, which point it at one
  model tree and select that model in the same breath; scoping it to `default_model` would leave
  no way to override a non-default model's folder at all. Written down on `spec_for`,
  `dir_name_for`, `resolve_model_folder`, and `availability` rather than left to be rediscovered.

**Rejected alternatives:** a separate crate for Canary — rejected as YAGNI; it reuses
`coreml.rs`, `vad.rs`, `stream/*`, and `vocab.rs`, and lives as `vuho-stt-engine/src/canary/`.
A blanket `unsafe impl<T> Send/Sync for SendModel<T>` to make `StreamingEngine<M>` self-
sufficient — rejected, see the amendment to ADR-014 below.

### ADR-023 — Voz as a third selectable backend

**Status:** Accepted. Amends ADR-014 (a third `SendModel` impl pair; `coreml.rs` gains fp16 input
and multifunction-bundle loading), ADR-015 (the seam merge's no-match fallback), ADR-019 (two
new asset roles), ADR-020 (sizes) and ADR-022 (three backends behind the same seam).

**Context:** `voz` (`desert-ant-labs/voz`, Desert Ant Labs) is a second `CoreML` export of the
**same weights** as the default model — NVIDIA Parakeet-TDT 0.6B v3 — so it adds no new
recognition capability and no new language. What differs is the compiled graph:

| | Parakeet (FluidInference, ADR-014) | Voz (Desert Ant Labs) |
|---|---|---|
| Components | Preprocessor, Encoder, Decoder, RNNTJoint (+ vocab) | `mel`, `encoder`, `decoder` (+ `embedding.f16`, `meta.json`, `vocab.json`) |
| Joint | a separate `RNNTJoint` call per decoded frame | the encoder's joint projection is folded into the encoder output (`enc_proj`); the joint and both heads are fused into the decoder |
| Decoder call | one frame per call | one call scores up to 8 consecutive encoder frames (`decode_width`) against one LSTM state |
| Encoder weights | see ADR-014 | 6-bit palettized (per the export's card) |
| Precision / OS | Float32 inputs, macOS 14+ | fp16 I/O everywhere, `<ios18>` programs, macOS 15+ |
| Locked size | 496 MB | 485 MB (485,338,884 bytes, 16 files) |

The reason to carry it anyway is the fused step: the greedy TDT walk is dominated by many small
decoder-side calls, and voz turns "one joint call per frame" into "one call per token, looking
eight frames ahead". **The measured gain is real but modest, and this ADR does not claim more.**
Like-for-like on this development machine (release build, `test-stt-ffi`, jfk.wav, one 11 s
window, warm caches, two runs each — re-measure elsewhere): Parakeet 57.5 / 54.5 ms, voz
49.4 / 47.9 ms, i.e. ≈ 12–15 % faster per window. The `cargo test` figures (the unoptimized
test profile, so larger in absolute terms and not comparable to the release ones): one window
162–180 ms, jfk×3 (33 s) ≈ 655–680 ms, `stop_stream` → final text 209–240 ms
(Canary's is ≈ 850 ms, ADR-022). A backend that is only ~15 % faster than the default does
**not** justify becoming the default, and it costs a macOS 15 floor, a source-available license
with an attribution duty, and a first-run ANE compile (below) — so it is offered as a choice,
and Parakeet stays the manifest's `default_model`.

**Decision:** `voz::models::VozModels` implements `WindowInference`; `VozEngine` is the third
thin wrapper over `StreamingEngine<M>`. Nothing in `stream::*` changed shape for it. The pieces
that are voz-specific, all under `vuho-stt-engine/src/voz/`:

- **`meta.json` is the one source of geometry, and it is cross-checked twice.** Every number
  (`n_samples`, `hop_length`, `n_rows`, `enc_frames`, `decode_width`, `n_logits`, durations, …)
  is read from the file the export ships rather than restated in Rust. `Meta::load` first
  checks the numbers against each other and against the pipeline's own window geometry (15 s,
  1280-sample encoder frames); `Meta::verify_models` then compares **14 tensor shapes** the
  three loaded models declare against what `meta.json` implies, so a `meta.json` and a bundle
  from different exports fail at load with the tensor named instead of decoding garbage.
- **Front end on the host.** `mel.mlmodelc` takes the audio pre-framed as `audio_rows
  [1, 160, 1, 1503]` (row `i % 160`, column `i / 160`, with `n_fft / 2` zeros on the left and
  the pre-emphasis decay of the last sample on the right only when the window is exactly full)
  plus a `mel_mask`; the encoder takes an additive `key_bias` (0 for attended frames, −40 000 for
  padding). `voz::frontend` builds all of it; the formulas come from the vendor's runtime and
  the `.mil` files. **`pad_mask` is all ones, always** — zeroing it explodes BatchNorm in this
  export, so it is written down as a vendor quirk rather than derived.
- **One multifunction decoder, one function.** `decoder.mlmodelc` holds `main` (16 lanes) and
  `decoder_8/4/2/1`. Dictation decodes one window at a time, so `main` would spend fifteen
  lanes on zeros; Vuho loads `decoder_1` through `MLModelConfiguration.functionName`
  (`CoreMlModel::load_function`). That selector is macOS 15 API and is sent as an ordinary
  Objective-C message rather than linked, so the binary still launches on 14. `load_function`
  checks `respondsToSelector:` first and returns `EngineError::LoadFailed` naming the function
  when the selector is absent, so the load fails on its own terms on macOS 14 instead of
  depending on the manifest's `min_macos` having refused the model earlier.
- **A failed warm-up is fatal at load.** `VozModels::load` ends with one inference on a zeroed
  window (which also triggers the ANE plan compile) and turns its failure into
  `EngineError::LoadFailed`, so a broken bundle is reported when the model is selected. Parakeet
  and Canary still log a failed warm-up and carry on, surfacing it only at the first real
  session; that difference is deliberate for now and tracked in `TODO.md`.
- **The LSTM state is explicit tensors, not `MLState`.** The export takes `h_in`/`c_in` and
  returns `h_out`/`c_out` (`[1, 1280, 1, 1]`, two layers stacked); the host threads them. The
  token embedding is a host-side lookup into `embedding.f16` (raw little-endian half floats,
  `[8193, 640]`, the blank's row last), whose byte length is validated against `meta.json` at
  load.
- **The decode walk** (`voz::tdt`, pure — the decoder is a `DecoderStep`, so the walk is tested
  without `CoreML`). One call scores up to 8 frames from `position`; the walk reads them left to
  right, hopping over each blank by its predicted duration (at least one frame), and stops at
  the first token. Every frame before it was blank and left the state as it was, so the state
  advances **only** on a token, and the next call starts at `position + offset + duration`
  with that token as the label. Ten zero-duration emissions in a row, with the position not
  advancing in between, force one frame of progress, so a degenerate output cannot loop; the
  count restarts whenever the position moves. That limit is `token::MAX_EMISSIONS_PER_POSITION`,
  one constant shared with Parakeet's loop, which used to keep its own copy. `argmax_f32` is
  shared with Parakeet's loop too (CONSTITUTION rule 26). State is fresh per window (ADR-015),
  as for Parakeet.
- **Compute units: mel and encoder `CpuAndNeuralEngine`, decoder `CpuOnly`.** That is the split
  the export's author measured best, and the reason is dispatch cost: the fused step is small
  and called many times, so an ANE round trip per call costs more than the CPU does. It was not
  re-derived here — only adopted, then checked to work.
- **No language prompt.** Like Parakeet, voz is multilingual with automatic language
  identification; `infer_window` ignores `language`. There is therefore no
  `UnsupportedLanguage` path, and `reachable_languages` in `settings_tab.rs` groups it with
  Parakeet. (The export's card lists the same 25 European languages as Parakeet v3; the Settings
  line under the combobox still shows the OS-mapped set for Parakeet-family backends, as it did
  before.)
- **Positions are measured, so the merge bounds are Parakeet's.** A voz token's `pos` is the
  real 80 ms encoder frame it was read at. `MergeBounds::measured_positions()` (`{ search:
  OVERLAP_FRAMES, tolerance: OVERLAP_FRAMES / 2 }`) is now the one place those bounds are
  written, and both `ParakeetModels` and `VozModels` call it.

**What the `CoreML` wrapper gained, all of it shared:**

- `CoreMlModel::load_function` (above) and `output_shape` (the output-side twin of
  `input_shape`, on a shared `declared_shape` helper) for the `meta.json` cross-check.
- `MlArray::f16(shape, &[f32])`: `CoreML` rejects a Float32 array for an fp16 input rather than
  converting it, so voz builds half-precision inputs (via the `half` crate, which is now an
  unconditional dependency of the crate instead of a macOS-only one).
- **`MlArray::f32`/`i32`/`f16` now share one writer, `filled`, and it refuses a padded
  array.** The writers previously copied densely, trusting that `CoreML` would allocate a
  dense buffer for an input. `filled` reads the strides `CoreML` reports and returns a typed
  `EngineError::CoreMl` if they are not the dense row-major strides of the shape — the write-side
  twin of the read-side rule below, instead of a silently misaligned input.
- `Vocab::load` accepts either on-disk shape — the id-keyed object Parakeet and Canary ship, or
  voz's plain array whose index is the id — through one untagged-enum reader, split into a file
  read and `Vocab::from_json_str` so the two shapes are tested without a file. A second
  vocabulary loader was rejected (CONSTITUTION rule 26).

**Padding, a second and third data point for ADR-022's rule.** Measured on the shipped bundle:
`enc_proj` declares `[1, 640, 1, 188]` and reports strides `[122880, 192, 192, 1]` (188 → 192);
the decoder's `logits` declares `[1, 8198, 1, 8]` and reports `[262336, 32, 32, 1]` (8 → 32);
`h_out`/`c_out` declare `[1, 1280, 1, 1]` and report `[40960, 32, 32, 1]` (1 → 32). The padding
is not specific to a large last dimension: it hits a single column. Every voz read goes through
`column_major_offsets` — offsets computed from the array's **real** strides — and
`MlArray::gather_f32_into`; there is no dense read of a voz output anywhere.

**A seam-merge defect this backend exposed, and it changed every backend.** `jfk.wav` ×3 with
voz came back as "…**asksk** not what your country…". Two facts about the cause are established
and one is not.

*Established.* An independent review dumped the seam tokens of voz and Parakeet through the
same windower. Voz's committed tail was `…▁a@176 sk@179`; Parakeet's was `…a@176 sk@178
not@181 .@186`; the fresh head was identical for both, `▁A@178 sk@182 ▁not@190`. Positions
agree within about one frame, so voz's positions are not offset from Parakeet's, and the second
window did **not** begin in the middle of "Americans" (this ADR first said it did; that was
wrong). The difference is in what window 1 emitted: voz read `sk@179` with duration 4, jumped
to frame 183, and saw only blanks from 183 to 187, so it never emitted the "not"@181 that
Parakeet did. The overlap therefore held one shared word, too little to splice on, and `merge`
took its no-match fallback. That fallback dropped every fresh token at or before the last
committed position (179): `▁A@178` went, `sk@182` stayed. The cut fell *between* the two pieces
of one word: the committed side already held "ask" whole, and fresh's leftover `sk` was glued
onto it. Turning off the full-window pre-emphasis tail on the `mel` input did
not change voz's tokens, so that was ruled out.

*Hypothesis, not proven.* Why voz's window-1 decode misses "not" at the window edge is
unexplained. The best guess is that the 6-bit palettized encoder behaves differently from
Parakeet's at the last frames of a window. It is consistent with one more observation: on a
single `jfk.wav`, voz also drops the final "." that Parakeet keeps. No experiment here isolated
the encoder as the cause, and the merge rule below does not depend on it.

*The first fix was wrong.* The first repair dropped the continuation pieces of any word the
seam cuts. It lost real text when `committed` itself ended mid-word: committed `▁Amer@159
ic@163`, fresh `▁Amer@160 ic@162 ans@167 ▁ask@176` came out as "Americ ask". That version was
replaced, not patched.

**The rule now in `merge_without_word_run`** (the no-match fallback, every backend):

1. Drop fresh tokens at or before the last committed position, as before.
2. If that cut does not split a fresh word, that is all — the old behavior exactly.
3. If it splits a fresh word, reconcile that word with `committed`'s last word (segmented from
   the overlap tail with the existing `segment_words`):
   - committed's last word is a **non-empty strict prefix** of the fresh word — committed was
     cut short at the window edge — so swap in fresh's complete copy: `keep_committed` shrinks
     to before that word and the whole fresh word is appended;
   - otherwise (the words are equal, or unrelated) keep committed and drop the fresh word
     whole, so a leftover fragment is never glued onto it.

This is a general seam-robustness fix that voz happened to expose, and it is judged on that
footing, not as a voz special case. It fires only inside the fallback and only when the cut
splits a word, so a decode that spliced normally is untouched. Pinned by five model-free
specifications in `stream::merge`:
`a_fresh_copy_of_the_word_the_seam_cuts_is_dropped_whole`,
`a_fresh_that_starts_mid_word_keeps_what_it_has`,
`a_word_cut_short_at_the_window_edge_is_completed_by_fresh`,
`an_unrelated_word_across_the_seam_never_gets_glued_to_committed` and
`a_fresh_word_starting_after_the_seam_is_kept_untouched`; and end to end by
`voz_crosses_a_window_seam_without_dropping_or_duplicating`.

**Measured, and what was not** (this development machine — re-measure elsewhere): `VozEngine::
load` ≈ 0.29–0.36 s with a warm `CoreML` cache; **≈ 17 s** the one time the ANE plan
compilation for `mel` and `encoder` ran cold (the export's author quotes ≈ 20 s). That is a
single cold observation on a machine whose cache was otherwise warm — **no clean-machine
number exists**, and this ADR does not pretend one does, the same standing caveat CLAUDE.md
carries for Parakeet's warmup. `wiring::wire_production` warms the engine on a background
thread, so the cost is a longer `Loading model…`, not a frozen UI. The `test-stt-ffi --model voz`
transcript is "And so, my fellow Americans, ask not what your country can do for you, ask what
you can do for your country". Unlike Canary, no ANE compile was abandoned: the encoder is an
ordinary ANE plan that compiled to completion.

**Consequences:**
- `models.manifest.json` gains a `voz` entry (`backend: "voz_tdt"`, `min_macos: "15.0"`, pinned
  revision `e11906fe59d1ce9882eb8e82ed59f78bdc8e6153`, the repository's `main` at the time);
  `models.lock.json` locks its 16 files. The repository is **not gated** on Hugging Face, so no
  token is involved. `vuho_model_paths::Backend::VozTdt` is the third variant, and the three
  `match`es on `Backend` (`wiring::load_engine`, `settings_tab::reachable_languages`,
  `test-stt-ffi`) each gained an arm — the compiler found them all, which is the point of the
  enum. `vuho_stt_engine::voz::manifest_model_id()` finds the model by backend, not by name, so
  no model id is a literal in the crate.
- **macOS 15 floor, second reason.** Canary needs 15 for int4 (ADR-022); voz needs it for the
  `<ios18>` programs and the `functionName` selector. The project floor stays 14.0 and
  Parakeet stays the default; a macOS 14 user sees "Needs macOS 15" on both rows.
- **License and attribution.** The export is under the Desert Ant Labs Source-Available
  License 1.0 (https://license.desertant.com/1.0), not a permissive one: free below 100 000
  monthly active devices per platform, a user-visible **"Powered by Desert Ant Labs"**
  attribution is required, and using it to train competing on-device models is forbidden. The
  base model remains CC-BY-4.0. Both are recorded in `packaging/ATTRIBUTION.txt` and the README.
  The in-app credit is implemented: `SttModel.attribution: Option<String>` (`#[serde(default)]`,
  so the other models need no entry) is set to "Powered by Desert Ant Labs" on the voz manifest
  entry, and the Settings tab renders it as a line under that model's row
  (`settings_tab::attribution_label(model_id)`, the same manifest-read pattern as
  `min_macos_label`, so the text is written down once). **The chosen reading of "visible to
  users":** a line in the Settings tab's model list, shown whenever the voz row is shown —
  whether or not voz is selected — satisfies it. That is a judgment about the vendor license,
  not something the license text settles; if the vendor reads it as requiring the credit on the
  overlay or an About surface, this ADR is wrong and the line moves.
- **Provisioning had a hole this backend fell into.** `scripts/fetch-model.sh` refused any model
  absent from `models.lock.json`, and `lock-model.sh` hashes files already on disk — so a
  brand-new model could not be fetched at all. The script now bootstraps: for an unlocked model
  it fetches, skips the hash check (there is nothing to check against), prints `UNLOCKED`, and
  exits **non-zero after the files land**, so no CI or packaging caller can mistake it for a
  verified fetch. Run `./scripts/lock-model.sh <id>`, commit the lock, and the next fetch is a
  verified no-op. A model that *is* locked is verified exactly as before.
- **Sizes and the DMG.** The Settings list shows 485 MB for voz next to Parakeet 496 MB and
  Canary 569 MB (`models.lock.json`'s `total_bytes`, decimal MB). `VUHO_BUNDLE_MODELS` still
  defaults to the manifest's `default_model`, so the DMG embeds Parakeet only, unchanged.
- **Tests** (all model-gated; each skips with an `eprintln` when `models/` is absent):
  `tests/voz_batch.rs` — `meta.json`/`vocab.json` versus the shipped files, the JFK quote, jfk×3
  across window seams (each half of the quote exactly three times), and no `<|…|>` special
  leaking into the transcript; `stream::session`'s
  `voz_streams_jfk_wav_and_reports_its_stop_to_result_latency` (the Canary latency test's body
  was extracted into one generic helper, `stream_jfk_and_report_stop_latency`, used by both).
  Model-free: `voz::tdt` (the walk, against a scripted decoder, including that blanks between
  zero-duration tokens keep the run from building), `voz::frontend`, `voz::meta`,
  `voz::embedding`, `voz::models::column_major_offsets`, `MlArray::f16`, the five seam
  specifications in `stream::merge`, the vocabulary's two shapes, and
  `settings_tab`'s attribution test. `cargo run -p test-stt-ffi -- --model voz` must print
  `PASS`.

**Rejected alternatives:** making voz the default — ≈ 15 % per window does not pay for a macOS
15 floor, an attribution licence and a cold compile. A separate crate — same reasoning as
ADR-022: it reuses `coreml.rs`, `vad.rs`, `stream/*`, `vocab.rs`, and Parakeet's `argmax_f32`.
The 16-lane `main` function, or `decoder_2/4/8` — one window is decoded at a time, so wider
lanes only add zeros. `MLState` for `h`/`c` — the export exposes them as ordinary tensors and
has no state input to bind. Float32 inputs — `CoreML` rejects them for an fp16 model. Hardcoding
the geometry in Rust — `meta.json` ships beside the bundles and is the only thing that cannot
drift from them; it is loaded and cross-checked instead. Sending `pad_mask` zeros for padded
frames — the obvious reading of its name, and the one that breaks the encoder; `key_bias` alone
carries the attention mask. A second vocabulary loader for the array shape — one loader, two
shapes.

### ADR-024 — Linux is a second platform: one `target_os` fork per crate, ONNX Runtime backend for Parakeet

**Status:** Accepted (2026-09-30). Amends ADR-002 and ADR-004 (what "macOS structs" means once there
are two platforms), ADR-014 (`ort` now also runs ASR), ADR-015 (the decode step abstraction and a
second seam rule), ADR-019 (platform-aware manifest) and ADR-022 (a fourth `WindowInference`
implementor).

**Context:** Vuho's owner also runs Linux (Sway on Wayland) and wants the same dictation loop
there. Nothing in the domain is macOS-specific — audio capture (`cpal`), VAD, postprocess,
settings, windowing and the seam merge already were portable in code but not in build: the engine
crate hard-depended on CoreML and a `not_macos` stub in `coreml.rs` papered over the gap, and the
manifest spoke of `min_macos` only. CoreML does not exist on Linux, so the Parakeet-TDT weights
need another runtime, and the UI, hotkey, paste and keyboard-layout code (GPUI over Metal,
`CGEventTap`, `NSPasteboard`, TIS) need Linux counterparts that are a separate, larger
workstream.

**Decision:**

1. **Sway/Wayland first; no GTK.** The first Linux target is a Sway session, using Wayland
   protocols directly. GNOME is not a target.
2. **One compile-time fork per crate, no stubs.** Code that exists on one OS only is gated with
   `#[cfg(target_os = …)]` at the module or item level and does not exist on the other OS.
   `vuho-stt-engine` has its fork in `lib.rs` (plus `canary/mod.rs` and `parakeet/mod.rs`, which mix
   CoreML and OS-neutral code): the CoreML backends, `mic_permission` (the AVFoundation probe;
   Linux has no permission concept, capture either works or fails in `start_capture`) and
   `EngineError::CoreMl` are macOS-only; `EngineError::Onnx` and the ONNX engine are Linux-only;
   `EngineError::ModelForOtherOs` exists everywhere. The `not_macos` stub in `coreml.rs`, the
   never-constructed `AudioError::PermissionDenied` and the off-macOS warning in `build.rs` are
   deleted. Data crates do not use `cfg` for OS questions; they ask `vuho_model_paths::{Os,
   HOST_OS}`.
3. **One chokepoint where a manifest backend meets the OS.** `HostBackend` has per-OS variants
   (macOS `ParakeetTdt`, `CanaryAed`, `VozTdt`; Linux `ParakeetTdtOnnx`).
   `host_backend(&SttModel) -> Option<HostBackend>` is the only function that maps the manifest's
   `Backend` to the host, and `load_engine(model_id, folder) -> Box<dyn TranscriptionEngine +
   Send>` is the only constructor callers use (`wiring::load_engine_and_session` and
   `test-stt-ffi`). `wiring::selected_model_id` falls back to the host's default, with a warning,
   for an unknown model or one built for the other OS. A test asserts `host_backend(m).is_some() ==
   (m.requires.os() == HOST_OS)` for every manifest model, so the manifest's `requires` and the
   engine's `cfg` gates cannot drift.
4. **Manifest (see ADR-019's amendment).** `requires` replaces `min_macos`; `default_model` is
   per OS; the Linux default is `parakeet-tdt-0.6b-v3-onnx` (`istupakov/parakeet-tdt-0.6b-v3-onnx`
   at `8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce`, CC-BY-4.0, int8, four files, 670,619,706 bytes,
   locked). The Settings list shows every model, with "Linux only"/"macOS only" on the other OS's
   rows, so the macOS UI lists the ONNX row as "Linux only".
5. **ONNX Runtime 1.22 via `ort = "=2.0.0-rc.10"`, CPU only.** The exact pin is forced:
   `voice_activity_detector` already depends on that `ort`, and `ort-sys` is a `links` crate, so
   only one version can exist in the dependency graph; a second `ort` for ASR is not possible.
   Intra-op threads = physical cores. `onnx.rs` wraps a session (named tensors in, owned tensors out,
   declared signatures validated at load, mismatch = `LoadFailed` naming the tensor), one `Mutex`
   per `ort::Session` because `run` takes `&mut self`, which makes the models `Send + Sync`
   without `unsafe`. The CoreML `SendModel` keeps its per-type `unsafe impl`s and delegates
   `WindowInference`. `StreamingEngine<M: WindowInference + Send + Sync>` holds an `Arc<M>` so one
   model serves the session thread and the engine handle.
6. **The decode loop takes a `TdtStep`** (ADR-015's amendment). The ONNX export fuses the
   prediction net and joint into one graph (`decoder_joint`: `encoder_outputs [1,1024,1]`,
   `targets` i32 `[1,1]`, `target_length` i32 `[1]`, `input_states_1/2 [2,1,640]` → `outputs
   [1,1,1,8198]` = 8193 tokens incl. blank 8192 + 5 duration bins, plus `output_states_1/2`), so a
   loop that calls "decode" then "joint" cannot express it. `score` never advances the state,
   `accept` does, and blank frames call `score` only. The other two ONNX graphs: `nemo128.onnx`
   (`waveforms` f32 `[B,N]` + `waveforms_lens` i64 → `features [B,128,T]`) and the encoder
   (`audio_signal` + `length` i64 → `outputs [B,1024,T']`, channels first, transposed to
   frames×1024, + `encoded_lengths`). Audio is fed at its real length: the preprocessor
   normalizes over valid frames only, so zero-padding to 15 s would change the features.
   `vocab.txt` (`piece id` per line, 8193 lines) maps `▁` to the leading-space convention of the
   CoreML JSON vocab. A failed warm-up inference is fatal (`LoadFailed`), like voz.
7. **Toolchain.** `devbox.json` provides Rust (rustup into a project-local `.devbox/`, version
   pinned to 1.100.1 by `rust-toolchain.toml`) and the native libraries (ALSA, OpenSSL, Wayland,
   xkbcommon, Vulkan, fontconfig, python3); Linux commands run as `devbox run -- cargo …`. CI has
   an `ubuntu-24.04` job running `cargo fmt --check`, `clippy -D warnings` and tests over
   `LINUX_CRATES`: `vuho-domain`, `vuho-postprocess`, `vuho-model-paths`, `vuho-settings`,
   `vuho-model-fetch`, `vuho-audio`, `vuho-stt-engine`, `test-stt-ffi`. `vuho-ui`,
   `vuho-os-integration` and `vuho-dictation` remain macOS-only.

**Measured** (this development machine: NixOS, aarch64, 8 cores, CPU only): `OnnxParakeetModels::load`
≈ 1.0–1.4 s release (3.7–4.5 s debug); one full 15 s window ≈ 255–262 ms release (0.4–1.0 s
debug); jfk.wav (11 s) ≈ 185–217 ms release; jfk×3 (33 s) ≈ 729 ms release.
`cargo run --release -p test-stt-ffi` prints `PASS`. Not measured: any x86_64 machine, a real
microphone session, a cold model cache.

**Int8 accuracy, and the seam rule it exposed.** The jfk×3 transcript is content-correct at every
seam, but the third repetition loses punctuation and one seam capitalizes "Ask" — a window-tail
artifact of the int8 decode, not fixed. The same test exposed a real merge defect: the window edge
cut "ask" and the decoder guessed "asked", leaving a stray ending in the committed text. That is the
`extends_cut_word` rule added to `merge_without_word_run` (ADR-023's amendment note), which applies
to every backend.

**Consequences:**
- Adding a backend is one `HostBackend` variant, one arm in `host_backend`, one in `load_engine`;
  forgetting one is a compile error on the OS that has it.
- macOS builds are unchanged in behaviour; the `TdtStep` refactor keeps CoreML's call sequence.
  It could only be verified by macOS tests the Linux author could not run, so the first macOS build
  after this change must run `cargo test`, `cargo test -p vuho-ui --no-default-features --features demo` and the
  `test-stt-ffi` gate for all three CoreML models.
- Two ORT-era facts to keep in mind: `ort` is now a dependency of ASR, not only VAD; and the
  pin means upgrading `voice_activity_detector` and `ort` is one coordinated change.

**Deferred** (none of it exists; `TODO.md` tracks each): the Linux UI, as a `gpui` from Zed's git
tree with a wlr layer-shell overlay (crates.io `gpui 0.2.2` has no layer-shell); `vuho --toggle`, a
CLI that triggers the running instance (Sway binds it to a key; there is no global-hotkey
protocol to tap on Wayland); paste via `wl-clipboard-rs` plus a `zwp_virtual_keyboard_v1` synthesized
chord, chosen by the focused window's `app_id` (terminals want Ctrl+Shift+V, the rest Ctrl+V);
keyboard-layout detection through Sway IPC; a `ksni` tray; Canary and voz on Linux (CoreML-only
assets today); GNOME; an `evdev` CapsLock trigger; a Silero VAD that calls `ort` directly instead
of through `voice_activity_detector`.

> **Amended — the Linux UI exists (WP4).** `vuho-ui` builds on Linux, on `gpui-pre =0.3.16`
> (a crates.io snapshot of Zed's gpui with `WindowKind::LayerShell`). Its fork is `src/macos/` /
> `src/linux/`, imported as `platform`, plus `settings_tab/{macos,linux}.rs`; both export one seam:
> the panel surface, the tray, the dictation trigger, the permission set, the entry point.
> - **Panel.** An `Overlay`-layer layer-shell surface, namespace `vuho`, anchored to the bottom
>   edge (the compositor centers it) with the same 120 px margin as macOS, no exclusive zone, and
>   `KeyboardInteractivity::None` — it never takes focus, so the paste lands in the focused app.
>   A tab switch calls `Window::resize`, which gpui turns into `set_size`; a bottom-anchored
>   surface grows upward, which is ADR-021's invariant. A layer surface cannot be ordered out
>   and gpui ignores `show: false` on Wayland, so *hidden* is "paints nothing + empty input
>   region"; closing and reopening the window instead would invalidate every `WindowHandle`.
> - **Trigger.** `vuho --toggle` is parsed before GPUI starts and exits (1 if no instance
>   answers); a plain `vuho` claims the single-instance lock before any window opens (a second
>   launch exits 1); the claimed socket starts serving once `wire_production` returns the command
>   sender. The Settings tab shows the `exec vuho --toggle` binding hint instead of presets.
>   A server that stops on its own (`ToggleServer::failures`) is watched by the `vuho-toggle-watch`
>   thread and becomes `HotkeyState::Failed { reason }`, shown in the Settings tab, the panel and
>   the tray, because a dead toggle key otherwise fails silently.
> - **No key bindings, no permissions.** With no keyboard interactivity GPUI key bindings could
>   never fire, so Linux registers none; Linux's `Permission`/`Access` are empty enums, so the
>   permission gate, rows and poll are inert by type, not by a flag.
> - **Tray.** `ksni` 0.3.8 with the `blocking` API on the `async-io` runtime zbus already uses
>   (no tokio), `assume_sni_available(true)`; the same menu as macOS; freedesktop icon names for
>   the shared `TrayIcon` mapping.
>
> - **Paste chord in process.** The chord is tapped on a `zwp_virtual_keyboard_v1` Vuho creates
>   per paste (`wayland-client` + `wayland-protocols-misc`), not by spawning `wtype`: no extra
>   package, and no `/dev/uinput`, which target machines may lock. It uploads a static,
>   self-contained three-key XKB keymap, so `v` is `v` on any layout. Every wait has a 2 s deadline.
> - **Session start.** A systemd user unit (`packaging/linux/vuho.service`, `WantedBy=graphical-session.target`)
>   starts Vuho, not a Sway `exec`; the user enables it once.
>
> CI's `linux` job moved to a `fedora:44` container (rustup honouring `rust-toolchain.toml`) and
> covers `vuho-os-integration`, `vuho-dictation` and `vuho-ui`, including the demo build. Not yet
> run on a live compositor; `TODO.md` lists what is unverified.

**Rejected alternatives:** GTK for the UI — Sway/Wayland first, and GPUI is already the UI. Stubs for
the other OS's types — they let code compile that cannot work, which CONSTITUTION's fail-early
rule forbids. Making the OS fork a trait (ADR-004) — platform variation is fixed at build time, so
a trait adds a runtime seam with no second implementor on the same build. Converting the CoreML
models for ONNX ourselves — `istupakov`'s export of the same weights exists and is pinned.

---

---

## Target architecture (after these ADRs)

**Crates (eleven total — `vuho-audio` reinstated, ADR-013; `vuho-model-paths` added, ADR-019;
`vuho-cleanup` deleted when ADR-017's LLM cleanup experiment was reverted; `vuho-model-fetch`
added, ADR-020; no Swift package, ADR-014):**
- `vuho-domain` — types/events/commands, no deps, no platform code. `DictationCommand::Toggle`;
  `PartialTranscript { confirmed_text, unconfirmed_text }` (both producer-supplied, ADR-018);
  `TranscriptSegment`/`TranscriptionResult`; `ModelStatus` (ADR-020).
- `vuho-audio` *(reinstated, ADR-013)* — `cpal` capture thread owning the `!Send` `Stream`, `rtrb`
  ring buffer, `rubato` resample to 16 kHz mono, device enumeration, `AVCaptureDevice` mic
  permission (`objc2-av-foundation`, macOS only; ALSA via `cpal` on Linux). No `vuho-*` dependencies — a leaf crate the engine consumes.
- `vuho-stt-engine` — `TranscriptionEngine` **trait** + four backends behind one
  `WindowInference` seam (ADR-022, ADR-023, ADR-024), constructed only through `load_engine`;
  the first three below are macOS-only, the fourth Linux-only: `ParakeetEngine` (four Parakeet-TDT `.mlmodelc`
  components, greedy TDT decode, native CoreML per ADR-014), `CanaryEngine` (four Canary-1B-v2
  components, greedy attention encoder-decoder, no KV cache) and `VozEngine` (Desert Ant Labs'
  fp16 re-export of Parakeet-TDT: three components, a fused decoder scoring eight frames per
  call, macOS 15+) and `OnnxParakeetEngine` (Parakeet-TDT int8 through ONNX Runtime, CPU, ADR-024). `StreamingEngine<M>` holds the
  shared batch windowing and streaming session lifecycle, so each engine is a thin wrapper.
  Also owns the Silero VAD wrapper (`vad.rs`, `voice_activity_detector`).
- `vuho-dictation` — session state machine: `Toggle`/`Start`/`Stop` → `start_or_stop`; wires
  engine events → `DictationEvent`s; on stop → cleanup → inject (`handle_stop` +
  `emit_result`, split per CONSTITUTION rule 28).
- `vuho-postprocess` — rule-based text post-processing: filler removal, spacing normalization,
  newline collapse. No external deps beyond `vuho-domain`.
- `vuho-os-integration` — `objc2` impls: CapsLock/chord hotkey (`CGEventTap`), `inject_text`
  (`NSPasteboard` + `CGEvent` Cmd→V), TIS language detection, clipboard. No `arboard` anywhere.
  Settings-free — the `HotkeySetting` → hotkey-config mapping lives in `vuho-ui`.
- `vuho-settings` — serde-only persistence: `HotkeySetting` preset, microphone device name, and
  `speech_model: Option<String>` (`None` = the manifest's `default_model`, so no model id is
  ever a literal in this crate), atomic load/save to `~/.config/vuho/settings.json`.
- `vuho-model-paths` *(new, ADR-019)* — std-only chokepoint crate: embeds `models.manifest.json`
  at compile time, exposes typed manifest accessors and the single `resolve_model_folder`
  env-var → bundle (macOS only) → workspace-dev → user-data (ADR-020) resolution chain, plus the
  embedded `models.lock.json` accessors, the shared `atomic_write` helper, and the
  `Os`/`HOST_OS`/`Requires` OS-identity types (ADR-024). No macOS-specific dependencies.
- `vuho-model-fetch` *(new, ADR-020)* — the **only** crate in the workspace permitted to perform
  network I/O: `availability(model_id) -> ModelAvailability` / `availability_all()` (the
  sidecar-and-lock verification chokepoint, scoped to the user-data candidate only),
  `delete(model_id)` (refused for anything but a `ModelSource::UserData` tree, ADR-022), and
  `download(model_id, progress_tx)` (hf-hub 1.0, Xet-first with automatic
  HTTPS fallback; clears any leftover `<dir>.partial` → fetches into a fresh `<dir>.partial` →
  fully verifies it → writes the sidecar **inside** `<dir>.partial`, only once verification has
  passed → atomically renames `<dir>.partial` to `<dir>`, promoting the verified bytes and their
  sidecar together). Depends on `vuho-model-paths` and `vuho-domain`.
- `vuho-ui` — *(macOS and, since ADR-024's WP4 amendment, Linux: layer-shell panel, `ksni` tray, `vuho --toggle`)* GPUI: a single non-activating, always-mouse-interactive panel (`panel::PanelRoot`,
  ADR-021) painted one way — a tabbed Overlay/Settings window whose height follows the active tab;
  the Settings tab holds the mic + hotkey-preset dropdowns, save-on-change, live hotkey rebind, and
  the ADR-016/ADR-020 permission + model provisioning rows; produces the `vuho` binary. Status-bar
  menu, quit hotkey `Cmd+Option+Shift+Q`, `Cmd+,` opens the panel on Settings (`LSUIElement`, no
  Dock icon).
- `test-stt-ffi` — batch STT regression binary; the deterministic `PASS`-on-`jfk.wav` gate.

**No Swift engine package** — the row this table used to have for one is gone; there is no
Swift anywhere in the project (ADR-014).

**Streaming data flow (target — batch path below is shipped; the streaming half is marked
in-progress per ADR-015):**
```
CapsLock tap (vuho-os-integration, objc2 CGEventTap)
  → DictationCommand::Toggle → DictationPipeline (start)
    → detect_language() [TIS] → engine.start_stream(language, device)
      → [IN PROGRESS] vuho-audio::start_capture (cpal thread, 16 kHz mono chunks)
        → session thread: VAD-gated windowed re-inference (ADR-015) → crossbeam
          → DictationEvent::PartialTranscript / Activity{level: real RMS}
            → GPUI overlay: live text + green light + waveform (real audio energy, ADR-013)
CapsLock tap again → DictationPipeline (stop)
  → engine.stop_stream → final TranscriptionResult
    → vuho_postprocess::postprocess(text, language) [rule-based: filler removal, spacing,
      newline collapse] → os-integration::inject_text
      (NSPasteboard + CGEvent Cmd→V) → lands in the previously-focused app (overlay never took focus)
```
**Batch path (shipped, exercised by `test-stt-ffi`):**
```
jfk.wav → ParakeetEngine::transcribe(samples, language)
  → windower::plan (15 s windows, 2 s overlap, 13 s advance, end-aligned final window)
    → per window: Preprocessor → ParakeetEncoder_15s → tdt_greedy (Decoder + Joint, LSTM
      state threaded across the whole session) → stream::merge (overlap dedup)
  → TranscriptionResult { segments, full_text, language }
```

## Implementation roadmap

Phases 0–4 below (rename spike, streaming engine, OS integration, pipeline, overlay PoC,
packaging) were the original WhisperKit-era sequencing and are superseded in substance by the
PR1–PR6 sequencing that actually shipped the Parakeet-TDT rewrite:

0. ~~Rename spike + build automation~~ — moot; there was nothing left to rename once WhisperKit
   was retired wholesale rather than renamed (ADR-003/005 Superseded).
1. **Teardown + provisioning** (done) — WhisperKit/Swift/FFI removed entirely;
   `scripts/fetch-model.sh` provisions the Parakeet-TDT + Silero VAD models. (ADR-008/014)
2. **`vuho-audio` + VAD + deps** (done) — cpal capture thread, rubato resample, `rtrb` ring,
   `AVCaptureDevice` permission; `voice_activity_detector` wrapper. (ADR-013)
3. **CoreML batch engine** (done) — `ParakeetEngine::transcribe` via `objc2-core-ml`; the
   `test-stt-ffi` `PASS` gate is green. (ADR-014)
4. **Streaming orchestrator + UI parity** (done) — live `start_stream`/`stop_stream`,
   VAD-gated cadence, cross-window resync fix (fresh per-window decoder state + word-level
   seam merge; `TdtFrameNavigation` proved orthogonal). (ADR-015)
5. **Docs, ADRs, final sweep** (this document) — ADR-013/014/015, superseded/amended ADRs,
   CLAUDE.md/README.md rewrite.

OS integration (CapsLock hotkey, `inject_text`, TIS language, clipboard — ADR-002/007/009/011),
the GPUI overlay (ADR-006), and packaging (ADR-008) were completed earlier in the project's
history (Phase 02–05, predating the Parakeet rewrite) and are unaffected by the engine swap
except where amended above.

## Verification

- **Linux batch gate (ADR-024):** `devbox run -- cargo run --release -p test-stt-ffi` with the `parakeet-tdt-0.6b-v3-onnx` model provisioned prints `PASS`; `tests/onnx_batch.rs` covers jfk.wav and the jfk×3 seam check. CI's `ubuntu-24.04` job runs fmt, clippy `-D warnings` and tests for the Linux-ready crates (no model, so model-gated tests skip).
- **Batch regression (CI-able, no mic; shipped):** `cargo run -p test-stt-ffi` — file-based
  `transcribe` on `jfk.wav` asserts the JFK quote. The deterministic gate; `-- --model
  canary-1b-v2` and `-- --model voz` (ADR-022/ADR-023) run it against the other backends.
- **Streaming smoke (shipped, ADR-015):** the non-ignored, model-gated
  `stream::session` test drives `run_session` with `jfk.wav` in 100 ms chunks and asserts a
  `PartialTranscript` arrives before the final result containing the quote; `streaming_smoke`
  remains as an `#[ignore]`d live-mic variant.
- **Focus/injection:** with the overlay visible, run a session while a text editor is frontmost;
  confirm text is injected there and the overlay never stole focus (ADR-006 criterion 1).
- **Language:** switch macOS keyboard input source; confirm the session's language argument to
  `engine.start_stream`/`transcribe` matches (ADR-009).
- **Overlay PoC:** manual — transparent, click-through, above menu bar, non-activating (ADR-006 criteria).
- **Mic permission:** deny microphone access in System Settings; confirm
  `DictationEvent::Error { recoverable: false }` fires synchronously from
  `mic_authorization_status()` rather than only surfacing after a failed capture attempt (ADR-012).
- **Model/attribution provenance:** `otool -L target/release/vuho | grep -viE '/usr/lib|/System'`
  finds no non-system dylib (ort statically linked, ADR-014); `Contents/Resources/ATTRIBUTION.txt`
  exists in a packaged bundle (ADR-008).
- **Lints/tests:** `cargo clippy --workspace --all-targets` clean (CONSTITUTION rules; known
  `block 0.1.6` upstream warning aside), `cargo test --workspace` green (plain `cargo test` —
  nextest was planned but is not installed).
