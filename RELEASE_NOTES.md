# Hermes Iroh App release notes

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
