# Native voice satellite host plan

## Current ESPHome protocol findings

ESPHome's native API uses a TCP socket and framed protobuf messages: a zero prefix,
varint payload length, varint message type, and protobuf payload. The current
`api.proto` includes `SubscribeVoiceAssistantRequest`, voice assistant
configuration messages, and voice assistant stream traffic. Current ESPHome
documentation should be rechecked when enabling encrypted Noise connections:
password authentication is retained only for compatibility documentation and is
not processed in current releases; encrypted API/Noise is the supported path.

## Milestone 1

This repository now has a minimal plaintext TCP ESPHome API client that sends
`HelloRequest` (message type 1), parses ESPHome frames, and logs every received
message type and payload length. Noise encryption, reconnect, and voice assistant
subscriptions are follow-on milestones.

## Architecture

One satellite task should own its connection and state. Audio and inference stages
should use bounded channels and traits for STT, TTS, VAD, and routing. Models
should remain resident, inference should run in blocking tasks, and reconnect
backoff should be per satellite.
