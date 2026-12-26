# Hermes Iroh App

A standalone desktop and Android client for the Hermes Agent
[`Iroh-channel`](https://github.com/Dima-Migunov/hermes-iroh-channel) plugin. It connects
directly to the server over Iroh using ALPN `iroh-channel/3`, keeps its own stable identity, and
streams agent responses into a local chat UI. Hermes Agent, Python, and the server runtime do
not need to be installed on the client machine.

The desktop and Android shells share Tauri v2 and one React 19 + Vite renderer. The UI is
rendered by the operating system webview (WebKitGTK, WebView2, WKWebView, or the Android system
WebView), and the privileged backend is a Rust process that links the `iroh` crate directly. No
browser engine or Node.js runtime is bundled in the installers.

The composer accepts images and files from the picker, drag-and-drop, and clipboard, shows a
pending tray with previews, and renders attachments in the transcript. The sidebar **Files**
view lists, downloads, uploads, creates folders in, and deletes files on the Hermes host when
the server advertises the negotiated `managed-files` feature; older servers show a clear
unsupported message. A prompt submitted while
a response is generating joins that session's in-memory queue and starts automatically after the
current turn reaches a terminal outcome. Attachments require a server plugin that supports the
protocol-4 hello; older servers are rejected with an actionable update notice when
an attachment is attempted. When the server advertises its blobs sidecar (`blobs-in` and
`blobs_node_id`), heavy attachments upload over iroh-blobs instead of inline base64; otherwise the
client falls back to inline chunks.

<img src="docs/screenshot.png" alt="Hermes Iroh App" width="900" style="width: 900px; max-width: 100%; height: auto;">

## Prerequisites

Building from source requires:

- **Node.js ≥ 26.14.0** and npm.
- **Rust stable** (1.91 or newer) with `cargo`.
- On Linux, the WebKitGTK 4.1 development package and the usual Tauri build dependencies.
- For Android builds, **JDK 21**, the Android SDK with platform 37.2, build-tools 37.0.0,
  NDK 30.0.16248370, and the `aarch64-linux-android` Rust target.
- A running Hermes Agent server with the
  [`Iroh-channel` plugin](https://github.com/Dima-Migunov/hermes-iroh-channel) enabled, plus
  either its endpoint ticket or its `NodeId`.
- A client `NodeId` added to the server allowlist with `/iroh_allow <client_node_id>`.

`container/Dockerfile` provides the complete Linux and Android build toolchain, including Node,
Rust with the Android target, JDK 21, and the Android SDK/NDK:

```bash
docker build -t hermes-iroh-builder container
mkdir -p .cache/home .cache/cargo .cache/target .cache/gradle
docker run --rm --entrypoint npm --cpus=6 -v "$PWD:/work" -w /work \
  --user "$(id -u):$(id -g)" \
  -e HOME=/work/.cache/home \
  -e CARGO_HOME=/work/.cache/cargo \
  -e CARGO_TARGET_DIR=/work/.cache/target \
  -e GRADLE_USER_HOME=/work/.cache/gradle \
  hermes-iroh-builder test
```

Run `npm ci` once in a fresh checkout, then repeat the same command shape with
`--entrypoint npm ... run typecheck`, `... run tauri:check`, or `... run build`. For Rust checks,
use `--entrypoint cargo` with the same mounts and run `test`, `clippy -- -D warnings`, and
`fmt --check` against `src-tauri/Cargo.toml`. Override the image's shell entrypoint as shown;
otherwise the command arguments are not executed.

On Debian/Ubuntu, install the Linux build dependencies with:

```bash
sudo apt-get install \
  build-essential curl file libayatana-appindicator3-dev librsvg2-dev libssl-dev \
  libwebkit2gtk-4.1-dev libxdo-dev patchelf wget
```

The installed application uses the WebKitGTK 4.1 runtime supplied by the operating system. It
is not bundled, which keeps the installers small. Supported targets are:

| Platform | Architectures | Notes |
| --- | --- | --- |
| Windows | x64, arm64 | NSIS installer; uses the bundled WebView2 runtime |
| macOS | arm64 only | No Intel (x64) build is published |
| Linux | x64, arm64 | WebKitGTK 4.1 required; AppImage and deb |
| Android | arm64 only | APK for Android 7.0 (API 24)+; uses the system WebView |

## Server plugin

The app is only the client half. The Hermes Agent host must run the `Iroh-channel` platform
plugin, which is installed through the Hermes plugin manager from its repository:

```bash
hermes plugins install Dima-Migunov/hermes-iroh-channel
```

Repository and full installation guide:
<https://github.com/Dima-Migunov/hermes-iroh-channel>

The plugin is distributed as a Hermes plugin, not as a separate archive; the command clones it
from GitHub into `~/.hermes/plugins/iroh-channel/` and leaves it disabled. Enable the plugin and
the `iroh` platform, then restart the gateway from outside the agent session:

```bash
hermes plugins enable iroh-channel
hermes config set gateway.platforms.iroh.enabled true
```

See the plugin README's
[installation section](https://github.com/Dima-Migunov/hermes-iroh-channel#installation) for
the restart command for your host, `/iroh_info`, and troubleshooting.

## Download

Prebuilt installers are published on the
[GitHub Releases page](https://github.com/Dima-Migunov/hermes-iroh-app/releases). Download the
asset that matches your operating system and architecture.

| Platform | Architecture | Assets |
| --- | --- | --- |
| Windows | x64, arm64 | NSIS installer (`.exe`) |
| macOS | arm64 (Apple Silicon) | `.dmg` disk image and `.zip` archive |
| Linux | x64, arm64 | `.AppImage` and `.deb` |
| Android | arm64 | `.apk` for Android 7.0 (API 24) and newer |

Every installer is at most 25 MB. Asset names follow
`hermes-iroh-app-<version>-<os>-<arch>.<ext>`, where `<os>` is `win`, `mac`, `linux`, or
`android`. Linux assets use the native package tokens: `x86_64` for AppImage and `amd64` for
deb. For version `0.8.0` the release contains:

```text
hermes-iroh-app-0.8.0-win-x64.exe
hermes-iroh-app-0.8.0-win-arm64.exe
hermes-iroh-app-0.8.0-mac-arm64.dmg
hermes-iroh-app-0.8.0-mac-arm64.zip
hermes-iroh-app-0.8.0-linux-x86_64.AppImage
hermes-iroh-app-0.8.0-linux-arm64.AppImage
hermes-iroh-app-0.8.0-linux-amd64.deb
hermes-iroh-app-0.8.0-linux-arm64.deb
hermes-iroh-app-0.8.0-android-arm64.apk
SHA256SUMS.txt
```

Desktop releases also publish the signed updater artifacts and manifest:

```text
hermes-iroh-app-0.8.0-win-x64.exe.sig
hermes-iroh-app-0.8.0-win-arm64.exe.sig
hermes-iroh-app-0.8.0-mac-arm64.app.tar.gz
hermes-iroh-app-0.8.0-mac-arm64.app.tar.gz.sig
hermes-iroh-app-0.8.0-linux-x86_64.AppImage.tar.gz
hermes-iroh-app-0.8.0-linux-x86_64.AppImage.tar.gz.sig
hermes-iroh-app-0.8.0-linux-arm64.AppImage.tar.gz
hermes-iroh-app-0.8.0-linux-arm64.AppImage.tar.gz.sig
latest.json
```

Download `SHA256SUMS.txt` next to the installers and verify the files before installing:

```bash
sha256sum -c SHA256SUMS.txt        # Linux
shasum -a 256 -c SHA256SUMS.txt    # macOS
```

### Updates

Desktop builds check the signed `latest.json` from the newest GitHub release a few seconds after
launch and every 12 hours afterward. An available version appears in a non-blocking notice;
**Install** downloads the signed bundle and verifies it with the pinned minisign key, and a
restart only happens after **Restart** is confirmed. Dismissing the notice keeps the current
version. Failed checks stay silent and retry on the next interval; failed installs are shown in
the notice without interrupting the session.

Android checks the same manifest and shows the new version with a link to the release page. It
never downloads or installs an update inside the app: install the APK manually, as described
above. GitHub's `releases/latest` endpoint does not offer prereleases, so prerelease tags are not
offered as updates. Builds before the first updater-enabled release have no updater and must be
installed manually once.

### Opening unsigned builds

Releases are not signed by a verified publisher. macOS builds are ad-hoc signed but not
notarized, and Windows builds are certificate-unsigned, so both systems warn on first launch.

**macOS.** Gatekeeper blocks the unnotarized app on first launch. Right-click (or Control-click)
the app, choose **Open**, then confirm with **Open** again. To clear the quarantine attribute
instead:

```bash
xattr -dr com.apple.quarantine "/Applications/Hermes Iroh App.app"
```

**Windows.** SmartScreen may show "Windows protected your PC". Choose **More info**, then
**Run anyway**. The installer reports an unknown publisher.

**Linux AppImage.** Install the WebKitGTK 4.1 runtime (for example
`sudo apt-get install libwebkit2gtk-4.1-0`), make the file executable, and run it (use `x86_64`
or `arm64` for `<arch>`):

```bash
chmod +x hermes-iroh-app-<version>-linux-<arch>.AppImage
./hermes-iroh-app-<version>-linux-<arch>.AppImage
```

**Linux deb.** Install with `dpkg` (use `amd64` or `arm64` for `<arch>`). The package declares
its WebKitGTK 4.1 dependency:

```bash
sudo dpkg -i hermes-iroh-app-<version>-linux-<arch>.deb
```

**Android.** The APK is self-signed by the project and is not distributed through Google Play
or any other app store. Download it on the device, allow installation from unknown sources for
the browser or file manager that opens it, and open the file. To install over USB instead:

```bash
adb install hermes-iroh-app-<version>-android-arm64.apk
```

Only 64-bit ARM (`arm64-v8a`) devices running Android 7.0 (API level 24) or newer are
supported. No 32-bit ARM or x86 Android build is published. The application renders through the
system WebView supplied by the device, so no separate browser runtime is installed.

## Build and run from source

To run from source instead of using a downloaded build:

```bash
cd hermes-iroh-app
npm install
npm run tauri dev  # desktop window with Vite hot reload
npm run typecheck  # TypeScript for the renderer and bridge
npm test           # Vitest renderer and release-tooling tests
npm run build      # compile the renderer into out/renderer
npm run package    # build installers for the current platform into $CARGO_TARGET_DIR
```

Android uses the same renderer and Rust backend:

```bash
npx tauri android init                  # regenerate the committed Gradle project
npx tauri android build --apk --target aarch64
npx tauri android dev                   # run on a connected device or emulator
```

`android init` overwrites `src-tauri/gen/android`, including the committed signing, ABI, and
icon customizations. Run it only when intentionally regenerating the project and diff the
result before committing.

`src-tauri/gen/android` is committed and CI never regenerates it, so signing configuration and
manifest changes stay stable. For a local release build, create
`src-tauri/gen/android/key.properties` with `storeFile`, `storePassword`, `keyAlias`, and
`keyPassword`; without it the release APK falls back to the standard Android debug keystore
(`~/.android/debug.keystore`, created by a debug build) for local device testing only. Release
builds pass `aarch64` and package only the `arm64-v8a` ABI.

The Rust backend is checked and tested separately:

```bash
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml -- -D warnings
cargo fmt --manifest-path src-tauri/Cargo.toml --check
```

Use `npm run package`, `npx tauri build`, or `npm run tauri dev` to create a runnable
application. A bare `cargo build --release` omits Tauri's `custom-protocol` production
feature, so that binary tries to load the Vite development URL instead of the embedded
assets. The `cargo` commands above are only for checking and testing the backend.

`npm run package` produces the configured bundles for the OS it runs on (NSIS on Windows,
DMG/app on macOS, AppImage/deb on Linux). On Linux it builds the deb with Tauri and the
AppImage with `scripts/build-appimage.sh`, which packages only the application binary and
relies on the system WebKitGTK 4.1 so the image stays within the 25 MB budget. A bare
`npx tauri build` also honors the `appimage` target in `tauri.conf.json`, but Tauri's AppImage
bundler deploys WebKitGTK itself and is not used for releases. Tauri's raw bundle output is
renamed into the release contract by `npm run release:collect`, and `npm run release:size`
enforces the 25 MB budget. macOS Intel is intentionally absent from the build targets.

### Architecture

```text
src/renderer/        React 19 UI, screens, chat model adapter, and generative-UI runtime
src/renderer/src/bridge.ts
                     typed Tauri command/event adapter with the IpcApi shape
src/shared/          renderer-facing TypeScript protocol and bridge types
src-tauri/src/       Rust backend:
  iroh/              endpoint, connection supervision, retry policy, and prompt streaming
  protocol.rs        JSON Lines framing, hello/prompt/attachment serialization, response state machine
  managed_files.rs   managed-files transport, upload sessions, atomic local downloads
  prompt.rs          per-session prompt locks, cancellation, and persistence
  sessions.rs        session and transcript store
  attachments.rs     shared attachment limits, payload validation, and clipboard PNG encoding
  storage/           atomic files, key, config, history, attachment sidecar and byte stores
  commands.rs        the 46 registered commands and their validation
  events.rs          prompt, connection, history, and notice events
  state.rs, lib.rs   application wiring, window, menu, and shutdown
src-tauri/gen/android/
                     Generated Gradle project, committed with signing and ABI config
src-tauri/tests/     Rust unit and integration tests, plus the legacy data fixture
```

The 46 commands are `identity_get`, `config_get`, `config_save`, `connection_status`,
`connection_connect`, `connection_disconnect`, `sessions_list`, `sessions_create`,
`sessions_activate`, `sessions_get`, `sessions_get_active`, `prompt_history`, `sessions_rename`,
`sessions_delete`,
`prompt_send`, `prompt_cancel`, `prompt_respond`, `clipboard_write`, `attachment_supported`,
`commands_catalog`, `models_catalog`, `model_select`, `attachment_read`, `files_list`,
`files_create_directory`, `files_delete`, `files_download`, `files_upload_begin`,
`files_upload_chunk`, `files_upload_finish`, `files_upload_cancel`, `downloads_list`,
`download_start`, `download_pause`,
`download_resume`, `download_cancel`, `download_delete`, `download_open`, `download_save_as`,
`download_preview`, `clipboard_read_image`, `notices_get`, `updater_check`, `updater_install`,
`updater_restart`, and `updater_open_release_page`. The attachment commands only probe capability, read a stored image,
or read a PNG clipboard image; none accepts a filesystem path. The managed-files commands accept
validated server paths (non-empty, at most 4096 bytes, no NUL), bounded base64 upload chunks
(at most 1 MiB raw), and unguessable UUID upload session ids; downloads stream only to the local
Downloads folder (falling back to `<app data>/downloads`) and return the saved absolute path
without sending file bytes to the renderer. `commands_catalog` returns the
bounded slash-command catalog; it never carries filesystem paths or tickets. `models_catalog`
returns the bounded per-session model catalog, and `model_select` runs the gateway's `/model`
switch without adding transcript entries. `sessions_delete` removes the local transcript and,
when the gateway advertises `session-delete`, the matching Hermes session first.

On desktop, the window is 1180×780 with a 360×600 minimum and the background `#101418`. It
stays hidden until the page finishes loading. The native title follows the connection state,
macOS gets a minimal application/edit menu, and other platforms have no application menu.
Clipboard writes and startup error dialogs are handled by native plugins from Rust.

On Android the app runs in the platform's single window. It has no window title or application
menu, and the connection state is shown only in the sidebar and settings page. `run()` carries
the mobile entry point and selects desktop or mobile setup, window creation, menu, title, fatal
startup handling, and exit handling at compile time. The mobile window keeps the navigation and
new-window denial handlers but omits the desktop size, minimum size, hidden-until-loaded,
background-color, and page-load show options.

Desktop and Android share one adaptive renderer. At 720 CSS px and below, the sidebar becomes a
64 px rail with a modal overlay drawer, controls keep at least 44×44 px touch targets, and typing
inputs use at least 16 px text. Long Markdown, code, tables, and Settings values stay inside
bounded local scrollers; the transcript remains the only vertical message scroller. Dynamic
viewport units, safe-area insets, and short-height rules keep the navigation, composer, and status
reachable when system bars, cutouts, or the on-screen keyboard reduce the usable area. Crossing
the 720/721 px boundary does not remount the chat or lose the active session, draft, generation,
or connection state. Each visited session keeps its own runtime, transcript, and composer draft,
so switching away during a response does not interrupt it or discard unsent text.

### Shared renderer

The transport-neutral renderer lives in the library
[`hermes-app-common`](https://github.com/Dima-Migunov/hermes-app-common): the
protocol and stored-model types, attachment validation and bounds, transcript
geometry, composer/model/answer helpers, theme and media hooks, the
generative-UI registry and availability context, the shared Markdown pipeline,
the generic chat reducer and stored-thread mapping, download helpers and
preview caches, composer attachment helpers, the injected-port chat controller
hooks, and the shared React components (`MessageItem`, `MessageAttachments`,
`ServedFiles`, `ToolProgressLine`, `Composer`, `SessionList`, `CommandPalette`,
`ModelPicker`, `ComposerMetadata`, `UserMessageRail`, `PromptQueue`, `FilesPage`,
`AppearancePanel`, `CopyButton`, `ui/` primitives). This app
keeps only its transport types (`ClientConfig`, the ALPN/hello block, `DownloadState.path`), its screens (`App`, `Transcript`, `SessionWorkspace`, settings, sidebar, `bridge`, `chatModelAdapter`, `generativeUi.tsx`), its
workspace-retention and scroll/rail hooks, and its theme stylesheet.

The dependency is pinned to a full commit and never to a branch. Bump it with:

```bash
npm install git+https://github.com/Dima-Migunov/hermes-app-common.git#<full commit id>
```

then run `npm test` and `npm run build` inside `hermes-iroh-builder`.
`styles.css` scans the installed package through its `@source` line, and
`main.tsx` hands the highlight.js stylesheet URLs to
`registerHighlightStyles`.

### Styling: Tailwind CSS v4 and shadcn/ui

The renderer uses **Tailwind CSS v4** (CSS-first) with **shadcn/ui (React)** vendored
primitives; there is no visual redesign and no behavior change. No formatter is configured —
**no ESLint, no Prettier**, no PostCSS; project conventions still apply.

- **Tailwind v4 + Vite.** `@tailwindcss/vite` adds `tailwindcss()` alongside `@vitejs/plugin-react`
  in `vite.config.ts`. `src/renderer/src/styles.css` is the single Tailwind entry:
  `@import "tailwindcss";` plus `tw-animate-css` and `shadcn/tailwind.css`. Tokens are CSS-first
  via `@theme inline`, output is layered (`@layer base/components/utilities`), and app
  `@media` breakpoints, safe-area insets, focus-visible, `100dvh`, reduced-motion, `@assistant-ui`,
  generated-UI `[data-aui=...]`, and markdown/highlight rules are preserved. Existing app CSS is
  retained; only raw rules proven replaced are removed.
- **One palette.** shadcn semantic tokens are mapped onto existing app tokens, not a second
  palette: `background→--bg`, `foreground→--text`, `card→--panel`, `card-foreground→--text`,
  `popover→--panel-raised`, `popover-foreground→--text`, `primary→--accent-button`,
  `primary-foreground→--accent-contrast`, `secondary→--panel-raised`, `secondary-foreground→--text`,
  `muted→--panel-raised`, `muted-foreground→--text-muted`, `destructive→--danger`,
  `border→--border`, `input→--border`, `ring→--accent`. App `--accent`, `--accent-strong`,
  `--accent-button`, `--accent-button-hover`, `--accent-soft`, `--accent-contrast`, `--bg`,
  `--panel`, `--panel-raised`, `--border`, `--text`, `--text-muted`, `--danger`, `--warning`,
  `--success` are unchanged. Note shadcn `accent`/`bg-accent` means accent-background
  (`→--panel-raised`); app brand `--accent` is **not** remapped. Light/dark parity and
  `color-scheme` are preserved.
- **Dark mode.** `@custom-variant dark` (and shadcn) match the app's effective palette, not a
  blind `.dark` class: `data-theme='dark'`, or `data-theme='system'`/unset **and**
  `@media (prefers-color-scheme: dark)`, with forced `data-theme='light'`. `dark:` utilities
  follow the same rule. Persisted `hermes.theme` and `theme.ts` `highlight.js` `<link>` switching
  are untouched. See **Appearance**.
- **shadcn/ui vendored.** `components.json` at `app/`; vendored components under
  `src/renderer/src/components/ui` (`@/components/ui`); `@/lib/utils` (`cn`, re-exported);
  `@/components`, `@/hooks`, `@/lib`. Currently vendored: `Button`, `Input`, `Textarea`, `Label`
  (+ generated `button` baseline). **No runtime shadcn package; no shadcn-vue** (this project is
  React); no unused component dump. App-owned controls use shadcn primitives where compatible;
  custom app chrome, session-row no-shift/inline-delete geometry, `UserMessageRail`,
  transcript scrolling/auto-follow, `StatusIndicator`, generated-UI forms, and exact
  test/accessibility hooks are kept. shadcn `Button` `disabled:*` baseline classes are removed so
  existing `disabled`/class assertions hold.
- **Alias.** `@/*` → `src/renderer/src/*` (TypeScript `paths` + Vite `@`, mirrored in
  `vitest.config.mts`); existing `@shared/*`, `@renderer/*`, `@renderer`, Vite `root` preserved.
- **CLI inside the container.** Run shadcn CLI only inside `hermes-iroh-builder`, from `app/`
  (no host installs, no `openspec init`), e.g.
  `npx shadcn@latest add <name> -y`; review the generated diff and move output into
  `src/renderer/src/components/ui` (a literal `@/` output directory must be relocated). Normalize
  generated `cn` imports to `@/lib/utils`. No new runtime dependency; no formatter.
- **Third-party boundary.** `@assistant-ui/*`, `@assistant-ui/generative-ui` output, `highlight.js`,
  generated/sanitized Markdown, and generated components are **not** converted to shadcn; only
  app-owned wrappers/overrides are restyled. `[data-aui=...]`/`.generative-ui` CSS stays.
  **No generated-UI contract change**: `npm run ui:contract` / `ui:contract:check` still derive
  from `src/renderer/src/generativeRegistry.ts` (`npm test` contract-determinism passes;
  `ui:contract:check` needs a sibling `hermes-iroh-channel` `ui_contract` output in this workspace).
- **Design tokens and hairline grammar.** The restyle is token-driven: radius scale
  (`--radius-sm/md/lg/full`), soft elevation (`--shadow-1/--shadow-2`), a translucent hairline
  color (`--hairline`), motion tokens (`--dur-fast/base/slow`, `--ease-out`), the AI-glow accent
  (`--ai-glow` plus `--ai-glow-from/to` gradient stops, only during generation), and the system
  mono stack (`--font-mono`). Panels use the hairline grammar — one hairline border plus one soft
  shadow, content grouped by whitespace instead of card-in-card — with light/dark parity asserted
  by `tests/release/styles.test.mjs`. All motion is gated by `prefers-reduced-motion` overrides.
- **Glass policy.** `backdrop-filter` appears only on the composer surface and the mobile drawer
  scrim (plus the vendored command-palette overlay, which gates its blur with Tailwind's
  `supports-backdrop-filter:` variant). Every blurred surface declares an opaque fallback in a
  single `@supports not (backdrop-filter: blur(4px))` block at the end of `styles.css`; the
  compact viewport budget is at most two blurred surfaces (asserted by the styles test).
- **Mono layer.** Developer-facing values use `--font-mono`: tool-card names/arguments, status
  values (RTT labels, server status messages), composer response metadata, and the palette hint
  line. Prose never uses it.
- **Command palette.** Built on vendored shadcn `Command` + `Dialog` (`cmdk`, `@base-ui/react`);
  rendered only when `isMobileRuntime()` is false (see `src/renderer/src/runtime.ts`), wired in
  `App.tsx`, and reset (query + selection) on every open. Vendored files live under
  `src/renderer/src/components/ui` with `cn` imported from `@/lib/utils`.
- **Verification.** `npm run typecheck`, `npm test` (`tests/release/styles.test.mjs`, renderer
  accessibility/keyboard/focus/theme/generative-UI tests), `npm run ui:contract:check`, full CI
  order inside the container (see `container/`). No CSP, `withGlobalTauri`, `src-tauri`, Android,
  IPC, protocol, persistence, or release changes.

## Connect to a server

1. Start Hermes Agent with the `Iroh-channel` plugin enabled (see [Server plugin](#server-plugin))
   and obtain either the server endpoint ticket or the server `NodeId`. A ticket is preferred
   because it already carries reachable addresses; a bare `NodeId` relies on Iroh discovery.
2. Start the desktop client and open **Settings** from the sidebar. The **Client NodeId** is
   shown under **Connection** on the settings page. It is stable across restarts and is derived
   from `client.key`.
3. Copy the client `NodeId` and allow it on the server:

   ```text
   /iroh_allow <client_node_id>
   ```

4. Paste the server ticket (or NodeId) into the server target field on the settings page. If the
   server uses a custom relay, enter its URL in **Relay URL**; leave it blank to use the default
   Iroh relay mode.
5. Choose **Save & connect**. The status indicator on the settings page changes from `Connecting…`
   to `Connected`, and the window title follows the live connection state. Choose **Back** to
   return to the chat view.
6. Send a message. The reply streams in token by token, renders Markdown and highlighted code,
   and can be copied as raw Markdown from the completed message. To stop it — from submission
   while waiting for the first reply through streaming — choose the square stop button in place of
   the send arrow (↑) or press `Escape`. You can send one prompt per session and keep several
   sessions generating at once; each row shows a `Working` badge until its response ends.

On the desktop runtime, `Ctrl+K` (`⌘K` on macOS) opens the command palette from any chat view:
type to filter sessions by title case-insensitively, move the selection with `ArrowUp`/`ArrowDown`,
and open with `Enter`. The palette also lists the `New chat` and `Settings` actions and closes with
`Escape` (returning focus to the previous element) or its close control; it never appears on the
mobile runtime and never interrupts a prompt that is already generating.

While connected, Settings and the expanded sidebar append the selected Iroh path's current RTT
estimate to the label, for example `Connected 42ms`. Positive estimates are rounded up to whole
milliseconds and refreshed every 30 seconds. Iroh may expose an initialized estimate before its
first measured sample, so the label reports Iroh's current estimate rather than guaranteeing a
measured value. The value is omitted when no selected path or no positive estimate is available and
cleared on disconnect or error. The collapsed rail keeps its status dot while exposing the full
label through its tooltip and accessible text. The window title stays `Connected`, and the value
measures network latency only, not assistant processing time.

Provide a server target: either an endpoint ticket or a server NodeId. A ticket is preferred and
wins when both fields are filled in, in which case the NodeId is dropped. A save with neither
target, or with an unparseable target, is rejected and the previously saved settings stay in effect.

### Automatic reconnection

While a server target is configured and the app is active, the client retries a failed or
dropped connection without user action. The delays after consecutive failures are 1, 2, 5, and
10 seconds, then 20 seconds for every later attempt, each with ±20% jitter and never more than
20 seconds. A successful connection resets the schedule to the first step. While waiting, the
status remains `error` and its message ends with `Retrying automatically in N s.`

A manual **Connect**, applying a target from settings, or resuming the Android app attempts
immediately instead of waiting for the remaining delay. Prompts submitted during a retry share
the single in-flight connection attempt and never open a second one.

Automatic retries stop when you choose **Disconnect**, when Android suspends the app, and when
no server target is configured. Android runs no foreground service; resuming with a target
reconnects immediately and continues the backoff if that attempt fails.

### Stopping a response

From the moment a prompt is submitted — including while waiting for the assistant's first
frame — the composer's primary action shows a square stop icon in place of the send arrow (↑),
and `Escape` triggers the same action from anywhere in the window. Both apply only to the session
on screen; other sessions keep streaming in the background. The action stays enabled even when
the field is empty; activating it with no submittable text sends nothing. The message field keeps
focus and stays editable while a response is in flight, so the next message can be drafted;
pressing `Enter` does not submit it until that session's generation ends, and other sessions
remain available. Stopping closes the receive side of that prompt stream, releases that
session's lock immediately, and ignores every later frame from that request. The partial answer
stays in the transcript with status `interrupted`, no error banner is shown, and the composer is
available again right away.

Stopping also cancels the active Hermes turn on the server. The local session lock is already
free, while the server briefly reserves that session's slot until cancellation settles. A prompt
sent immediately after a stop that the server rejects with `session_busy` is retried
transparently by the client for about 6 seconds, so the follow-up starts once the server accepts
it without showing a busy error. Deletion is rejected only while the named session is generating;
idle sessions can be deleted even when another session is streaming.

### Deleting a session

Deleting a session removes its transcript from this device. When the configured gateway is
reachable and advertises `session-delete`, the app first asks Hermes Agent to delete the matching
session. A busy agent or a refused request cancels the deletion and keeps the session. When the
gateway is offline or runs an older plugin, only the local copy is removed and a warning says
that the Hermes Agent copy was not removed.

### Appearance

The interface follows the operating system color scheme by default. Change it from the sidebar
theme button — System → Light → Dark → System, with the preference in its accessible name — or
from **Settings → Appearance**, where System, Light, and Dark are radio options.

The choice is stored in the renderer's `localStorage` under `hermes.theme` and survives launches.
**System** keeps following live OS changes; a forced palette ignores them. Both palettes use the
same theme tokens, so the transcript, Markdown code highlighting, tables, status colors, badges,
tooltips, and focus rings stay readable.

### Relay configuration

- **Relay URL empty** — `RelayMode::Default` (the n0 production relay map).
- **Relay URL set** — `RelayMode::Custom` with that single relay for the *client's* endpoint.
  Use `https://…` or `http://…`.
- A ticket already contains the server's addresses. A bare `NodeId` is resolved through
  discovery, with the configured relay URL supplied as an address hint.

## Local data and key backup

Files live in these per-user or app-private directories:

| OS | Path |
| --- | --- |
| Linux | `$XDG_CONFIG_HOME/hermes-iroh-app/`, defaulting to `~/.config/hermes-iroh-app/` |
| macOS | `~/Library/Application Support/hermes-iroh-app/` |
| Windows | `%APPDATA%\hermes-iroh-app\` |
| Android | The app-private data directory, `<app data>/hermes-iroh-app/` (for example `/data/user/0/com.number0.hermesirohapp/files/hermes-iroh-app/`) |

```text
userData/
  client.key                 # raw 32-byte Ed25519 secret key (mode 0600 where supported)
  config.json                # server target, optional relay URL, version
  instance.lock              # single-instance lock, held while the app runs
  history/
    index.json               # active session + session metadata
    <sessionId>.json         # per-session messages, unchanged legacy format
    <sessionId>.attachments.json  # {version:1, messages:{<messageId>:[metadata]}}
    attachments/<sessionId>/<attachmentId>  # raw attachment bytes, no extension
  downloads.json             # ticket-free download records
  downloads/                 # completed originals, named <fileId>.<display name>
    thumbnails/<fileId>-v1.jpg  # generated JPEG previews, safe to delete
```

Attachment metadata lives in a sidecar and bytes in a per-session directory, so the transcript
JSON shape stays compatible: an older build can load and rewrite a transcript without dropping
the sidecar. The renderer never receives or sends attachment paths; it reads `File` objects and
the backend validates, persists, and forwards the bytes.

Transcript and index files are written as compact JSON (no indentation), which is the same JSON
value as the older pretty-printed files: readers are whitespace-insensitive, so an upgrade only
shrinks the on-disk bytes and an older release still loads a file this build wrote.

The Rust backend resolves the desktop directory explicitly and never uses Tauri's default
application-data path, which differs on Linux. On Android it resolves the storage root from the
application's private data directory, without `HOME`, `XDG_CONFIG_HOME`, `APPDATA`, storage
permissions, or runtime permission prompts. The file names, relative layout, and JSON formats
are identical on every platform, so an upgrade keeps the same `NodeId`, settings, sessions,
transcripts, statuses, and response metadata, and a downgrade to an earlier build remains
possible without conversion. Unknown fields in `config.json` are preserved when settings are
saved again.

**`client.key` is the client identity.** Back it up if the machine is replaced. Deleting or
losing it creates a new NodeId that must be allowlisted again. If the file exists but is
unreadable or not exactly 32 bytes, the app reports an actionable identity error and never
overwrites it. Remove the file deliberately to reset the identity. First launch creates the key
with create-new/hard-link semantics and adopts an existing winner, so two simultaneous launches
cannot replace it.

The application holds `instance.lock` for its whole lifetime. A second instance started against
the same data directory exits before touching the key or history with an actionable
"another window is already running" message. To verify the lock manually, launch the app twice;
the second launch must show that message and no new window. Deleting `instance.lock` while the
app runs is harmless: the lock is tied to the open file handle, not the path.

History, index, attachment-sidecar, and attachment files are private (`0600` on Unix) and their
directories are created or corrected to `0700`. Existing world-readable files are tightened on
load; if that fails the app reports it in the startup notice. Unreadable history is never
replaced: the app preserves the file, opens that session read-only with a recovery notice, and
resumes saving after the file becomes readable (fix the permissions, then reopen the chat or
restart the app). Invalid JSON is still preserved as `*.corrupt-<timestamp>`.

History is grouped per session and written atomically. Streaming responses are debounced while
they grow, flushed on terminal outcomes and on quit, and any message still marked `streaming`
at startup is restored as `interrupted`. Invalid history files are preserved next to the
original as `*.corrupt-<timestamp>` and the affected session starts empty with a notice.

Renaming a session updates only its index metadata and sets `customTitle`; the timestamp and
list position stay unchanged, and later first-message title derivation never overwrites the
choice. Deleting a session removes its index entry, transcript, attachment sidecar, and stored
attachment bytes; deletion is blocked only when
that session has a prompt in flight, not when another session is generating. If it was active,
the most recently updated remaining session becomes active; deleting the last session creates a
fresh empty one, so history always keeps at least one session. A failed index write restores the
previous in-memory state and leaves the transcript intact.

Downloads treat the `file_ref` size as a hard budget: a transfer that receives more than the
offer (or more than the 256 GiB cap) is stopped and its partial export is removed. Each attempt
uses its own `*.part-<attempt>` file, so pausing, resuming, or cancelling cannot delete a file
completed by a newer attempt. Transfers fail after 60 seconds without progress or after the
overall transfer budget, release their concurrency slot, and stay retryable. Stored names are
`<fileId>.<display name>`, truncated to 255 bytes on a UTF-8 boundary; reserved Windows device
names are prefixed. **Save As** copies to a unique sibling, syncs it, and renames it over the
chosen path, so a failed copy leaves the destination untouched and a successful copy replaces it
atomically. **Open** asks for native confirmation showing the full path and refuses executable
and script extensions, executable MIME types, and executable/script content signatures; the same
dialog offers **Show in folder** instead. Managed-files downloads go to the platform Downloads
folder (falling back to `<app data>/downloads`) through a sibling `.part` temp file with fsync
and atomic rename under a sanitized, collision-free name; a failure removes the temp file and
never overwrites an existing local file, and the bridge returns only the saved absolute path.

## Security model

- The renderer runs in the operating system webview with no Node.js integration, filesystem
  access, key material, or Iroh objects. Privileged work happens in the Rust process.
- The only bridge is one frozen typed object (`src/renderer/src/bridge.ts`) over Tauri
  `invoke`/`listen`. It contains only the documented operations; there is no generic command
  surface, and `window.__TAURI__` is not exposed (`withGlobalTauri: false`).
- The backend registers exactly 46 commands, checks that the caller is the `main` window, and
  validates every payload and its length before touching keys, configuration, storage, or the
  network. Invalid requests fail without side effects.
- Only locally packaged renderer content is loaded. The production CSP disallows remote scripts
  and connections, navigation outside the application origin is denied, and new windows are
  denied. Development adds only the Vite origin and HMR WebSocket allowances.
- Capabilities grant only core window/event access. No filesystem, shell, process, HTTP, or
  webview-creation permissions are exposed.
- The secret key is never logged, serialized over the bridge, or written outside `client.key`.
  File permissions plus full-disk encryption are the local confidentiality boundary.
- The Iroh endpoint is closed when the application quits, after pending history is flushed.
- On Android the app requests only the Internet permission, renders through the system WebView,
  and keeps identity and history in app-private storage. Suspending the app cancels every
  in-flight prompt, joins their tasks, flushes history, and closes the Iroh endpoint; no foreground
  service runs in the background.

## Release pairing and rollback

This client speaks ALPN `iroh-channel/3` and hello protocol `4`. It requires the synchronized
protocol-4 release of the `hermes-iroh-channel` plugin; older plugin releases cannot exchange
prompts with it because ALPN `/3` and hello `4` are a breaking pair. Install and restart the
plugin on the Hermes host, then update the desktop app — not the other way round. Keep the
`package.json` version as the single source for app metadata (`npm run tauri:sync` updates the
Tauri/Cargo manifest copies) and tag releases `v<version>` together with the matching plugin
release.

Rolling back requires downgrading **both** sides together: ALPN `iroh-channel/3` is intentionally
incompatible with `iroh-channel/2`, so a protocol-3 app cannot talk to a protocol-4 plugin and
vice versa. History and attachment storage records stay readable across the rollback because
tickets are transient and no on-disk schema changed; every desktop installer must remain at or
below 25,000,000 bytes, and the release workflow checks that budget before publishing.

## Protocol summary

One bidirectional QUIC stream per prompt over an Iroh connection using ALPN `iroh-channel/3`.
The endpoint also advertises the iroh-blobs ALPN while temporary attachment uploads may be active;
the server sidecar dials it using a ticket from the prompt metadata.

### Capability probe

Attachment and generative-UI support are negotiated per configured target on a throwaway stream;
the ALPN stays `iroh-channel/3`, and text-only prompts never probe. The client writes the first
line and finishes its write side; a protocol-4 server replies with the second line and finishes.

```json
{"type":"hello","protocol":4,"features":["attachments","generative-ui","ui-control","blobs-out","blobs-in","managed-files"]}
{"type":"hello","protocol":4,"features":["attachments","generative-ui","ui-control","blobs-in","managed-files"],"blobs_node_id":"<64-character hexadecimal sidecar node id>"}
{"type":"hello","protocol":4,"features":["attachments","generative-ui","ui-control","blobs-out","blobs-in","managed-files"],"commands":true}
{"type":"hello","protocol":4,"features":["attachments","generative-ui","ui-control","managed-files"],"commands":[{"name":"model","description":"Switch the active model","category":"core","argument_mode":"options","args_hint":"<model>","aliases":["m"]}]}
```

`managed-files` opts in to the managed-files stream operations described below. A server that
does not advertise it leaves the Files view showing "File management is not supported by this
server." and never receives a `files_*` request.

`blobs-in` is advertised together with a valid 64-character hexadecimal `blobs_node_id` only
while the server's blobs sidecar is ready. The client enables temporary blob attachment uploads
pinned to that sidecar node id; a missing or malformed `blobs-in`/`blobs_node_id` keeps the inline
fallback. The negotiated result is cached per configured target for the application run.

Adding `"commands":true` requests the bounded gateway command catalog on a dedicated probe; the
composer sends it lazily on the first `/`, so text-only prompts and non-slash drafts never ask for
a catalog. The response caps the list at 200 entries and may omit `commands` entirely; an absent
or empty array means no catalog, and the composer leaves slash text as ordinary input. The
client drops invalid entries and caches the catalog per configured target until the configuration
changes or the app restarts. A failed catalog probe leaves the menu unavailable without affecting
prompts or reports of an old server.

Only an `error` with `invalid_prompt` means “server too old”. `unauthorized`, `rate_limited`,
timeouts, and transport failures surface as those failures. The result is cached for the
application run.

### Managed files

When the server hello advertises `managed-files`, the Files view opens dedicated bidirectional
streams with one JSON request line (at most 64 KiB, 4096-byte paths) and bounded responses:
`files_list` (256 KiB / 1000 entries, ordered `roots` metadata), `files_read` (`files_read_start`
header plus exactly `size` raw bytes in 256 KiB chunks), `files_upload` (positive `size` up to
100 MiB; `files_upload_ready` then exactly `size` raw bytes, then a `files_upload` result), and
`files_mkdir`/`files_delete` result frames. Raw transfers use a 30-second idle timeout; short or
oversized reads, uploads whose accumulated chunks exceed the declared size, and stalled transfers
abort the stream and remove temporary upload data. Stable error values
(`managed_files_unavailable`, `invalid_path`, `path_forbidden`, `not_found`, `not_a_file`,
`not_a_directory`, `conflict`, `directory_not_empty`, `file_too_large`, `io_error`,
`internal_error`, plus `unauthorized`, `timeout`, `rate_limited`, `invalid_prompt`, and
`prompt_too_large`) map to fixed user-readable messages without host paths. Upload sessions live
only in app memory between bridge calls; the registry holds at most four concurrent sessions
with a two-minute idle expiry, and sessions are cancelled and discarded on finish, cancel,
transport error, connection loss or reconnect, explicit disconnect, shutdown, or suspend. Upload
finish requires the result frame followed by end-of-stream, rejecting trailing response bytes.
Downloads stream to the platform Downloads folder
(fallback `<app data>/downloads`) into a sibling `.part` file, verify the exact byte count, fsync,
and atomically rename under a sanitized portable collision-free name.

### Text prompts

Client request (exactly one prompt line; the write side stays open for later UI responses):

```json
{"type":"prompt","session_id":"<session id>","text":"<message>"}
```

Server response (JSON Lines):

```json
{"type":"start","session_id":"<session id>"}
{"type":"delta","content":"token"}
{"type":"tool","name":"search","arguments":{"query":"docs"},"id":"call-1","truncated":false}
{"type":"tool_wait","request_id":"ui-1","tool_call_id":"call-1","mode":"prompt_user"}
{"type":"tool_result","request_id":"ui-1","tool_call_id":"call-1","mode":"prompt_user"}
{"type":"done","metadata":{"schema":1,"generated_at":"2026-11-21T12:00:00.000Z","latency_ms":812}}
{"type":"error","message":"reason"}
```

- `start` is required before deltas; the echoed session id must match the request.
- `delta.content` is appended in arrival order.
- `tool` is optional and described below. It never changes delta text or the terminal outcome.
- `tool_wait` and `tool_result` are non-terminal and only describe a pending or confirmed UI
  response inside the same turn.
- `done` and `error` are terminal. Unknown frame types are ignored.
- `done` may carry an optional `metadata` object. A bare `{"type":"done"}` remains valid and
  completes the response exactly as before. `error` never carries metadata.
- The client shows the latest completed response's model, output token throughput, compact
  context, and estimated cost in small right-aligned text under the message field, separated by
  ` · `. Metadata is never rendered inside transcript messages.
- Malformed JSON, invalid UTF-8, missing fields on known frames, and lines over 1 MiB are
  protocol errors that terminate the request. The one exception is an unusable optional `tool`
  frame, which is ignored.

### Attachment prompts

An attachment prompt carries metadata in the prompt line. Entries without a `ticket` are followed
by one or more chunk lines on the same stream before the write side is finished; entries with a
`ticket` are transferred over iroh-blobs and send no inline chunks. Inline and blob entries may be
mixed in one prompt:

```json
{"type":"prompt","session_id":"s1","text":"what is wrong here?","attachments":[{"id":"a1","name":"error.png","mime":"image/png","size":123456,"ticket":"<blob ticket>"},{"id":"a2","name":"notes.txt","mime":"text/plain","size":5}]}
{"type":"attachment","id":"a2","data":"aGVsbG8="}
```

- 1–10 attachments per prompt. Each id matches `[A-Za-z0-9_-]{1,64}` and is unique; `name` is a
  display-only safe basename of at most 255 characters (no `/`, `\`, or control characters);
  `mime` is non-empty and at most 255 characters; `size` is a positive integer of at most 10 MiB;
  the declared total is at most 25 MiB for both inline and blob transfers. Empty text is valid
  only with at least one attachment.
- When `blobs-in` and a valid `blobs_node_id` are negotiated, the app stages each attachment's
  raw bytes as a temporary blob in a private store under its app data directory, serves it on the
  iroh-blobs ALPN from the existing endpoint, and includes its `ticket` in the prompt metadata.
  Blob connections are accepted only from the advertised server sidecar node id. Temporary blobs
  and tickets are scoped to the pending prompt and removed on terminal outcome, cancellation,
  timeout, transport failure, disconnect, or shutdown; leftover temporary upload data is deleted
  at startup. Tickets are bearer credentials and are never persisted in history or included in
  logs or error messages.
- When `blobs-in` is absent or invalid, or staging the temporary provider fails, the app sends the
  attachment through the inline base64 chunk path without failing the prompt. There is no
  automatic inline retry after the server reports a blob transfer error.
- Inline bytes are split into 36 KiB pieces, so every chunk stays below the 64 KiB JSON-line cap.
  Each `data` value is canonical RFC 4648 base64 with padding and no whitespace. The server
  concatenates decoded bytes by id and requires the total to equal `size` exactly. Blob entries
  are fetched by the server sidecar over iroh-blobs without base64 chunk frames.
- Unknown ids, duplicate completion, missing files, early EOF, non-canonical base64, malformed
  tickets, and size mismatches are `invalid_attachment`; count/declared-size violations are
  `attachment_too_large`; a blob fetch or provider transfer that cannot complete is
  `attachment_transfer_failed`; a validated file refused during staging is `attachment_rejected`.
  Oversized lines remain `prompt_too_large`. The server validates the complete attachment set and
  does not submit a partial prompt to the assistant.
- The initial prompt line allows 30 seconds; attachment data allows 30 seconds of idle time
  between inline chunks and 120 seconds total for inline chunks plus blob fetches. Validation
  completes before session state, `start`, or the agent turn, and the upload holds the session's
  one-in-flight slot. The client measures the final serialized prompt line (including attachment
  metadata and any ticket values) and rejects anything over 65,536 bytes locally before writing
  it or appending the user message. Cancelling during upload stops serving temporary blobs and
  discards the partial prompt.

Protocol 4 is intentionally incompatible with protocol 3. A server that predates protocol 4
answers the hello with `invalid_prompt`; the app then reports that a synchronized server upgrade
is required, and no prompt bytes are sent for an attachment or UI-capable prompt. Text prompts
also require the protocol-4 ALPN.

### Tool progress lines

A server may send an optional `tool` frame after `start` and before the terminal frame to
describe a tool call that the assistant is about to explain in its answer:

```json
{"type":"tool","name":"search","arguments":{"query":"docs"},"id":"call-1","truncated":false}
```

- `name` must be a non-empty string and `arguments` must be a JSON object. A frame without
  either is ignored instead of failing the request; malformed JSON is still a protocol error.
- `id` and `truncated` are optional. A non-string `id` is treated as absent, and a non-boolean
  `truncated` as `false`.
- The call is associated with the next new non-empty line introduced by subsequent `delta`
  frames. The line index is zero-based over the full assistant content, including blank lines.
  Text that continues an already started line never consumes a call. When several calls arrive
  before one delta, they bind to successive new lines in frame order.
- A tool frame before `start` or after the terminal frame is ignored. Ordinary calls that never
  match a line are discarded when the response ends; a UI call may render without one.
- Tool frames are presentation-only: the stored content is exactly the concatenated delta text,
  and the terminal outcome is unchanged. Ordinary calls render as focusable progress rows with
  tooltips. `present`, `prompt_user`, and `render_spec` calls render as native generative-UI
  blocks instead, as described below. A server that sends no tool frames produces the same
  text-only transcript as before.

### Interactive generative UI

A UI tool frame carries `mode` (`present`, `prompt_user`, or `render_spec`), an optional `title`,
an optional `display` (`inline` or `standalone`), and a server `request_id`. Its `arguments` are
untrusted display data rendered through the offline-safe `@assistant-ui/generative-ui`
vocabulary. UI calls do not need a progress line and render in arrival order.

```json
{"type":"tool","name":"prompt_user","id":"call-1","arguments":{"question":"Continue?","components":[{"_type":"Button","label":"Yes","_action":{"type":"answer","value":"Yes"}}]},"mode":"prompt_user","request_id":"ui-1"}
{"type":"tool_wait","request_id":"ui-1","tool_call_id":"call-1","mode":"prompt_user"}
```

- `present` is display-only and never writes a UI response. `prompt_user` waits for one
  correlated `answer`; `render_spec` waits for one `spec_validation`. The wait keeps the turn in
  progress. The client writes the control frame on the same open prompt stream:

```json
{"type":"ui_response","request_id":"ui-1","tool_call_id":"call-1","response_type":"answer","payload":{"value":"Yes"}}
```

- Each UI frame is limited to 256 KiB of encoded JSON; ordinary tool frames stay at 16 KiB.
  Oversized, truncated, malformed, unknown, stale, or cross-request payloads are rejected
  locally or shown as a fallback instead of breaking the turn.
- The client supports the full offline-safe vocabulary, including text, media, facts, controls,
  forms, layout, lists, tables, charts, citations, alerts, carousels, and icons. Images are
  limited to `data:` URLs, maps render as static place lists, citations never fetch their target,
  and diagrams show their source. No payload may load remote resources or execute HTML/script.
- The legacy `⟨answer⟩` text marker is not a protocol-4 answer: if a user sends it, the server
  treats it as an ordinary prompt. Answered blocks persist with their submitted summary; controls
  are disabled after submission and duplicate activations are ignored.
- Rendering UI is an app capability, not Hermes tool registration. The synchronized plugin must
  generate and load its `ui_contract/` artifacts before the model can emit these tools.

### Spec mode

`render_spec` accepts a complete `{root, elements, state}` spec or an array of JSON Patch
operations. The client applies the patches, validates the result against the same component
catalog, renders it with `SpecRenderer`, and returns `{ok, issues, feedback}` as the tool result
in the same turn. Validation covers unknown types, missing children or slots, invalid props,
cycles, unknown events/actions, and invalid formulas; issue paths are JSON Pointers for repair.
Spec state, `$bindState`, formulas, conditions, `repeat`, named slots, and allowlisted host
actions (`setState` plus `answer`) run locally without model-written code. The renderer is a
separate lazy chunk, so ordinary chats do not load generative-frame.

### Generative UI vocabulary and contract

The component allowlist lives in `src/renderer/src/generativeRegistry.ts` (schemas) and
`src/renderer/src/generativeUi.tsx` (offline-safe renderers). It starts from
`defaultGenerativeUILibrary` and overrides Markdown (sanitized), Image (`data:` only), Map
(static list), and Table (local horizontal scroll); Diagram shows its source and Citation
opens only on an explicit click. No vocabulary component fetches a remote resource.

Custom components are added to `customGenerativeComponents` in the registry:

```ts
import { z } from 'zod'

export const customGenerativeComponents = {
  Rating: {
    description: 'A five-point rating.',
    properties: z.object({ score: z.number().min(1).max(5) }),
    events: ['answer'],
    slots: ['default'],
    render: () => null,
  },
}
```

The schema-only entry supplies the model contract; add its real renderer as an
override in `createGenerativeLibrary` (or keep the structural default) so the
`.ts` registry stays importable by the generator without JSX.

Run `npm run ui:contract` from `app/` after changing the registry to regenerate the sibling
plugin's `ui_contract/` artifacts (set `HERMES_IROH_CHANNEL_DIR` when the plugin is not a
sibling checkout) (`manifest.json`, the three schemas, and `guidance.txt`). The command
is deterministic; `npm run ui:contract:check` exits non-zero when the committed artifacts are
stale. Add a `render` override next to the schema when the default structural renderer is not
enough; the vocabulary is the security boundary, so an unregistered type only renders a
fallback notice.

### Response metadata

A successful `done` frame may include `metadata` describing the turn. The server caps it at
4096 bytes and omits it when no metadata is available.

| Field | Type | Meaning |
| --- | --- | --- |
| `schema` | integer | Metadata version; currently `1` |
| `generated_at` | string | ISO-8601 UTC timestamp when the terminal frame was built |
| `latency_ms` | integer | Milliseconds from prompt acceptance to the terminal frame |
| `model` | string | Model that produced the turn, when reported |
| `provider` | string | Provider for that model, when reported |
| `usage` | object | Per-turn token counts: `input_tokens`, `output_tokens`, `total_tokens`, and `reasoning_tokens`, `cache_read_tokens`, `cache_write_tokens` when available |
| `session_usage` | object | Cumulative conversation counters: `input_tokens`, `output_tokens`, `total_tokens`, `api_calls`, `estimated_cost_usd`, `cost_status`, `cost_source`, and the context fields `context_tokens`, `context_length`, `context_percent` when available |
| `balance` | object | Account view: `provider`, `remaining_micros`, `remaining_usd`, `subscription_micros`, `subscription_usd`, `subscription_limit_usd`, `purchased_micros`, `purchased_usd`, `paid_access`, `as_of_ms`, and an optional `plan_gauge` with `id`, `label`, `used_bp`, `resets_at_ms` |

- `schema`, `generated_at`, and `latency_ms` are always present; every other field is omitted
  when the server does not expose the value. `usage` describes one turn while `session_usage`
  describes the whole conversation.
- Unknown fields at every level are ignored and a newer integer `schema` is accepted, so the
  metadata can grow without a protocol revision.
- Metadata that is not an object or lacks a valid required field is discarded. The turn still
  completes with a bare `done` and no protocol error; metadata on an `error` frame is ignored.
- The client stores recognized metadata with the completed assistant message, so the composer
  status survives session switches and restarts.
- EOF before a terminal frame becomes a `connection-closed` error that mentions the allowlist.
- A user-initiated stop closes the receive side of that session's active stream and adds no
  protocol frame. Late `delta`, `done`, or `error` frames from that request are ignored, that
  session's lock is released immediately, and the partial message is stored as `interrupted`.
- Each session allows one prompt in flight. A second submission in the same session is rejected
  as busy, while prompts in different sessions run concurrently with independent terminals.
- `prompt_cancel` accepts an optional `{"sessionId":"<id>"}` payload to cancel only that session;
  without a payload it cancels every active request.
- `prompt_respond` accepts `requestId`, `toolCallId`, `responseType` (`answer` or
  `spec_validation`), and a JSON-object `payload`. It writes one bounded `ui_response` only when
  that call is still pending on the active stream; stale, duplicate, cross-session, malformed,
  or oversized responses return `false` or a validation error without writing a frame.
- Connection reuse is attempted across prompts; if the server closes the connection, the next
  prompt reconnects before sending. While automatic reconnection is active, a closed connection
  is also re-established without waiting for the next prompt.

### Stored tool calls

Matched tool calls are persisted with the assistant message as an additive optional field:

```json
{
  "id": "assistant-1",
  "role": "assistant",
  "content": "Searching the docs…\nHere is the answer.",
  "createdAt": "2026-11-21T12:00:00.000Z",
  "status": "complete",
  "toolCalls": [
    {
      "id": "call-1",
      "name": "search",
      "arguments": { "query": "docs" },
      "truncated": false,
      "lineIndex": 1
    },
    {
      "id": "call-2",
      "name": "prompt_user",
      "arguments": { "question": "Continue?" },
      "lineIndex": -1,
      "mode": "prompt_user",
      "title": "Choose",
      "display": "inline",
      "result": { "value": "Yes" },
      "interactions": { "entries": [] },
      "uiState": { "count": 2 }
    }
  ]
}
```

- `toolCalls` is omitted when the assistant message has no matched calls. `id` and `truncated`
  are omitted when unset.
- Histories written before this field load unchanged with no tool rows; the field is not
  required, so older builds can also read a newer transcript and keep its content.
- Unusable entries are skipped when a session is loaded. A message remains readable even when
  every stored call is invalid, and an otherwise invalid history file is still preserved as
  `*.corrupt-*`.
- Calls survive session switches, restart, interruption, and failure with the same content and
  line indexes. UI calls also restore optional `mode`, `title`, `display`, `result`,
  `interactions`, and bounded `uiState`; `lineIndex` is `-1` for a call with no progress line.
  Malformed or oversized optional fields are ignored without discarding the call or message.

## Troubleshooting

| Symptom | Meaning and action |
| --- | --- |
| `Connecting…` then timeout | The server was not reachable within 30 seconds. Re-check the ticket/NodeId, relay URL, and that the plugin is running. Retries continue automatically with backoff; choose **Disconnect** to stop them. |
| Connection closed before a response | The client was likely rejected. Run `/iroh_allow <client_node_id>` for the NodeId shown on the settings page. |
| Connection reset / refused | The server or relay dropped the connection. The client retries automatically after 1, 2, 5, and 10 seconds, then every 20 seconds; choose **Connect** to try immediately or **Disconnect** to stop. |
| Repeated `error` with `Retrying automatically in …` | The client is waiting for the next automatic attempt. Fix the target or server, press **Connect** to retry immediately, or press **Disconnect** to stop retries. |
| `startup reports an identity error` | `client.key` is unreadable or not 32 bytes. Restore the backup or deliberately delete it to create a new identity. |
| Window does not start on Linux | Install the WebKitGTK 4.1 runtime (`libwebkit2gtk-4.1-0`) and a GTK-compatible desktop session. |
| Settings will not save | A target is required and the ticket/NodeId must parse. If both fields are filled the ticket wins and the NodeId is dropped. The last valid settings remain active. |
| `session_busy` after stopping | The client retries transparently while the server cancels the stopped turn and briefly reserves the session slot; the local lock is already free. The error appears only if the server stays busy past the ~6 s retry window; send the prompt again shortly. |
| “Update the Hermes Iroh-channel server…” when attaching | The server answered the protocol-4 hello with `invalid_prompt`, so it predates protocol 4. Upgrade the plugin; no prompt bytes are sent until both sides match. |
| Attachment is rejected before sending | Files must be non-empty, at most 10 MiB each, and at most 25 MiB total for one draft (10 files maximum), and the final prompt line with any ticket metadata must fit 65,536 bytes. The composer shows which limit was exceeded and keeps the rest of the draft. |
| Attachment upload reports `attachment_transfer_failed` | The server sidecar could not fetch a temporary blob from this client, for example because the sidecar is unavailable or the connection dropped during transfer. The temporary upload data was removed; retry, or upgrade the paired plugin/app so inline fallback or blob transfer is available. |
| Clipboard image is not attached | The webview exposed no clipboard file or text and the backend could not read an image. Copy the image again or use the attach control; the draft is preserved. |
| A prompt submitted during a response does not start yet | It is queued for that session. It starts automatically after the active turn completes, fails, or is stopped; use the queue's remove control to discard it. Queues are in memory only and clear on restart. |
| A question appears as plain text instead of an interactive block | Hermes used its built-in `clarify` tool. Enable plugin tool override on the host (`plugins.entries.iroh-channel.allow_tool_override: true`), restart the gateway, and retry; the plugin then routes `clarify` through `prompt_user`. |
| An answered form shows no reply for minutes | The answer was sent and Hermes is still working on the turn; the client reports a timeout only after about 11 minutes without a frame. Use **Stop** to cancel earlier. |
| History notice after launch | A history file was invalid; it was preserved as `*.corrupt-*` and that session starts empty. |
| Installer rejected for size | Every installer must be at most 25 MB. The release workflow fails instead of publishing an oversized asset. |
| Update notice does not appear | Desktop checks run shortly after launch and then every 12 hours; Android checks the same manifest. Only the newest non-prerelease GitHub release is offered, so a prerelease tag is ignored. Failed checks stay silent and retry later. |
| Update install fails | The notice keeps the error and offers **Try again**; the current version stays usable. Verify the release contains `latest.json` and a matching `.sig` for this platform and architecture. |
| Android shows an update but no Install button | Intentional: Android updates are installed manually from the release-page link. The app never downloads or installs an APK itself. |
| Release fails on updater signing | Set `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`; the desktop jobs refuse to publish without both. |
| No Android asset for the device | Only an arm64 APK for Android 7.0 (API 24) and newer is published. 32-bit ARM and x86 devices are not supported. |
| Android blocks the APK install | Allow installation from unknown sources for the browser or file manager that opens the APK, then open it again. |
| Android renders a blank or outdated UI | Update the system WebView from the Play Store or the device's app store; the app does not bundle a browser engine. |
| Android stops a response when backgrounded | The app closes its Iroh endpoint while suspended and saves the partial answer as interrupted. Return to the app to reconnect immediately; automatic retries resume while it is in the foreground. |

## Publishing a release

Pull requests and branch pushes run `.github/workflows/ci.yml`, which calls the reusable
`.github/workflows/verify.yml`: type checking, the Vitest suite, the Rust tests, clippy,
rustfmt, and the version-manifest check. The Linux build dependencies live in the
`.github/actions/install-linux-deps` composite action, shared by both callers, so quality gates
no longer depend on a release tag.

The release workflow (`.github/workflows/release.yml`) runs on pushes to `main` and on tags
matching `v*`. On a `main` push it computes the tag `v<package.json version>` and skips the run
when that tag or GitHub Release already exists, so ordinary commits do not build installers. A
new version is published automatically:

1. Bump `version` in `package.json` and run `npm run tauri:sync`. It updates
   `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml`, `package-lock.json`, and the root entry
   of `src-tauri/Cargo.lock`; `npm run tauri:check` is the read-only counterpart. Commit all of
   them.
2. Push to `main`. The workflow publishes the release under the matching `v<version>` tag (the
   tag is created automatically). A `v*` tag can still be pushed explicitly to run or refresh a
   release.
3. The workflow fails before packaging when `npm run tauri:check` finds that any of those five
   files disagree; on a tag push it also requires the tag to match `package.json`. On success it
   runs the same reusable verification workflow, builds
   Windows x64/arm64, macOS arm64, Linux x64/arm64, and the Android arm64 APK, builds the minimal
   Linux AppImages with `scripts/build-appimage.sh`, renames every artifact into the release
   contract, zips the macOS application with `ditto`, and enforces the 25 MB installer budget.
   It resolves every bundle path from `CARGO_TARGET_DIR`, builds the renderer exactly once (via
   `beforeBuildCommand`), and verifies the exact expected asset-name set with
   `scripts/verify-release-assets.mjs` instead of counting extensions before it un-drafts the
   release. It generates `latest.json` with `scripts/build-updater-manifest.mjs`, then publishes
   one release with all nine installers, the signed desktop updater bundles, `latest.json`, and
   `SHA256SUMS.txt`.

`scripts/release-assets.mjs` is the single source for asset naming and verification: the
collection script, the size check, the manifest builder, the tests, and the workflow verification
all read the same table. The manifest step fails when an updater signature is missing, and the
size check still measures only the nine installers. A duplicate destination fails the run
instead of silently dropping one of the artifacts, and the staging directory is cleared before
every collection. `scripts/build-appimage.sh` pins
the `appimagetool` release and verifies its SHA-256 (`APPIMAGETOOL_SHA256_X86_64` /
`APPIMAGETOOL_SHA256_AARCH64`) before running it, writing to a temporary path and renaming on
success.

### Android signing secrets

The Android job requires four repository secrets and fails without them, so a release never
contains an unsigned or debug-signed APK:

```bash
base64 -w0 release.keystore | gh secret set ANDROID_KEYSTORE_BASE64
gh secret set ANDROID_KEYSTORE_PASSWORD
gh secret set ANDROID_KEY_ALIAS
gh secret set ANDROID_KEY_PASSWORD
```

The APK is self-signed by the project and is not distributed through an app store. **Back up the
release keystore and its passwords like `client.key`.** An installed APK can only be updated by
an APK signed with the same key; if the keystore is lost, users must uninstall the app and
allowlist the new client `NodeId` after reinstalling.

### Updater signing key

Desktop releases sign the updater manifest and bundles with a minisign key. The public key is
pinned in `src-tauri/tauri.conf.json` (`plugins.updater.pubkey`); the private key never enters
the repository. Generate the pair once and store both secrets:

```bash
npx tauri signer generate -w ~/.hermes-iroh/updater.key
gh secret set TAURI_SIGNING_PRIVATE_KEY < ~/.hermes-iroh/updater.key
gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD
```

The password is the one chosen during generation. The desktop build jobs fail before packaging
when either secret is missing rather than publishing an unsigned update.

**Back up the private key and its password like the Android release keystore and `client.key`.**
If the key is lost, installed apps cannot verify a new updater manifest and must be reinstalled
manually once; rotating the key has the same one-time cost.

For a prerelease, use a semver prerelease suffix in `package.json` and push to `main`; the
generated GitHub Release is marked as a prerelease. Pushing the matching tag explicitly does the
same:

```bash
git tag v0.2.1-rc.1
git push origin v0.2.1-rc.1
```

Re-run a failed workflow from the Actions page. The draft-first flow reuses an existing draft or
published release and re-uploads assets with `--clobber`.

To roll back a release, delete the GitHub Release and the tag:

```bash
gh release delete v0.2.1 --yes
git push origin --delete v0.2.1
git tag --delete v0.2.1
```

## Manual end-to-end verification

1. Start Hermes Agent with the `Iroh-channel` plugin installed (see [Server plugin](#server-plugin)).
   Note its endpoint ticket or NodeId.
2. Launch `npm run tauri dev` in this directory. Expected: a window opens with the title
   `Hermes Iroh: <version> - Disconnected`, no application menu bar, a sidebar with the session list and a
   **Settings** action, and a settings page showing a `Disconnected` status and a non-empty
   client NodeId.
3. Copy the client NodeId from the settings page and run `/iroh_allow <client_node_id>` on the
   server. Expected: the server confirms the allowlist entry.
4. On the settings page, enter the server ticket (or NodeId), choose **Save & connect**.
   Expected: the status indicator becomes `Connected` or `Connected <n>ms` when Iroh exposes a
   positive RTT estimate, while the window title remains `Hermes Iroh: <version> - Connected`;
   restarting the app restores the saved settings and NodeId.
5. Send `Write a short Python function and explain it`. Expected: the user message appears
   immediately; the assistant message appears when streaming starts and grows in place;
   Markdown and a highlighted fenced code block render; embedded HTML is escaped.
6. Use **Copy answer**. Expected: the clipboard contains the original Markdown, including the
   code fence, not the rendered HTML.
7. Create a new chat, send a different message, then switch back. Expected: transcripts are
   isolated, and session titles derive from the first message of each chat.
8. Quit and relaunch. Expected: the active session and both transcripts are restored. If the
   app was quit mid-stream, the partial answer is shown as interrupted.
9. Verify composer behavior: `Enter` sends, `Shift+Enter` inserts a newline, whitespace-only
   input does nothing, the primary action stays enabled (showing the square stop icon from
   submission until `done`, `error`, or a stop), and the message field keeps focus and stays
   editable while a response is in flight, with only submission blocked.
10. Stop the server and send another prompt. Expected: the request fails with a timeout or
    connection error, the user message remains marked failed, and the composer becomes
    available again.
11. Create enough chats to overflow the session list, then resize the window to 360×600 and cross
    the 720/721 px boundary while a draft is present. Tab through the sidebar **Settings** action,
    the settings page controls, the session list, message copy buttons, and the composer. Expected:
    the draft survives, only the Sessions area scrolls; the brand and the
    connection-status/**Settings** footer stay anchored. Every control is reachable, focus is
    visible, and the connection state is conveyed by text in the settings status indicator and
    the window title as well as color.
12. Collapse the sidebar with the toggle, then expand it. Expected: the rail keeps the toggle,
    status, and **Settings** reachable with the keyboard, hides all session content, and removes
    session entries from the accessibility tree; the toggle's accessible name changes between
    `Collapse sidebar` and `Expand sidebar`. At 360 px and 720 px widths the sidebar starts as a
    drawer over a backdrop. With enough sessions to overflow, only the Sessions area scrolls while
    the drawer, brand, footer, and backdrop stay positioned; selecting a session or the backdrop
    closes it. At 721 px and 1180 px it starts expanded.
13. Start a long response, then choose the stop button; repeat with `Escape`. Expected: the
    primary action shows the square stop icon while generating, the partial answer stays visible and
    is marked interrupted, no error banner appears, and another prompt can be sent immediately.
    If the server briefly answers `session_busy`, the client retries transparently and the
    follow-up starts once the server accepts it.
14. With `Iroh-channel` plugin 1.2.0 or newer running on the server, send a prompt. Expected:
    small right-aligned text under the message field shows the model, output token throughput,
    compact context, and estimated cost from the latest completed response, separated by ` · `,
    for example `Qwen/Qwen3.7-Flash · 103.4 tok/s · 217.4K / 1M (22%) · $0.00`. The completed
    message itself shows no metadata text, and absent values are omitted rather than shown as
    `null`, `0`, or a dash.
15. Restart the desktop app and reopen the session. Expected: the composer status shows the
    restored values. Switch to another session and back: expected, the status follows the active
    session and is absent when that session has no completed metadata.
16. Connect to a server that sends a bare `{"type":"done"}` (an older plugin or no available
    metadata). Expected: the response completes normally, no composer status appears, and no error
    appears. Stop a response mid-stream against a metadata-capable server: expected, the partial
    message is marked interrupted and the composer status keeps its previous values.
17. Hover the `...` area at the end of a session row, focus it with the keyboard, and tap it in a
    touch-emulated viewport. Expected: **Rename** and **Delete** cross-fade into the same fixed
    slot, only one row is open at a time, `Escape` closes it and returns focus to the trigger, and
    the trigger and **Rename** stay available while responses generate. **Delete** is disabled
    only on a row whose session is currently `Working`.
18. Choose **Rename**, edit the prefilled title, and press `Enter`; try an empty title and `Escape`.
    Expected: empty input shows an inline message and stays open, cancel restores the old title,
    save updates the row immediately without reordering it, and the custom title survives the
    first message and an app restart.
19. Choose **Delete** and confirm or cancel; repeat for the active session, an inactive session,
    and the only session. Expected: the destructive confirmation appears first and focuses
    **Cancel**, confirming removes the session and its transcript, deleting the active session
    selects the most recently updated remainder, deleting the last session creates a new empty
    chat, and focus moves to the newly active row. A failed delete keeps the row and shows a
    warning. Deleting a session while it is `Working` is rejected; an idle session can be deleted
    while another session generates.
20. Open a conversation with at least three user messages and enough content to overflow the
    transcript, then hover, focus with `Tab`, and activate markers in the rail at the trailing
    edge. Expected: one short marker per user message appears in the gutter left of the scrollbar;
    hover and keyboard focus open a tooltip containing only that user message's text, clamped
    inside the chat and clear of the marker; each marker is named
    `Your message <n> of <total>: <preview>` with a visible focus ring. Clicking or pressing
    `Enter` scrolls the message to the top with a small inset, no rail appears for assistant-only
    or fitting transcripts, and a jump far up stops following streamed content while a jump near
    the bottom keeps following.
21. Enable reduced motion, narrow the window to 720 px, and send a long reply. Expected: marker
    activation jumps immediately with no smooth scroll, the rail stays usable without covering
    message text at compact widths, and a dense conversation keeps every marker visible and
    focusable in order.
22. With a Hermes host that supports `present` registration, request a card with a button and
    activate it. Expected: the block appears without a tool progress row; one ordinary user
    message is appended, the transcript and rail show `Answered: …`, and repeated clicks do
    nothing. Restart and reopen the session: the block remains read-only.
23. Submit a form with several named controls while its session is idle and then while another
    session's response is running. Expected: the readable summary contains the submitted field
    values, the block no longer offers active controls, and no raw answer marker or tool id
    appears in the transcript or rail.
24. Exercise truncated, invalid, unknown-only, and oversized `present` payloads with a protocol
    test server. Expected: each shows a visible interactive-block fallback; surrounding Markdown,
    the composer, and ordinary tool rows remain usable.
25. On a Hermes host without the required tool-registration API, connect and send an ordinary
    prompt. Expected: plain-text Iroh chat still works; the server does not claim interactive
    `present` support, and the desktop app does not attempt to register the Hermes tool itself.
26. Send a long response in one session, switch to another session, and send a second prompt.
    Expected: both rows show `Working`, both transcripts keep streaming while hidden, unsent
    drafts survive switching, and **New chat**, row selection, and **Rename** stay available.
    Press `Escape` or use the stop button: only the session on screen stops; the other keeps its
    badge. Let both finish, cancel one, and fail one with a protocol test server; each badge
    disappears on its own terminal outcome.
27. Change the theme from the sidebar theme button and from **Settings → Appearance**. Expected:
    System is the default; each activation of the sidebar action advances System → Light → Dark →
    System and its accessible name reports the preference; the settings radio group offers all
    three options and applies a click immediately. A forced Light or Dark palette survives a
    relaunch and the code-block highlighting follows it, while **System** keeps following live OS
    changes without losing the draft, focus, or active session. In both palettes the transcript,
    code blocks, tables, badges, tooltips, settings controls, and focus rings keep readable
    contrast, both sidebar icon buttons stay reachable in the rail at the minimum width, and a
    forced launch shows no flash of the other palette before the first paint.
28. Ask the assistant for a small PNG, JPEG, GIF, or WebP file and download it. Expected: while the
    transfer runs the card shows progress; on completion a `Downloaded <file name>` banner appears
    at the top and disappears without user action after 7 seconds, while the manual dismiss control
    removes it immediately. The card replaces its **Open** button with a bounded JPEG preview and
    keeps **Save As** available.
29. Click the preview, then focus it with `Tab` and press `Enter`. Expected: a native dialog shows
    the full path and offers **Open**, **Show in folder**, and **Cancel**; **Open** launches the
    full downloaded image once, **Show in folder** reveals it, and **Cancel** leaves it untouched.
    The focused preview shows a visible focus ring, and a completed non-image download, an image
    larger than 16 MiB, or an image beyond the preview decode limits still shows the **Open**
    button. A download whose stored name ends in `.exe`, `.sh`, `.bat`, and similar script or
    executable types is refused with an actionable message and is never launched. Restart the app
    and reopen the session: the preview appears from the on-disk cache without downloading the
    image again. The **Save As** button keeps its normal height beside the preview; saving to an
    existing file replaces it atomically, and cancelling the picker changes nothing. **Delete**
    asks for confirmation before removing the saved file and its cached thumbnail; the card then
    shows `Deleted` and no download actions, while **Cancel** or `Escape` keeps the file.

### Android end-to-end checklist

1. Install the signed APK on an arm64 device or emulator with API level 24 or newer:
   `adb install hermes-iroh-app-<version>-android-arm64.apk`.
2. Launch the app. Expected: it opens directly into the chat with the sidebar in its rail, a
   session list when expanded, and the composer visible; there is no window title or menu.
3. Open **Settings**, copy the client `NodeId`, and run `/iroh_allow <client_node_id>` on the
   server.
4. Connect once with an endpoint ticket and once with a bare server `NodeId`. Expected: the
   sidebar and settings status move from `Connecting…` to `Connected`.
5. Send a prompt and stop it mid-stream. Expected: the partial answer stays visible and is marked
   interrupted, and another prompt can be sent.
6. Background the app mid-response, then return. Expected: the partial answer is saved as
   interrupted while suspended, and the app reconnects automatically when a target is configured.
7. Create enough chats to overflow the session list. Rotate the device, open the on-screen
   keyboard, and expand and collapse the sidebar. Expected: only the Sessions area scrolls while
   the brand and connection-status/**Settings** footer stay anchored; the composer stays above
   the keyboard and system bars; and the drawer closes on selection or backdrop activation.
   Collapsing to the rail hides all session content while keeping the toggle, status, and
   **Settings** reachable.
8. Force-stop and relaunch. Expected: the same client `NodeId` and session history are restored.
9. Corrupt `client.key` and the history directory with `adb shell run-as
   com.number0.hermesirohapp`. Expected: the app stays open, shows a dismissible notice, and does
   not overwrite the key.
10. Verify the merged manifest with
    `aapt dump permissions hermes-iroh-app-<version>-android-arm64.apk`. Expected: only
    `android.permission.INTERNET`, with no storage, location, or foreground-service permission.
11. Open a conversation with several user messages and scroll back through it. Expected: the
    marker rail appears in the trailing gutter beside the transcript; tapping a marker jumps to
    that user message without leaving a tooltip or requiring a hover; the rail stays inside the
    chat and every marker remains tappable in a dense conversation; with system animations
    disabled the jump is immediate.

Automated checks cover the wire contract against a real in-process Iroh endpoint: exact prompt
bytes, start/delta/done ordering, server errors, early close with the allowlist hint, malformed
JSON, cancellation, and prompt-lock release. The legacy data fixture verifies that the Rust
stores read and rewrite files produced by an earlier desktop release without changing the
client NodeId, sessions, transcripts, statuses, or metadata.
