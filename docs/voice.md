# Voice satellite host

## Protocol and design

ESPHome's [native API protobuf](https://github.com/esphome/esphome/blob/dev/esphome/components/api/api.proto)
defines `SubscribeVoiceAssistantRequest` (89), `VoiceAssistantRequest` (90),
`VoiceAssistantResponse` (91), `VoiceAssistantEventResponse` (92) and
bidirectional `VoiceAssistantAudio` (106). Audio may use API messages or UDP;
the reference client advertises API audio with bit 2 and responds with port zero
for API transport. Events report pipeline stages, and TTS playback can use a
media-player URL or audio streamed to a speaker. Voice PE stock firmware needs
an API encryption key; its media player supports FLAC and MP3 rather than WAV.

`esphome-client` 0.2.1 and `esphome-native-api` 3.1.0 were evaluated. The
former does not reliably handle fragmented Noise frames, while the latter's
connection implementation acts as the device side. The current minimal client
uses `snow` for Noise and reads framed messages with bounded, exact reads.

The intended pipeline owns an independent connection and conversation per
satellite. In-process, resident VAD/STT/TTS engines run off the async executor;
bounded buffers connect audio capture to inference and routing. Home Assistant
conversation matching is attempted before an LLM fallback when enabled.
Synthesized audio is served at an address reachable by the device. Satellite
tasks reconnect independently with backoff.

## Current limitations

This design is not yet a complete voice pipeline. Do not treat an API connection
as evidence that recording, recognition, routing, or speech playback works.
Subscribing replaces another voice-assistant client on the device, so the host
must not claim a satellite until the pipeline can process its audio. Models and
real Voice PE hardware are required for end-to-end verification.

Voice settings, including the Home Assistant token and satellite encryption
keys, are stored in `voice.toml`, not the OS credential store. On Unix the file
is restricted to the current user; on Android it is in app-private storage.
Protect backups and access to this file.
