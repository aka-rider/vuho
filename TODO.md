# TODO

- `crates/vuho-ui/src/wiring.rs`'s `run_provisioning_loop` is ~112 lines, over the
  CONSTITUTION rule 28 40-line guideline. It predates the WP7 code-review pass and needs
  decomposition (e.g. splitting the `crossbeam_channel::select!` arms into named helpers) —
  left untouched by WP7 to keep that pass scoped to the findings it was asked to fix; flagged
  here per WP7 finding F19 rather than silently skipped.
- `crates/vuho-ui/src/panel.rs`'s `PanelRoot::render_idle_status` is ~59 lines, also over the
  CONSTITUTION rule 28 guideline (it was already ~50 lines before WP7 — F11's fraction-lookup
  and F16's padding-chokepoint fixes both had to touch it, adding a few more). Not one of the
  five functions WP7's F19 named for refactor, so left as pre-existing tech debt rather than a
  drive-by refactor outside that finding's scope — needs the same kind of split
  `render_speech_model_section`/`render_mic_row`/`render_permission_row` got in this same pass
  (e.g. extracting the headline/sub-line block and the Downloading-progress-bar block).
- WP8 (final re-review pass, G9) found the rest of the rule-28 ledger incomplete; appending the
  remaining offenders it found rather than silently leaving them off, per the same finding class
  as F19 above. None of these were touched beyond what WP8's other fixes (G1-G8) required — no
  drive-by refactor:
  - `crates/vuho-ui/src/event_loop.rs`'s `apply_events` is ~85 lines (already ~79 before WP8; G4
    added `maybe_show_hud_for_outcome`'s call).
  - `crates/vuho-ui/src/settings_tab.rs`'s `render_hotkey_row` is ~57 lines.
  - `crates/vuho-ui/src/panel.rs`'s `render_tab_button` is ~49 lines.
  - `crates/vuho-ui/src/status_bar.rs`'s `install` is ~49 lines.
  - `crates/vuho-ui/src/overlay.rs`'s `handle_event` is ~48 lines.
- **Esc-to-close regression (ADR-021, single-presentation revision):** `Esc` and `Cmd+,` are gpui
  *window* keybindings, dispatched only to the key window — and the panel now sets
  `setBecomesKeyOnlyIfNeeded: true`, so it is essentially never key, meaning both bindings almost
  never fire in practice. The panel stays closable via its tab-strip "✕" button and the tray-icon
  toggle, so this is not a dead end, just a missing convenience. Possible follow-up: a global
  `CGEventTap`-based `Esc` (parallel to the existing hotkey tap in
  `vuho-os-integration/src/macos/hotkey.rs`) that calls `panel::hide` directly instead of relying on
  gpui's key-window-scoped action dispatch. Not built — out of scope for that revision.
- `scripts/fetch-model.sh`'s `hf_list_files_recursive` swallows the `curl` error (`|| true`), so a
  failed HF tree listing reports only "failed to list <dir> via the HF tree API" and hides the
  real HTTP status (rate limit, 5xx, offline). It also calls the tree API even when every file of
  that directory is already on disk, so an "idempotent" re-fetch fails offline or under rate
  limiting for no reason. Observed once as a transient "failed to list
  ParakeetDecoder.mlmodelc via the HF tree API" that passed on retry. Fix: keep `curl`'s status
  and stderr in the error message, and skip the listing when the lock already names every file
  and each is present at its locked size. Found during ADR-023; left alone to keep that change
  scoped.
- `ParakeetModels::load` and `CanaryModels::load` log a failed warm-up inference and carry on, so
  the failure only surfaces at the first real session. voz's `VozModels::load` now turns a failed
  warm-up into `EngineError::LoadFailed` (fail at load, not at first session); the other two
  backends should follow it so a broken model is refused when it is selected. Found while
  repairing the voz backend; left alone to keep that change scoped.
- **Linux UI and desktop integration (ADR-024):**
  - The Linux UI is built but has never run on a live compositor (the dev VM has none; WP5 runs it on Sway). Unverified there: the layer-shell surface's placement and its resize on a tab switch; that a hidden panel (unpainted, empty input region) is truly invisible and click-through; the `ksni` tray in swaybar/Waybar and its freedesktop icon names (`audio-input-microphone`, `media-record`, `dialog-warning`) in the installed icon theme; paste (`inject_text`, including the in-process virtual keyboard: that Sway hands the seat back to the physical keyboard's keymap and layout group when ours is destroyed, and that Xwayland apps accept the static keymap) and the Sway layout watcher against a real session; the `vuho.service` user unit starting with the session.
  - A hidden Linux panel is still a mapped (transparent) `Overlay`-layer surface, which may keep Sway from direct-scanout of a fullscreen window underneath. If that costs power in practice, unmap it instead: close the window on hide and reopen it on show, which means every `WindowHandle<PanelRoot>` holder (the drains, the tray hop, the Settings tab) must go through one re-resolvable handle.
  - The Linux tray's "Open Vuho" behaves like the macOS one (`UiCommand::OpenPanel`: toggle the panel, landing on the last tab). With no key bindings on Linux (the layer surface takes no keys, so there is no ⌘, equivalent), Settings is one click on its tab away; give the tray a direct "Settings…" item if that proves annoying.
  - Canary and voz on Linux (their assets are CoreML-only).
  - GNOME support (Sway/Wayland is the first target).
  - `evdev` CapsLock trigger on Linux.
  - Silero VAD calling `ort` directly instead of through `voice_activity_detector`, which forces the exact `ort = "=2.0.0-rc.10"` pin.
- Linux real-microphone smoke test: the equivalent of macOS's `#[ignore]`d `streaming_smoke`; only file-driven tests exercise the ONNX streaming session today.
- `crates/vuho-stt-engine/src/parakeet/models.rs` keeps a private `ENCODER_DIM` duplicate of `tdt::ENCODER_DIM`. One-line cleanup (use the shared constant); left because that file only compiles on macOS and the Linux author could not verify the change.
- `CLAUDE.md` says the first unlocked `./scripts/fetch-model.sh <id>` prints `UNLOCKED` and exits non-zero, but the Linux run for the ONNX model exited 0. Pre-existing discrepancy between the docs and the script; verify on macOS which is right, then fix the script or the docs (CLAUDE.md now flags it as unverified).
- `vuho-ui` is pinned to `gpui-pre =0.3.16`, an unofficial snapshot of Zed main published by a third party. Move to the official `gpui` once a crates.io release has `WindowKind::LayerShell`; until then each snapshot bump may break the API (0.2.2 → 0.3.16 made `open_window` async and `AsyncApp::update` infallible).
- ONNX int8 jfk×3 loses punctuation on the third repetition and capitalizes one seam as "Ask" (a window-tail artifact of the int8 decode); content is correct. Not investigated whether it is the model or the seam merge.
- **Linux packaging follow-ups** (`packaging/rpm/vuho.spec`):
  - COPR: its builds are offline, so the spec would need `cargo vendor` (vendored sources in `Source1`) and Fedora's `onnxruntime-devel` 1.22.2 linked through `ORT_LIB_LOCATION` instead of `ort`'s `download-binaries`. Today's `%build` needs network.
  - aarch64 RPMs: the spec is `ExclusiveArch: x86_64`; nothing built or ran on aarch64 Fedora, and the repo layout and `release-vuho.yml` only know `fedora/44/x86_64`.
  - `License:` is the workspace's `MIT` only; the binary statically links Rust dependencies under other licences. Aggregate them (e.g. with `cargo about`) into the tag and a shipped notices file.
  - Pre-release tags (`v1.2.0-rc.1`) skip the RPM job: RPM's `Version` needs `~` instead of `-`, which would also change the asset name `release-vuho.yml` downloads.
  - Spec build requirements are researched from the gpui-pre 0.3.16 dependency tree, not from a real build: `pkgconfig(wayland-client)` is a guess (the library is dlopen'd), and `libxkbcommon-devel`/`vulkan-loader-devel` were left out. Correct the list the first time `vuho-ui` builds on Fedora.
- **Streaming lost "ask" once in four live jfk.wav runs on vekrona (x86_64, ONNX):** the session
  pasted "And so my fellow Americans and not What your country can do for you." The partial
  shown while "ask" was still being spoken already read "…Americans and", so the window edge cut
  "ask", the decoder guessed "and", and the seam merge kept the committed guess because "and" and
  "ask" are unrelated words (`merge_without_word_run` drops the fresh copy). The three other runs,
  same audio through a virtual PipeWire source, were exact. Reproduce by playing jfk.wav into a
  `module-remap-source` while `vuho` runs with `PIPEWIRE_NODE` set to it, a few seconds after
  `vuho --toggle`; the leading silence length seems to matter.
- gpui-pre on Linux logs `failed to load font ".SystemUIFont"` at every new text style (gpui's
  default family has no Linux alias); text falls back to a system font and renders fine. Fix
  upstream or set an explicit Linux font family on the panel root.
