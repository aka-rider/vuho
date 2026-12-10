# Handover: Vuho on Linux (branch `linux-app`)

Written 2026-12-10. Delete this file when the goal below is met.

**Goal:** Vuho is published as an `.rpm` through COPR, and it is installed and running on vekrona, the
maintainer's Fedora 44 Sway machine.

**Where it stands:** the app works end to end on vekrona from a locally built binary, and the RPM builds
and installs. Nothing is published yet. The `v1.1.0` tag, the package repository and the vekrona install
all wait on the maintainer. `TODO.md` holds the COPR plan; this file holds the state, the environments and
the gotchas.

## 1. What is done and verified

| Item | Evidence |
|---|---|
| Linux app (ADR-024): layer-shell overlay, `ksni` tray, `vuho --toggle`, Sway layout watcher, paste | Run on vekrona from `/home/xiii/wrk/vuho-e2e/dist-e2e/vuho` |
| Overlay sits bottom-centre and never takes focus | Seen on vekrona |
| Tray icon and menu | Seen in vekrona-shell, the Quickshell bar that owns `org.kde.StatusNotifierWatcher` |
| First-run model download from the Settings tab | The maintainer clicked Download; the engine loads in 1.6–3 s |
| Transcription, waveform, partial transcript | The maintainer: "transcription works correctly, I see Kennedy speech" |
| Paste into ghostty (Ctrl+Shift+V) and zenity (Ctrl+V) | Works, also with the Ukrainian layout active; the layouts are unchanged afterwards |
| RPM `vuho-1.1.0-1.fc44.x86_64.rpm` (about 20 MB) | Built in the ops VM, `rpmlint` 0 errors and 1 warning (no man page), installs in a clean `fedora:44` container, every `ldd` library resolves, `vuho --bogus` exits 2. A copy is at `/home/xiii/wrk/vuho/dist/` |
| Branch `linux-app` | Pushed to `origin` at `e569e2e`; the host checkout and the VM agree |

**Not verified yet:**

- Paste into Firefox.
- The `vuho.service` user unit starting with the Sway session.
- A live microphone. All runs so far used `jfk.wav` played through a virtual PipeWire source.
- CI on `linux-app`. The workflow runs only on `main` and on pull requests, so the branch needs a draft PR.
- macOS after the move to `gpui-pre =0.3.16`. Only CI can build it here; a person must smoke-test the `.app`
  on a Mac.

## 2. Next steps, in order

**The maintainer does:**

1. Open a draft PR from `linux-app` into `main` on aka-rider/vuho, so the macOS and `fedora:44` CI jobs run.
2. Choose the channel. The goal names COPR, and `TODO.md` has the COPR plan. The signed GitHub Pages repository
   `aka-rider/rpm` is built and documented (`packaging/rpm-repo/README.md`) but was never created. Doing both
   doubles the upkeep, so pick one.
3. Do the one-time setup for the chosen channel: the COPR account and API token, or the `aka-rider/rpm`
   repository, signing key and secrets. The steps are in `TODO.md` and in `packaging/rpm-repo/README.md`.
4. Approve the `v1.1.0` tag. No agent pushes a tag or creates a repository without this approval.

**The agent then does:**

1. Tags `v1.1.0` and watches `release.yml`. Its `linux-rpm` job uploads the RPM to the GitHub release.
2. Publishes the package through the chosen channel and checks that `dnf` installs it with signature
   checking on.
3. Fills in the two placeholders on vekrona's `vuho` branch: the public key and its fingerprint (section 5).
   If the channel is COPR, the repo file changes too.
4. Verifies the vekrona branch in the `vekrona-dev` VM, never on the host.
5. Asks the maintainer to merge the vekrona branch and run `./install.sh`.
6. Confirms on vekrona:
   - `rpm -q vuho` shows `1.1.0`.
   - `systemctl --user is-active vuho.service` prints `active`.
   - Hyper+d dictates into ghostty and Firefox.

**Shortcut:** to run the package before anything is published, the maintainer can install it directly:

```sh
sudo dnf install /home/xiii/wrk/vuho/dist/vuho-1.1.0-1.fc44.x86_64.rpm
systemctl --user enable --now vuho.service
```

## 3. Environments

| Name | What | How to reach it |
|---|---|---|
| vekrona (host) | Fedora 44 x86_64, 30 GB RAM, Sway, podman 5.8.9. No cargo, no `gh` | Local shell |
| yolobox `ops` VM | NixOS, devbox, podman, 16 GB RAM, 24 cores | `ssh agent@lima-ops '<cmd>'`, which runs zsh. `yo -m ops enter` needs a terminal |
| Vuho repo in the VM | `/home/agent/wrk/vuho`, branch `linux-app` | The host remote `box` points to `agent@lima-ops:wrk/vuho` |
| VM build helper | `~/vuho-e2e-build/build.sh <git-ref>`, with the podman volume `vuho-e2e-cache` | Builds a Fedora 44 binary; copy it to the host with `scp` |
| vekrona-dev VM | The maintainer's VM for testing vekrona changes | Uses 3.7 GB on the host |
| vekrona repo | `/home/xiii/wrk/vekrona`. Leave the maintainer's uncommitted edits there alone | — |
| vekrona Vuho work | Worktree `/home/xiii/wrk/vekrona-vuho`, branch `vuho`, commit `8a2018ef`, not pushed | — |

## 4. Gotchas

### Machine and process

- **Heavy builds OOM the host.** The yolobox VM holds 16 GB of the host's 30 GB, leaving about 4 GB free.
  Two concurrent `cargo build --release` runs of `vuho-ui` killed the machine once. Build only in the ops VM,
  one build at a time, with `CARGO_BUILD_JOBS=6` and `podman run --memory=8g` (`build-rpm.sh`'s defaults).
- **Never wait on a job with `while pgrep -f <pattern>`.** The pattern also matches the waiting shell's own
  command line, so the loop never ends. Two such loops ran for about 42 hours. Use a background job with a
  completion notification, or `wait $pid`.
- **Agents never run `sudo` on vekrona.** The maintainer runs `! sudo …` in the prompt.
- **No AI attribution** in commit messages.

### Build and packaging

- **The spec's `%build` needs network.** `ort`'s `download-binaries` feature fetches ONNX Runtime during
  `cargo build`, and cargo fetches the crates. COPR therefore needs `--enable-net on`, and Koji (always
  offline) cannot build it as is. See the COPR plan in `TODO.md`.
- **COPR rebuilds the SRPM without our `--define "vuho_version …"`,** and the spec refuses to build without
  it. The SRPM must carry a spec stamped with `%global vuho_version X.Y.Z` (`TODO.md`).
- **ONNX Runtime is linked statically.** The binary needs no `libonnxruntime.so`.
- **Dependencies loaded with `dlopen` are invisible to rpm's dependency scan.** The spec lists
  `vulkan-loader`, `mesa-vulkan-drivers` and `libwayland-client.so.0()(64bit)` by hand. rpmlint rejects
  `Requires: libwayland-client` (`explicit-lib-dependency`), so the soname form is required.
- **`-lxkbcommon` must be installed at build time.** It comes from `BuildRequires: pkgconfig(xkbcommon)`.
  OpenSSL, fontconfig and the Wayland development packages are not needed; they were guesses and were removed.
- **Fedora 44's own `rust` is 1.100.0.** The workspace's `rust-version` is `1.100`, so it is enough, while
  `rust-toolchain.toml` pins 1.100.1 for devbox. Fedora's cargo ignores `rust-toolchain.toml`.
- **`build-rpm.sh` builds from `git archive HEAD`.** It refuses a dirty tree and pre-release versions;
  RPM's `Version` needs `~` in place of `-`.
- **No macro syntax in spec comments.** rpm expands macros inside comments too.

### Runtime on Sway

- **Paste uses an in-process `zwp_virtual_keyboard_v1`,** created for each paste. `wtype` is not installed
  on vekrona, and `/dev/uinput` is locked to xremap. The keymap is a fixed three-key XKB map, so `v` is `v`
  on every layout.
- **The paste chord follows xremap's terminal list:** `com.mitchellh.ghostty`, `foot`,
  `org.wezfurlong.wezterm`, `vekrona.agent` and `vekrona.perf` get Ctrl+Shift+V, every other app Ctrl+V.
  On vekrona, xremap maps Super+V to these chords. If that list changes in vekrona, change Vuho's terminal
  set in `crates/vuho-os-integration/src/linux/inject.rs` too.
- **Clipboard readiness is observed, not timed.** `inject_text` waits until pasting the clipboard yields the
  text it set (500 ms limit), then sends the chord.
- **A hidden panel is still a mapped layer surface:** nothing is drawn and its input region is empty. A
  layer surface cannot be ordered out. Possible power cost: see `TODO.md`.
- **The layer surface takes no keyboard input,** so Linux has no keyboard shortcuts in Vuho. Quit, Open and
  Start/Stop live in the tray.
- **Only one Vuho runs at a time.** An `flock` on `$XDG_RUNTIME_DIR/vuho.lock` enforces it, and the toggle
  socket is `$XDG_RUNTIME_DIR/vuho.sock`. `vuho --toggle` exits 1 when no instance runs.
- **The unit is `WantedBy=graphical-session.target`.** Fedora's Sway session pulls that target in through
  `sway-session.target`. On a Sway setup without it, the unit never starts.
- **gpui logs `failed to load font ".SystemUIFont"`.** This is harmless; see `TODO.md`.
- **The streaming decoder lost one word once** ("ask"). See `TODO.md`.

### Release pipeline

- **CI triggers only on `main` and on pull requests.** Pushing a branch alone runs nothing.
- **`release.yml`'s `linux-rpm` job** runs after the macOS release job, in `fedora:44`. It dispatches
  `vuho-release` to `aka-rider/rpm` only if the `RPM_REPO_TOKEN` secret exists; otherwise it prints the manual
  command in the job summary. If the channel becomes COPR, replace or remove that dispatch.
- **The signing key needs care if `aka-rider/rpm` is used.** The key lives only in that repository's secrets
  and in the maintainer's backup, and it expires after 5 years.

## 5. vekrona branch `vuho` (commit `8a2018ef`)

It follows vekrona's install stages:

- `00-repos` calls `ensure_repo_key vuho`.
- `30-packages` installs `vuho`, pinned to the `vuho` repo.
- `50-user` enables and starts `vuho.service`.
- `70-verify` checks the result.

It adds:

- `etc/yum.repos.d/vuho.repo`: repo id `vuho`, `includepkgs=vuho`, key at
  `file:///etc/pki/rpm-gpg/RPM-GPG-KEY-vuho`.
- The Sway binding:

  ```
  #: Start dictation, or stop it and insert the text
  bindsym --no-repeat --to-code $hyper+d exec vuho --toggle
  ```

  `$hyper` is Mod4+Ctrl+Mod1, reached by holding Caps Lock.
- `assert_vendor_repo` in `tests/stages/test-third-party-repos.sh`, a new `tests/e2e/vuho-dictation-key.sh`,
  updated docs and a `TODO.md` entry.

**Two placeholders block the merge:**

- `etc/pki/rpm-gpg/RPM-GPG-KEY-vuho`, the public key.
- `[vuho]="<fingerprint>"` in `VEKRONA_REPO_KEY_FINGERPRINTS` (`lib/common.sh`).

With COPR, the key is COPR's per-project key, and `vuho.repo`'s `baseurl` and `gpgkey` point to COPR (see
`TODO.md`).

**Open question for the maintainer:** vekrona's `tests/stages/test-keybindings.sh` fails inside a container.
It fails on `main` too, so this branch did not cause it. Investigate it, or log it in vekrona's `TODO.md`?
