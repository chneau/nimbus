# Nimbus

A native, low-latency **Xbox Remote Play** (stream from your own console) and
**Xbox Cloud Gaming** (xCloud / Game Pass) client for **Apple Silicon Macs**,
**Steam Deck / x86_64 and arm64 Linux**, **Windows x86_64**, and
**Android arm64**, written in Rust.

Inspired by [Greenlight](https://github.com/unknownskl/greenlight), but instead
of wrapping the web player in Electron, every stage of the pipeline is native
and tuned for picture quality, frame rate and latency:

```
UDP ─► str0m (WebRTC, sans-IO) ─► H.264 frames ─► VideoToolbox (Mac) / VA-API (Deck) / Media Foundation or OpenH264 (Windows) / MediaCodec or OpenH264 (Android) ─► wgpu (YUV→RGB + optional FSR1 / CAS) ─► display
                     ▲                                                                                        
controller events (gilrs thread on desktop, raw Android input hook on Android) ─► input packets (sent immediately)
```

## Install

**macOS Apple Silicon**

```sh
curl -fsSL https://cdn.jsdelivr.net/gh/chneau/nimbus@main/scripts/install-macos.sh | bash
```

**Steam Deck / Linux (x86_64 and arm64)**

```sh
curl -fsSL https://cdn.jsdelivr.net/gh/chneau/nimbus@main/scripts/install-deck.sh | bash
```

Close Steam before installing on a Steam Deck. The installer detects the host
architecture and selects `nimbus-linux-x86_64.tar.gz` or
`nimbus-linux-aarch64.tar.gz`, refreshes the icon, desktop entry and Steam
library artwork for the shortcut, and keeps the three newest
`nimbus.bak-*` binary backups.

**Windows x86_64**

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -Command "irm https://cdn.jsdelivr.net/gh/chneau/nimbus@main/scripts/install-windows.ps1 | iex"
```

**Android arm64**

Download the arm64 APK:

```sh
curl -L -o nimbus.apk https://github.com/chneau/nimbus/releases/latest/download/nimbus-android-arm64.apk
```

Or build it locally with the Android SDK/NDK and Gradle:

```sh
cargo install cargo-ndk --locked
gradle -p packaging/android assembleDebug
```

For faster local iteration, `gradle -p packaging/android -PnimbusProfile=android-fast assembleDebug`
(or `mise run android:fast`) skips LTO and parallelises codegen. Use the default
release profile for performance measurements.

The APK uses MediaCodec hardware H.264 decode with an OpenH264 fallback, and
physical controllers through Android's raw input queue with `InputDevice`
discovery; touch drives the UI and can enable an on-screen gamepad with
Standard, Compact and Left-handed presets, scaling and opacity controls, plus
per-title profile saving. Android also supports controller/phone haptics,
gyroscope aim, controller touchpads, voice chat (microphone permission), and
picture-in-picture while streaming. It targets Android 8.0+ arm64. The APK is
debug-signed unless all four `NIMBUS_ANDROID_KEYSTORE_PATH`,
`NIMBUS_ANDROID_KEYSTORE_PASSWORD`, `NIMBUS_ANDROID_KEY_ALIAS` and
`NIMBUS_ANDROID_KEY_PASSWORD` environment variables are set, in which case
`assembleRelease` produces a release-signed APK; CI uses those values when the
corresponding repository secrets are configured.

The macOS installer uses `/Applications` when writable, otherwise
`~/Applications`. Windows installs under `%LOCALAPPDATA%\Nimbus`, creates a
Start Menu shortcut, and keeps the three newest `nimbus.bak-*` backups.
Android uses an adaptive launcher icon (with a themed monochrome layer on
Android 13+) and a versionCode derived from the Cargo version.

## Why it's better than a browser-based client

| | Greenlight (Electron / Chromium WebRTC) | Nimbus |
|---|---|---|
| Resolution / bitrate | 720p or 1080p (`windows` device profile) | **1440p at 30 Mbps, or 1080p high-bitrate by default** (`tizen` device profile, the trick Better xCloud uses) |
| H.264 profile | Main preferred via `setCodecPreferences` | Main preferred too, plus an optional High-profile offer |
| Jitter buffer | Chromium's adaptive playout delay buffer | **adaptive playout buffer** that grows from the configured target to 150 ms under jitter and decays back (default 50 ms on desktop, 0 on Android), paced from RTP timestamps; `NIMBUS_PLAYOUT_MS` tunes or disables it, and the Low latency preset disables it |
| Decode | Chromium pipeline (VA-API often disabled on Linux, i.e. software decode on the Deck) | Mac: **VideoToolbox called directly**, decoded frames rendered straight from GPU memory (zero copy). Deck: FFmpeg's H.264 decoder with **VA-API**; DMA-BUF import into Vulkan when the driver exposes it, otherwise CPU transfer. Windows: Media Foundation **hardware decode** with bundled OpenH264 CPU fallback. Android: **MediaCodec hardware decode** with OpenH264 fallback. One frame in → one frame out after playout ordering |
| Presentation | `<video>` / canvas through the browser compositor | dedicated render thread, paced playout deadlines, "latest frame wins" mailbox, selectable mailbox / FIFO(1) / immediate presentation |
| Controller input | `navigator.getGamepads()` polled every 16 ms | **event driven**: a dedicated thread blocks on the controller (IOKit HID on Mac, evdev on the Deck) and every change/release is flushed immediately (+16 ms heartbeat); F1 reports app-event→packet latency plus coalesced/dropped counters |
| Packet loss | frozen until a keyframe arrives | same freeze-until-keyframe behaviour (PLI + control message), but resumes after 700 ms if the encoder uses intra refresh instead |
| Image | bilinear scaling | optional FSR1-style EASU + RCAS upscaling when the stream is smaller than the display; CAS-style luma sharpening otherwise |
| Remote play connectivity | host candidates + Teredo | host + Teredo + console direct IPs + **STUN server-reflexive** candidates |
| macOS | — | Game Mode enabled in the app bundle (higher priority, doubled Bluetooth controller polling) |

Measured against the local mock stream (1080p60 at 14 Mb/s, release build):
about 2 ms decode, a 50 ms playout buffer by default, and a steady 60 fps
with no dropped frames after startup; end-to-end latency is about 50–65 ms
depending on vsync phase. The stats overlay (F1) shows the live breakdown
(playout buffer + network/queue + decode + render).

## Performance optimisations

Runtime work, grouped by where it removes latency or jitter:

**Transport and presentation**
* Sans-IO `str0m` WebRTC on a dedicated network thread, woken by `mio::Waker`;
  no 60 Hz networking loop and no browser/Electron layer.
* Adaptive reorder/playout buffer (default 50 ms on desktop, 0 on Android)
  keyed by RTP timestamps: it grows from the configured target to 150 ms under
  jitter and decays back. Loss still uses NACK/RTX/PLI; retransmits can fill
  gaps before a frame is released. `NIMBUS_PLAYOUT_MS` and Settings can tune or
  disable it.
* Presentation is paced from the RTP cadence, not from decode completion:
  latest-frame mailbox, last-frame-on-stall, forced presentation FPS, and
  selectable Mailbox / FIFO(1) / Immediate present modes.
* Bounded video queue and keyframe recovery; queue depth, queue-full events,
  keyframe waits and consumer stalls are exposed in stats and logs.

**Decode and GPU**
* Hardware H.264 decode where available: VideoToolbox (Mac), VA-API
  (Steam Deck / Linux), Media Foundation (Windows), MediaCodec (Android),
  with OpenH264 / FFmpeg software fallbacks.
* Zero-copy paths: VideoToolbox → Metal on Mac; VA-API NV12 DMA-BUF → Vulkan
  on Linux via one multi-plane image, per-plane DRM layouts, explicit
  producer/consumer sync-file fences, pooled texture reuse and leases held
  until GPU completion. CPU upload remains the fallback.
* YUV → RGB conversion and CAS-style sharpening in the main render pass;
  optional FSR1-style EASU + RCAS as a single compute pass, then blit.
  Upscaling is skipped when the stream already matches the display.
* The renderer reuses textures and buffers instead of allocating per frame.

**Input and audio**
* Controller input is event driven: state changes and releases are sent
  immediately, with a 16 ms heartbeat. Up to four controllers are tracked
  independently, and app-event → packet latency, coalescing and drops are
  counted in F1.
* 48 kHz Opus decoded with FFmpeg on Linux and pure Rust elsewhere, low-latency
  audio output with an adjustable buffer, underrun/overrun counters and manual
  audio delay.

**UI and diagnostics**
* Event-driven egui rendering with a 2 Hz idle cadence; focus/nav changes
  request an immediate repaint, while idle menus do not spin.
* F1 and the diagnostics export break latency into queue, decode, render,
  surface wait, present wait and input path; recent additions log
  `video_loop_gap`, `rtp arrival gap`, `net wake late`, `surface acquire
  blocked`, `present blocked`, `queue_wait_ms`, `avcodec_send/receive` and
  `mailbox_put` when a stage exceeds its threshold.
* Reconnects use bounded backoff (1, 2, 4, 8, 15 s), cancelling during connect
  stops the startup task, and shutdown cleans up the session rather than
  leaving a worker running.

**Build and platform**
* Release builds use thin LTO and one codegen unit; dependencies stay
  optimized in dev so decode/network latency is representative while
  developing.
* Linux builds use a static FFmpeg (H.264 + Opus + VA-API); no FFmpeg is linked
  on macOS. The Deck build runs in a pinned Ubuntu 22.04 container; arm64 Linux
  builds natively on an Ubuntu 22.04 arm64 runner, with VA-API when the
  platform exposes it.
* SteamOS pins the UI scale to 1 for the 1280×800 panel, so no scale-factor
  environment variable is needed.

### Steam Deck jitter investigation

Measured on a Steam Deck OLED against an Xbox Series X: 60 fps, ~17 Mbps,
4–6 ms reported latency, RTT 2–3 ms. The complaint was "a mini freeze every
0.5 s for about 5 s, every few minutes".

**What actually caused it**

1. Logging blocked the streaming threads. `TeeWriter` wrote and flushed stdout
   on the caller's thread before touching the file. Under Steam, stdout is a
   pipe to journald; a write blocked ~180 ms. The video consumer's own
   `video_loop_gap` warning went through that path, so every blocked write
   produced another gap, which produced another blocked write: 5 s of stutter
   from a single 180 ms hiccup, and audio starved in the same windows. Log
   writes now go to a bounded queue drained by one `log-writer` thread.
2. Keyframe thrash. One dropped frame requested a keyframe immediately; the
   large IDR burst then lost packets, requested again, and the pipeline parked
   waiting for a keyframe several times per second. Requests now back off
   0.5 → 1 → 2 → 4 s and reset only when a keyframe arrives. Locally dropped
   frames are also marked `keyframe_needed`, so the decoder stops being fed a
   broken reference chain after a queue overflow.
3. Playout target stepped 20 ms in one go when jitter crossed half the target,
   which scheduled one frame 20 ms later than the natural cadence. It now
   converges at 2 ms per frame. (Only applies with playout enabled; the Deck
   default keeps it off.)
4. 60 fps content on the 90 Hz OLED panel, held for one or two refreshes. Fix
   is per game, not in the client: Performance tab, refresh rate 60 Hz. The
   overlay then reports `present 16-17 ms` instead of `11-22 ms`.

**Steam Deck system settings that matter**

* Wi-Fi power save must stay off (`iw dev wlan0 get power_save`); NetworkManager
  can re-enable it after suspend. It parks the radio between beacons.
* PCIe ASPM for the Wi-Fi card is already disabled on SteamOS
  (`l1_aspm=1`, `power/control=on` mean "no ASPM" in the sysfs encoding), so
  the usual WifiOptimizer tweak is a no-op there.
* Pin the access point to the current BSSID from Doctor, or with
  `nmcli connection modify <uuid> 802-11-wireless.bssid <bssid>`. While the
  channel is unpinned, wpa_supplicant scans for other access points and each
  scan freezes the stream for about 0.2 s. Pinning reconnects Wi-Fi and is
  undone by "Unpin Wi-Fi BSSID" in the same screen.
* Disable the Steam Overlay per game: it hooks the Vulkan present path.

**Ruled out, with evidence**

* Zero-copy: with it off the same 50–180 ms stalls persisted and reported
  latency rose from 4 ms to 9–16 ms. Not the cause, and not worth disabling.
* Buffer tuning (`net.core.rmem_max`, qdisc and driver queues): nothing was
  dropping. UDP `RcvbufErrors` 0, AP `tx_dropped`/`dropped` 0, `tx retries` 0,
  `beacon loss` 0.
* Wi-Fi low-latency lock (`WIFI_MODE_FULL_LOW_LATENCY` through `WifiManager`):
  lock held, gaps unchanged.
* Present mode and swapchain latency: the Deck already runs Mailbox with
  `desired_maximum_frame_latency = 1`, and present intervals stayed 16–18 ms
  through every stall.
* GPU or clock collapse: `gpu_busy_percent` 0 %, `sclk` steady, no throttle,
  thermal or power-supply events in the kernel log.
* Application locks: the stall log shows `stats_lock_ms` and `put_ms` at
  microseconds, and wchan sampling during stalls found the consumer in `recv`
  or `futex_do_wait` with no competing CPU user (gamescope, Steam and PipeWire
  2–8 % each).

**Telling a client stall from a console or path stall**

The 30 s stats line and the stall warnings carry enough to attribute a hitch:

* `video rtp arrival gap gap_ms=180 rtp_delta_ms=16` means the timestamps
  advanced one frame while wall clock advanced ten: datagrams were held and
  released in a clump, so the console and encoder are fine and the path is the
  suspect. Comparing with `rtp_delta_ms ≈ gap_ms` instead points at the console
  pausing capture.
* `net wake late` counts net-thread wakeups later than the poll deadline; a
  non-zero count means the process, not the wire, was late.
* `surface acquire blocked` and `present blocked` separate a compositor that
  withholds swapchain images from a late submit.
* Pinging the console at 20 Hz while streaming is the decisive test: RTT
  spikes that line up with the stalls, and drain in descending order, are the
  path; clean RTT during a stall means the source paused.

On a Steam Deck OLED (90 Hz panel), set the per-game refresh rate to 60 Hz for
Nimbus in the Performance tab of the quick access menu. xCloud sends 60 fps, and
a 90 Hz scanout holds each frame for one or two refreshes, which reads as
constant micro-stutter at 4 ms pipeline latency. The stats overlay shows the
present interval spread (`present 11-22 ms` on a 90 Hz panel, `16-17 ms` at
60 Hz). Motion flow frame generation can extrapolate intermediate frames up to
the 90 Hz refresh, with a block-matching motion field estimated on the GPU; it
adds GPU work and is off by default.

## Features

* Microsoft sign-in with a **device code + QR code** (scan it from your phone,
  ideal on a Steam Deck), automatic token refresh.
* **Multiple accounts**: add accounts from Settings, switch between saved
  Microsoft/Xbox accounts, and keep token, settings and stream profiles
  separate per XUID.
* **My consoles**: lists consoles with remote features enabled, sends the Xbox
  `WakeUp` power command before each session so a console in Sleep powers on
  (Energy Saver consoles must be turned on by hand), and streams with Teredo /
  direct-IP candidates for out-of-home play.
* **Cloud gaming**: Game Pass Ultimate (or the free-to-play offering) library
  with artwork, search, "jump back in" row, queue / wait-time display.
* **Doctor**: checks SteamOS channel/version and Wi-Fi roaming state. On
  SteamOS it can switch to Preview and install the staged update, and
  on Linux it can pin the active Wi-Fi BSSID or undo it to stop background
  roaming scans. System fixes use `pkexec` and may ask for authorization.
* Fully **controller-driven UI**: D-pad / stick to move, A select, B back, LB/RB
  to switch tabs, Y to refresh. The right stick scrolls lists with a speed ramp;
  focus navigation scrolls the focused item back into view. Big targets, no
  combo boxes.
* In-stream menu (**View + Menu**, or Esc): resume, **Xbox button** (the
  Steam Deck has no usable guide button), settings, save stream profile,
  stats, fullscreen, picture-in-picture (Android), request keyframe, disconnect.
* Up to **4 controllers** for local co-op, hot-plugged at any time. Each
  controller gets a stable player slot (P1-P4), registers on the stream's
  control channel, and sends its own input state; rumble is routed back to the
  matching player. Android controllers are event driven through a raw input
  hook, with `InputDevice` presence polled at 10 Hz while one is attached and
  at 2 Hz otherwise; they take the first free player slot. Android routes
  server vibration to the matching controller when available (phone haptics
  fallback), and exposes an on-screen touch gamepad plus gyro/touchpad
  remapping to the right stick or mouse.
* **Adaptive quality**: when enabled, uses stream loss/jitter/RTT to step
  resolution and bitrate down under congestion and back up when healthy.
* **Picture features**: Fit/Stretch/Crop/Integer scaling, optional HDR
  tone-mapped output when the display surface advertises an HDR color space,
  and experimental frame generation: a 50/50 blend or block-matching motion
  flow paced to high-refresh displays such as the 90 Hz Steam Deck panel.
* Per-console and per-title stream profiles: save resolution, bitrate,
  presentation, forced FPS, audio and playout settings for the current target
  from the in-stream menu; they apply automatically on the next stream.
* Keyboard fallback using Better xCloud's standard mapping: WASD=left stick,
  U/J/H/K=right stick, Space/E=A, C/Backspace=B, R=X, V=Y, Q/F=bumpers,
  arrows/Digits 1-4=D-pad, Enter=Menu, Tab=View, Backquote=Xbox,
  X=left-stick click, Z=right-stick click; every binding is editable in the
  **Controller** tab.
* Optional **keyboard & mouse gaming** on Windows (and other desktops): enable
  it in Settings, start a stream, then click the video to capture. The default
  mouse mode drives the right stick with speed-based shaping, sensitivity,
  smoothing and centre return; a native mode sends raw relative mouse reports.
  Keyboard can use the gamepad mapping or native Windows virtual-key reports.
  Esc or opening the in-stream menu releases capture.
* **Forced presentation FPS** (Off/24/30/40/60): caps presentation independently
  of decode; useful for a 30 fps target on a 60 fps stream.
* **Audio delay** setting for manual lip-sync correction, plus the existing
  underrun/overrun counters.
* **Voice chat**: optional microphone capture encoded as Opus and sent on the
  stream's audio track when the session negotiates it; Android requests
  `RECORD_AUDIO` at runtime.
* F1 stats and diagnostics show the **negotiated H.264 profiles** from the SDP
  answer, decoder backend and queue/present/input latency.
* Hotkeys: **F1** stats, **F11** fullscreen, **Esc/F10** menu.

## Getting started

Everything is managed by [mise](https://mise.jdx.dev): the Rust toolchain and
the FFmpeg CLI used for mock media. No Homebrew, and no C libraries to build on macOS: the
window (winit), controllers (gilrs), audio output (cpal) and Opus decoding are
Rust, and video is decoded by VideoToolbox. On a fresh clone:

```sh
mise trust
mise install
mise run app
```

The only prerequisite on the Mac is the Xcode Command Line Tools
(`xcode-select --install`). The app only links system frameworks, so it is
self-contained.

`mise tasks` lists everything:

| Task | What it does |
|---|---|
| `mise run app` / `dev` | run Nimbus (release / debug) |
| `mise run build` | release build (`target/release/nimbus`) |
| `mise run lint` / `fmt` | clippy + rustfmt check, format |
| `mise run mock` | run Nimbus against the local mock server (no account needed) |
| `mise run mock:server` / `mock:media` | just the mock server / regenerate its mock media |
| `mise run bundle:macos` | self-contained `target/Nimbus.app` |
| `mise run dmg:macos` | `target/Nimbus-<version>-macos-arm64.dmg` (drag-to-Applications installer) |
| `mise run release:macos` | build the DMG and publish GitHub release `v<version>` with generated notes (`--draft` / `--prerelease` pass through) |
| `mise run deck:build` | Steam Deck (x86_64 Linux) release in Docker → `target/deck/` |
| `mise run release:deck` | build and publish the Steam Deck tarball as a GitHub release (optional tag; defaults to `v<version>`) |
| `mise run ffmpeg` / `setup` | Linux build only: static FFmpeg (H.264 + Opus + VA-API); a no-op elsewhere |
| `mise run windows:build` | native Windows release ZIP under `target/windows/` |
| `mise run windows:release` | publish the Windows ZIP and checksum to GitHub |

Plain `cargo …` commands work too inside a mise-activated shell.

### Windows

Windows prefers the Media Foundation H.264 decoder in low-latency mode with
D3D11/DXVA hardware acceleration when available, falling back to Media
Foundation software decode and then the bundled OpenH264 decoder. It needs the
Rust MSVC toolchain
plus `nasm` for the decoder build. Install `nasm` (for example
`choco install nasm`) and make it available on `PATH`. In PowerShell:

```powershell
cargo build --release -p nimbus
packaging/windows/build.ps1
```

`packaging/windows/build.ps1` writes `target/windows/nimbus-windows-x86_64.zip`
and `SHA256SUMS`. From Linux, `mise run windows:cross` cross-compiles the same
release ZIP in Docker with MinGW; `mise run windows:cross:image` rebuilds the
container. If no Media Foundation hardware decoder is available, OpenH264
CPU decode is used; Settings → Advanced can force it. VA-API/DMA-BUF and the
SteamOS-specific Doctor actions do not apply.

### Steam Deck and arm64 Linux

This fork ships **prebuilt Linux binaries**: grab
`nimbus-linux-x86_64.tar.gz` or `nimbus-linux-aarch64.tar.gz` from
[Releases](https://github.com/chneau/nimbus/releases), or build the same
x86_64 artifact with `mise run deck:build`. The arm64 build runs natively on
GitHub's `ubuntu-22.04-arm` runner and uses the same static FFmpeg + VA-API
path.

### Steam Deck installer details

The Deck installer installs `~/Applications/nimbus`, the icon and desktop
entry, verifies the selected release asset against `SHA256SUMS`, adds a Nimbus
non-Steam shortcut to the active Steam user and installs the matching Steam
grid artwork (`hero`, `header`, `poster`, `logo`). It backs up the previous
binary and prunes older `nimbus.bak-*` files to the three newest. If Steam is
open, close it and rerun; or use `--stop-steam` to shut Steam down first. Other
flags: `--version TAG`, `--no-shortcut`, `--prefix DIR`.

`mise run deck:build` (needs Docker, e.g. OrbStack / Docker Desktop) builds in
an Ubuntu 22.04 container (glibc 2.35), using the same mise toolchain plus a
minimal static FFmpeg (H.264 + Opus decoders + VA-API, built from source), and
writes `target/deck/nimbus` plus a tarball (and an AppImage when
`appimagetool` is available). `mise run release:deck [tag]` builds the same
artifact, writes `SHA256SUMS`, and publishes it with generated release notes.
On SteamOS/gamescope the UI scale is pinned to 1 so the 1280×800 layout is
correct without environment variables. The binary only depends on glibc,
libva, libdrm, libudev and libasound (all present on SteamOS; ALSA is routed to
PipeWire); the X11 libraries are loaded at runtime. Then:

1. Desktop Mode → copy `target/deck/nimbus` to e.g. `~/Applications`.
2. Steam → *Add a Non-Steam Game* → pick it.
3. In Gaming Mode use the **Gamepad** controller layout. View + Menu opens
   Nimbus' menu; the Steam and "…" buttons stay with Steam. Steam Input
   presents the Deck's controls (and any PS4/PS5/Switch pad you connect) as a
   virtual Xbox pad; Nimbus skips the physical devices Steam lists in
   `SDL_GAMECONTROLLER_IGNORE_DEVICES`, so nothing shows up twice. Text
   fields open Steam's on-screen keyboard.
4. Sign in by scanning the QR code with your phone.

## Running without a console: the mock server

`crates/xcloud/examples/mock_server.rs` is a local stand-in for the streaming
backend. It serves the GSSV REST API, answers the WebRTC offer with str0m,
streams a looping H.264 + Opus mock file, acknowledges the data-channel
handshake, logs controller input and shows a console dialog when you press
**Y**.

```sh
mise run mock
NIMBUS_AUTOSTREAM=home mise run mock
```

Debug environment variables:

| Variable | Effect |
|---|---|
| `NIMBUS_MOCK=<url>` | use a mock GSSV server, skip sign-in |
| `NIMBUS_AUTOSTREAM=home` | start streaming the first console automatically |
| `NIMBUS_SCREENSHOT=<png>[,<secs>]` | save a screenshot of the window after a delay |
| `NIMBUS_MUTE=1` | never open an audio device (implied by `NIMBUS_SCREENSHOT`, so screenshots are silent) |
| `NIMBUS_HOME=<dir>` | config/cache directory (default: platform config dir) |
| `NIMBUS_TAB=cloud\|settings\|doctor` | start on another tab |
| `NIMBUS_MOCK_BURST=<n>` | send mock video in bursts of n frames (default 1) |
| `NIMBUS_PLAYOUT_MS=<ms>` | target playout buffer, 0 disables it (default 50 on desktop, 0 on Android) |
| `RUST_LOG=info,nimbus=debug,xcloud=debug` | verbose stream, keyframe and protocol logging |

Logging redacts auth tokens, HTTP bodies, SDP/ICE candidate contents, and session IDs. A rotating log is written to the platform config directory under `logs/nimbus.log`; Settings → Export diagnostics writes the settings, renderer, controllers and recent log to a text bundle in `diagnostics/`. Settings → Create GitHub issue opens a prefilled issue with version, build date, platform, renderer, controllers, stream stats, settings, doctor report and recent logs, and saves the full diagnostics bundle locally. Panics are written to `logs/panic-<timestamp>.log` with the message and backtrace.

## Settings

| Setting | Notes |
|---|---|
| Interface scale | 40 / 50 / 60 / 70 / 80 / 90 / 100 / 110 / 125%; applies immediately, defaults to 100% (pinned to 100% on 1280×800) |
| Reduce motion | disables spinners and scroll animation |
| Resolution | 720p, 1080p or 1440p, plus a **High bitrate** toggle for 720p/1080p (`tizen` versus `android`/`windows` profiles). 1440p always uses the 30 Mbps profile and requires a 1440p/4K console display mode |
| H.264 profile | Main (default), High (experimental, falls back if the server doesn't offer it), Baseline |
| Max bitrate | `b=AS` cap for slow connections; Unlimited by default (1440p uses a 30 Mbps cap unless overridden) |
| Preset | Low latency (playout off, mailbox, sharpening 0), Balanced (50 ms, mailbox, 0.35), Smooth (80 ms, V-Sync, 0.45) |
| Playout buffer | 0–150 ms in 5 ms steps; 0 disables it. `NIMBUS_PLAYOUT_MS` overrides it at stream start |
| Presentation | Low latency (mailbox when available, else immediate on Windows Vulkan, else V-Sync with one frame in flight), V-Sync (two frames, smoothest), Immediate (lowest latency, may tear) |
| Forced presentation FPS | Off (auto) / 24 / 30 / 40 / 60; decode continues, presentation is paced to the target |
| Upscaling | Off, or FSR1-style EASU + RCAS when the stream is smaller than the display; applies live |
| Sharpening | contrast-adaptive sharpening strength; RCAS strength when upscaling |
| Contrast | 50–150% video contrast around mid-gray; applies live |
| Vivacity | 0–200% video color saturation; applies live, helps offset the grey look of HDR tone-mapped output |
| Market language | locale used for the catalog/API |
| Start fullscreen | launch the window fullscreen |
| Zero-copy DMA-BUF | VA-API → Vulkan NV12 import with explicit producer/consumer fences; off by default on Linux, CPU transfer otherwise |
| H.264 decoding (Linux) | Hardware (VA-API, default) or Software (FFmpeg); applies on the next stream |
| Check for updates on start | optional GitHub release check; never installs automatically |
| Reset settings | restore defaults (does not sign out) |
| Stick deadzone | applies live |
| Keyboard & mouse | gamepad-mapped or native keyboard plus right-stick/native mouse; click the video to capture, Esc/menu releases |
| Key bindings | **Controller** tab: Better xCloud standard defaults, per-action rebinding, reset; applies to Keyboard mode "Gamepad mapping" |
| Keyboard mode | Gamepad mapping (WASD/keys act as controller) or Native keyboard |
| Mouse mode | Right stick (speed-shaped camera movement) or Native mouse reports |
| Mouse sensitivity | scales right-stick deflection or native mouse movement |
| Audio buffer | 10–200 ms in 5 ms steps (default 40, 60 on Android), applies next stream; the output callback re-primes to the target after a starvation, missing Opus packets (DTX or loss) are padded from the RTP timestamp delta, and resampling applies when the device differs |
| Accounts | Settings → Account: add, switch and sign out saved Microsoft/Xbox accounts; tokens, settings and profiles are per account |
| Scaling | Fit, Stretch, Fill (crop) or Integer scaling; applies live and works with FSR |
| HDR output | Off or HDR tone-mapped output when the surface supports PQ/HLG/extended sRGB; SDR content is encoded with headroom, not decoded from an HDR stream |
| Frame generation | Off, Smooth blend (50/50 previous/current frame), or Motion flow (block-matching motion extrapolation paced to the display refresh, e.g. 60 fps to 90 Hz); disabled with FSR |
| Adaptive resolution & bitrate | Uses loss/jitter/RTT to change `userRequestedResolutionUpdate` and `rateControlBitrateUpdate` at runtime within the configured bitrate cap |
| Voice chat microphone | Captures the default microphone, encodes 20 ms Opus frames and writes them to the negotiated audio track; Android asks for microphone permission |
| On-screen touch gamepad (Android) | Multi-touch overlay with sticks, D-pad, face buttons, shoulders/triggers and menu/view/nexus; touches outside the pad still drive the UI |
| Gyro aim / Touchpad remap (Android) | Maps gyroscope and controller touchpad to the right stick or mouse; touchpad click maps to right-stick click |
| Picture-in-picture when leaving (Android) | Enters PiP while streaming when the app is sent to the background, plus a manual in-stream PiP button |

The stats overlay distinguishes presented, stream and target fps. It also
reports queue, decode, render (with surface wait) and present wait, plus
controller app-event→packet latency (last/avg/max, samples, coalesced,
dropped) and audio target/device/queue latency with underrun/overrun/xrun
counters. It shows
`display <hz> Hz` for the current renderer target. Nimbus does not try to force a compositor mode: on a Steam Deck use
Game Display settings to keep the panel at 60 Hz for a 30 fps source, and a
Vulkan frame-generation layer such as LSFG-VK sees the 30 unique presents and
can multiply them to 60/90. Nimbus has its own optional FSR1-style EASU +
RCAS pass; Gamescope's FSR is not required.

Settings and accounts are stored in the platform config directory
(`~/Library/Application Support/dev.nimbus.Nimbus` on macOS,
`~/.config/nimbus` on Linux). Tokens live under `accounts/<xuid>/account.json`
with `0600` permissions, per-account settings and profiles sit next to them, and
`accounts/index.json` records the active account. A legacy top-level
`account.json` is migrated automatically.

## Project layout

```
crates/xcloud   protocol library (no UI): auth, GSSV API, catalog, WebRTC session
                (str0m driver on a dedicated mio thread), input/control/message
                channel protocols, ICE/Teredo helpers, mock server example
crates/media    H.264 decoding (VideoToolbox + zero-copy Metal on Mac, FFmpeg/VA-API
                on the Deck, Media Foundation/OpenH264 on Windows) and Opus
                decoding (FFmpeg on Linux, pure Rust elsewhere) plus pure-Rust encoding
crates/nimbus   the app: winit window, gilrs controllers, cpal audio, wgpu renderer,
                egui UI
packaging/      macOS .app / DMG / release scripts, Linux/Steam Deck Docker build,
                Windows ZIP/release scripts, Android project, Steam grid artwork
```

Threads: **main** (winit events; keyboard + controller state → network
thread), **gamepads** (blocks on gilrs, wakes main), **ui** (egui + wgpu, app
state), **xcloud-net** (WebRTC + data channels, woken instantly via
`mio::Waker`), **video-decode**, **audio**, **audio-in** when voice chat is on,
and two tokio workers for HTTP.

```
mise.toml       toolchains, FFMPEG_DIR, tasks
scripts/        build-ffmpeg.sh (Deck build), install-deck.sh, install-macos.sh,
                install-windows.ps1, mock-media.sh, mock.sh
```

## Status and limitations

* The protocol implementation follows Greenlight / xbox-xcloud-player and
  Better xCloud, and is validated against a real captured xCloud SDP answer
  and the local mock server. It hasn't been run against Microsoft's live
  servers yet. Run with `RUST_LOG=info,nimbus=debug,xcloud=debug` and open an
  issue with the log if something fails.
* Input protocol v7 (1-byte report type) and v8+ are both supported. The
  version is taken from the server's SDP answer.
* Streams recover from transport/network loss and app resume with automatic
  reconnect attempts at 1, 2, 4, 8, and 15 seconds. Exhausted retries show a
  controller-navigable Retry/Back screen; cancelling during connect stops the
  startup task and session. Auth expiry stops the stream, preserves the loaded
  library/tab, and resumes the same target after sign-in.
* Settings are written atomically; a crash during save leaves the previous settings intact. A UI-thread panic stops the app with a log path and an error dialog where the desktop provides one.
* Doctor system fixes (`pkexec`) require a policy agent; in Gaming Mode the
  request may need to be approved from Desktop Mode or after entering the
  administrator password.
* Settings → About & updates shows the build tag and commit. Manual checks read the latest `vMAJOR.MINOR.PATCH` GitHub release, verify `SHA256SUMS`, and only replace the current install after explicit confirmation; the running stream is never restarted. Linux/Steam Deck replaces `~/Applications/nimbus`; Windows replaces the running `nimbus.exe`. Arriving builds take effect at the next launch. Release notes open in the browser.
* Motion flow estimates a block motion field with RGB matching and spatial
  flow-consistency checks, reducing warps around occluded or independently
  moving regions; it is still block-based rather than full optical flow. Pacing
  follows the detected display refresh interval and stops extrapolating when
  source frames go stale, but it is wall-clock scheduled rather than
  vblank-synchronized and refresh-rate changes require restarting the stream.
  HDR output maps SDR white to 350 nits for PQ and 75% HLG signal and expands
  chroma, but true HDR/10-bit stream decoding remains unsupported because xCloud
  sends 8-bit SDR H.264. Apple MetalFX/ML super-resolution and native
  gyro/touchpad passthrough (both gyro and touchpad are remapped client-side)
  are not implemented. Desktop discovery is limited to X11 on Linux; the
  compact always-on-top overlay is available in the in-stream menu.
  Voice chat depends on the remote session accepting client Opus audio; no
  SDP renegotiation path is used yet.
* The Settings screen shows an active `NIMBUS_PLAYOUT_MS` override. Advanced
  options are grouped separately; zero-copy and start-fullscreen are next-stream
  / next-launch settings, while playout, presentation, forced FPS, upscaling,
  sharpening, scaling, HDR output, frame generation, touch layout/scale/opacity
  and gyro options apply live.
* Rumble on Android uses the matching controller vibrator when available and
  falls back to phone haptics; on macOS it uses gilrs force feedback when the
  controller exposes it. Controllers are read through IOKit HID (Mac) /
  evdev with the SDL GameControllerDB (Deck) / Android raw gamepad input events
  with `InputDevice` key and axis codes (Android), covering Xbox, DualShock 4,
  DualSense and Switch Pro.
* Windows uses Media Foundation H.264 decode in low-latency mode with
  D3D11/DXVA hardware acceleration when available, falling back to Media
  Foundation software decode and then bundled OpenH264 CPU decode. Its Low
  latency preset prefers Mailbox, then Immediate on Windows Vulkan (which does not
  expose Mailbox), then FifoRelaxed and Fifo; choose V-Sync to avoid tearing.
  Settings → Advanced can force
  software decode. Windows self-update downloads the release ZIP, verifies
  `SHA256SUMS`, and replaces the running `nimbus.exe`; restart Nimbus to use it.
* The Steam Deck still uses FFmpeg (H.264 + Opus + VA-API). The DMA-BUF import
  path requires `VULKAN_EXTERNAL_MEMORY_DMA_BUF` plus
  `VK_KHR_external_semaphore_fd`; when they are present the decoder imports one
  NV12 DRM-PRIME image and waits on the producer's sync file, and when they are
  absent or a map fails it transfers the frame to CPU memory. Startup logs name
  the exact missing feature, mapping error or import failure. DMA-BUF import
  has not been validated on Deck hardware in this build, so it is off by
  default on Linux; CPU transfer is the validated path. Set H.264 decoding to
  Software to avoid VA-API output without restarting the app.
* The pure-Rust VA-API option (`cros-codecs`) holds decoded frames until its
  reference buffer fills (up to ~4 frames, ~67 ms at 1080p60), so switching
  needs a patched low-latency output path and validation on real Deck hardware.
* CI builds Linux x86_64/arm64, Windows x86_64, macOS arm64 DMG and Android
  arm64 artifacts. Windows builds are unsigned (SmartScreen may warn). macOS
  builds are ad-hoc signed and not notarized, so Gatekeeper requires the
  documented installer or right-click Open. Android APKs are debug-signed
  unless the four keystore secrets are configured; a release-signed APK
  requires uninstalling the debug build once because the signing keys differ.
* Possible next steps: validate the zero-copy VA-API → Vulkan path on Deck
  hardware, Apple MetalFX/ML super-resolution, true HDR stream support,
  Flatpak packaging, code signing and notarization.

Not affiliated with Microsoft. Xbox is a trademark of Microsoft Corporation.
