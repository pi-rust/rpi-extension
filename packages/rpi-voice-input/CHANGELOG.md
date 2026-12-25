# Changelog

## [0.1.0-voice.1] (voice-preview)(https://github.com/pi-rust/rpi-extension/compare/rpi-voice-input-v0.1.0...rpi-voice-input-v0.1.0-voice.1) - 2026-12-25

### Fixed

- Space push-to-talk threshold raised from 200ms to 300ms; once long-press triggers, all subsequent Space characters (including OS key-repeat) are prevented, and only the space/selection replaced by that single keydown is restored from the draft. Short presses (<=300ms) keep native space insertion.
- Recording timer refreshes every 0.1s instead of 0.5s; STT (transcribing) and Polish now also display 0.1s timers in the floating toast and button labels with a dedicated `polishing` phase.
- Mobile touch tap residue removed on mic, polish and settings buttons (`-webkit-tap-highlight-color`, hover media-query gating, blur on touch release, scoped `.rpi-touch-press` cleanup matching rpi-web #27/#468/#484/#595/#601).
- Recording duration cap removed (`MAX_RECORD_MS` removed; recording continues until release). Client fetch timeout removed; host STT/polish proxy timeout removed; axum default 2 MiB body limit lifted and size caps raised (256 MiB audio / 256 KiB polish text) for self-hosted long recordings.

## [0.1.0](https://github.com/pi-rust/rpi-extension/releases/tag/rpi-voice-input-v0.1.0) - 2026-12-25

- Initial stable Web voice dictation and prompt polish plugin.
