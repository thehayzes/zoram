# Task: Add a native voice pipeline ("voice satellite host") to Zoram

Zoram is a self-hostable Rust agent (tray app, macOS/Windows/Ubuntu, low memory is a hard goal). Add a module that acts as the ESPHome API client for Home Assistant Voice PE devices, so Zoram owns wake -> STT -> routing -> TTS directly, without HA's Assist pipeline.

## Before coding
1. Read the current ESPHome `api.proto` and the ESPHome voice_assistant docs. Confirm the voice message flow, audio transport (API stream vs UDP), and the media player/announce flow for TTS playback. Do not rely on memory for message names or flags.
2. Check crates.io for an existing maintained Rust ESPHome native API client. Use it if good; otherwise write a minimal one.
3. Check current versions and Pascal-irrelevant CPU support of the crates below. Pin versions.
4. Write a short design doc in docs/voice.md with the plan, then build.

## Crates (prefer these; justify any change)
- Runtime/HTTP: tokio, axum (serves TTS audio files to devices)
- ESPHome protocol: prost + prost-build (generate from api.proto), `snow` for Noise_NNpsk0_25519_ChaChaPoly_SHA256 encrypted connections, plaintext fallback
- Discovery: mdns-sd (find `_esphomelib._tcp`), plus manual IPs in config
- VAD, STT, TTS: sherpa-rs (sherpa-onnx bindings): Silero VAD, Parakeet or Whisper small.en int8 for STT, Piper voices for TTS. Fall back to whisper-rs if sherpa is a problem.
- Audio utils: hound (WAV), rubato (resampling)
- Config/logging/errors: serde + toml, tracing, anyhow/thiserror
- No Python, no Docker dependency. Everything runs in-process.

## Architecture
- One async task per satellite (device) with its own state: room, connection, conversation id, status. Multiple devices must never collide.
- Pipeline stages connected by bounded tokio mpsc channels: ESPHome client -> audio buffer/VAD -> STT -> router -> TTS -> HTTP audio server -> device playback.
- Define traits for `Stt`, `Tts`, `Vad`, `Router` so local engines and cloud providers (Groq Whisper, etc.) are swappable via config.
- Load STT/TTS models once at startup and keep them resident. Use blocking threads (spawn_blocking) for inference so async tasks stay responsive.
- Auto-reconnect with exponential backoff when a device drops.

## Routing (token-minimizing)
1. Send the transcript to Home Assistant's `/api/conversation/process` first. If HA's local intent matcher handles it, speak HA's response (user has "Roger that" style overrides) and spend zero tokens.
2. If unmatched, send to the Zoram LLM agent with a very short voice system prompt, a response cap (1-2 spoken sentences), and only the MCP tools relevant to the request (lazy-load tool schemas).
3. Make the HA-first step optional in config.

## Instant acknowledgments
At startup, pre-render a configurable set of short clips ("Okay", "Roger that", "Done") with Piper, store them in memory/disk, and serve them over axum. Play one immediately on successful actions. Support an optional "ack early" mode for actions that rarely fail.

## Config (config.toml)
Per-satellite: name, host, port, noise_psk, room. Global: stt engine/model, tts voice, ack phrases, HA url/token, router mode, HTTP bind address. Hot reload is not required.

## Milestones (commit after each, each must run)
1. Connect to one Voice PE, log every message received.
2. On wake word, capture the utterance to a WAV file.
3. VAD endpointing + STT; print the transcript.
4. Play a canned "okay" clip back through the device via axum.
5. HA conversation routing + spoken reply from Piper.
6. LLM + MCP fallback routing.
7. Multi-device support, reconnects, tray status indicator.
8. Timers/announcements: implement basics or delegate to HA; document the choice.

## Constraints
- Idle memory target: under ~150 MB excluding loaded models; report actual numbers.
- Cross-platform: Ubuntu first, but no Linux-only code outside cfg gates.
- Unit-test protocol framing, Noise handshake, and VAD endpointing on recorded audio.
- Ask me before adding heavy dependencies or changing the architecture.

Start with milestone 1 and report what you find in api.proto before moving on.