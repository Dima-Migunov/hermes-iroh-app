# Hermes Iroh App release notes

## 0.22.0 — prompt history and transcript fixes

- The composer recalls previously sent prompts from every session with `ArrowUp`/`ArrowDown`;
  editing the draft or moving past the newest returns to normal caret movement.
- The model catalog reuses features already negotiated on the live connection instead of opening
  a second hello stream, so opening the model picker while a response is generating no longer
  returns `too_many_streams`.
- Assistant progress lines are replaced by their interactive tool row instead of being shown
  twice.
- Generative UI charts place axis ticks beside the plot and point labels underneath it.

## 0.21.1 — stream budget fix

- Startup no longer requests the model catalog twice, and capability/control streams are
  serialized in the client. This keeps the app within the gateway's per-node stream limit, so a
  prompt sent while the catalog loads is not rejected with `too_many_streams`.

## 0.21.0 — agent session deletion

- Deleting a session now asks Hermes Agent to delete the matching conversation when the gateway
  advertises `session-delete`. A busy agent or a refused request keeps the session and shows an
  error; an offline gateway or older plugin deletes locally and warns that the Hermes Agent copy
  was not removed.

## 0.20.1 — history, transport, and download safety

- History reads are error-aware: unreadable index, transcript, or attachment-sidecar files are
  preserved and open the affected scope read-only instead of being overwritten with empty data.
  A later successful read resumes saving without manual repair.
- Index writes are serialized through one generation-checked writer, so a transcript flush can no
  longer revert a rename or resurrect a deleted session. History writes fsync their parent
  directory and files are private (`0600`, directories `0700`).
- `client.key` uses create-new/hard-link semantics and adopts an existing winner; an
  `instance.lock` stops a second instance before it can replace the key or race history.
- Attachment ids are stable from composition through restart, preview caches are bounded and
  cleared with their session/download, and attachment preview reads are limited to two.
- The serialized prompt line is checked against the 65,536-byte limit before persisting, non-delta
  frames have an independent per-turn budget, response overflow cancels the transport, prompt
  inactivity uses one persistent 660-second deadline, and capability/model probes have a 30-second
  overall deadline.
- Backoff resets only after a connection is stable for five seconds or completes a prompt.
- Downloads enforce the offered size against actual progress, isolate pause/resume attempts,
  produce collision-free names that fit `NAME_MAX`, make Save As atomic, time out stalled
  transfers, and require confirmation plus an executable/script check before Open.
- Renderer fixes: empty failed turns stay visible, multiple `prompt_user` calls answer
  independently and retry after a failed send, startup state respects newer events, composer
  additions are serialized and pasted files de-duplicated, the prompt queue is capped at eight,
  model switches survive the picker closing, and the palette returns to chat from Settings.

## 0.16.0 — protocol 3 and generative UI

**Breaking:** ALPN `iroh-channel/2` and hello protocol `3`. This release requires the
synchronized `hermes-iroh-channel` 2.0.0+ plugin. A 0.16 client cannot exchange prompts with a
1.x plugin, and a 2.x plugin cannot serve a 0.15 client. Roll back both sides together; stored
history stays readable because the new UI fields are additive.

- Same-turn `prompt_user`: answers are written as one correlated `ui_response` on the active
  stream and returned as the tool result instead of appending a new user prompt.
- Complete offline-safe generative vocabulary, including text, media, facts, controls, forms,
  layout, lists, tables, charts, citations, alerts, carousels, and icons. Remote images, map
  tiles, and citation fetches are blocked.
- `render_spec` validates JSON Patch specs with generative-frame, renders them lazily, and
  returns issue codes and paths for repair in the same turn.
- Native assistant-ui tool rendering inside the existing transcript, with ordinary tool
  progress rows, Markdown, attachments, copy actions, and compact/accessibility behavior kept.
- Additive history fields for UI result, interactions, and spec state; legacy transcripts are
  unchanged.
- Generated `ui_contract/` artifacts for the plugin are produced by `npm run ui:contract`.
