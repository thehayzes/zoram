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

Desktop and Android can search the local network for `_esphomelib._tcp.local.`
announcements and fill in a satellite's address. Discovery is optional and
does not connect to a device; verify the result and enter its encryption key
before saving. Link-local-only IPv6 devices are not currently listed.

## Current limitations

This design is not yet a complete voice pipeline. Do not treat an API connection
as evidence that recording, recognition, routing, or speech playback works.
Subscribing replaces another voice-assistant client on the device, so the host
must not claim a satellite until the pipeline can process its audio. Models and
real Voice PE hardware are required for end-to-end verification.

The standalone pipeline now includes bounded 16 kHz PCM capture with VAD
endpointing, transcription, routing and synthesis stages. Its Home Assistant
router explicitly selects the built-in local agent and only falls back when HA
returns `no_intent_match`; other HA errors are not retried as actions. These
stages are tested with mock engines and a mock HA server. An isolated session
connects them to ESPHome audio and FLAC playback in fake-satellite tests.
When Home Assistant requests a follow-up, the host sends the conversation ID
and continuation flag in the ESPHome intent-end event. A new or cancelled turn
does not reuse a pending conversation. This behavior is tested with a simulated
satellite, not on physical hardware.

Wake-word detection must run on the satellite (for example, microWakeWord on a
Voice PE); server-side wake-word requests are rejected. The room label is not
sent to Home Assistant. For room-aware commands, optionally enter the Home
Assistant device ID of the corresponding registered device in each satellite's
settings and assign that device to an area in Home Assistant. Without a device
ID, specify the room in commands. In Home Assistant, open the device under
**Settings > Devices & services > Devices**; its device page URL ends with the ID.
Voice timers and unsolicited announcements are not yet supported by this host:
Home Assistant's built-in voice satellite connection and timer delivery cannot
simply be assumed to work while Zoram owns the voice-assistant subscription.

The feature-gated host supervisor runs a separate reconnecting session per
satellite and owns the shared clip server. Its engine factory recreates
per-stream VAD and router state on reconnect; callers must share resident
STT/TTS handles themselves. Fake-device tests cover reconnect, independent
failures, and shutdown. The default application build does not enable it.

An opt-in `voice_engine::tests::real_models_process_bundled_speech_and_generate_audio`
test runs Silero VAD, Whisper tiny.en, and Piper lessac-low on CPU using public
Sherpa model bundles and the bundled recording. Set `ZORAM_TEST_VOICE_MODELS`
to a directory containing `silero_vad.onnx` and the extracted
`sherpa-onnx-whisper-tiny.en` and `vits-piper-en_US-lessac-low` directories,
then run the test with the `voice` feature and `--ignored`. This verifies local
inference, not Voice PE hardware or the running application.
The current Sherpa bindings can terminate the process or return unchecked null
pointers when loading invalid models. File-existence checks do not make
arbitrary models safe, so production model loading remains disabled.

The `voice-onnx` feature provides CPU Silero VAD, Parakeet STT and English
Piper TTS using ONNX Runtime. When enabled in the core build, the agent starts
the host using configured runtime and model paths. The current release workflow
enables it and bundles the runtime on Windows, Linux, and Android; existing
releases do not. Models are downloaded separately. The ignored
`voice_onnx::tests::real_models_recognize_and_synthesize_speech` test requires
`ZORAM_ONNX_RUNTIME` to name an ONNX Runtime 1.24 or newer library and
`ZORAM_VOICE_TEST_DIR` to contain `silero_vad_v4.onnx`, a `parakeet` model
directory, `en_US-ljspeech-medium.onnx` and its JSON configuration, and
`jfk.wav`. The ignored `voice::session::tests::fake_satellite_processes_real_speech_models`
test uses the same fixtures to exercise simulated satellite audio and playback.
The ignored `agent::tests::real_voice_host_routes_satellite_audio_through_home_assistant`
test also exercises the agent host with real models and simulated services.
None of these tests verifies real hardware.
At startup the ONNX host pre-renders the configured acknowledgement phrases
and reuses their audio for identical spoken replies. When Home Assistant reports
a successful action with no speech and an empty failure list, the first phrase
is used as its acknowledgement. Edit the phrase list in desktop or Android voice
settings; an empty list disables it. Separate acknowledgements for spoken
replies and early-ack mode are not yet implemented.
Optionally, enable **Use a short acknowledgement instead of detailed successful
action replies** to use the cached first phrase for a successful Home Assistant
action even when it supplies speech. This discards the detailed success reply;
failures, partial failures, queries, and follow-up questions keep their spoken
responses. It does not acknowledge before the action completes.
In an opt-in build, set the ONNX Runtime library, Silero v4 model, Parakeet int8
model directory, and English Piper `.onnx` voice in voice settings. The Piper
voice must have its `.onnx.json` configuration beside it. External STT/TTS
commands are not used by this engine.
For example, enter `C:\voices\en_US-example.onnx` as the voice model path and
keep `en_US-example.onnx.json` in `C:\voices`. Only English Piper voices are
currently supported. Save voice settings to reload the host.
For Home Assistant routing, enter its URL and a long-lived access token created
in your Home Assistant user profile; keep the token private.
Alternatively, choose **Download default voice models** in desktop or Android
voice settings. This explicitly downloads about 730 MB from GitHub and Hugging
Face into the application's configuration directory, verifies each file's
size and SHA-256, and selects the models only after all files pass verification.
The download can be cancelled; verified files are reused when retried. The
ONNX Runtime library must still be provided separately unless included by the
build. The button is disabled in builds without `voice-onnx`.
Android's native build (`ZORAM_VOICE_ONNX=1`) packages the official ONNX
Runtime library for arm64 and x86_64, and uses it when no runtime path is
specified. The release workflow enables this option.
For local desktop packages, first build `atom-app` with
`--features atom-core/voice-onnx`. Windows can then run
`packaging\windows\voice-runtime.ps1` and compile the installer with
`/DVoiceRuntime=1`. Linux can run `bash packaging/linux/voice-runtime.sh`
and package with `cargo deb -p atom-app --variant voice --no-build`. These scripts
verify the official runtime archive before extracting it. The runtime defaults
to the bundled location when its setting is blank. The release workflow uses
these packaging options on Windows and Linux.
The experimental macOS packaging script also builds the Intel runtime from the
pinned ONNX Runtime source and combines it with the verified official Apple
Silicon library. Run the manually triggered **Experimental macOS voice
runtime** workflow to build and check both architectures before considering it
for release.
Use a compatible [ONNX Runtime](https://github.com/microsoft/onnxruntime/releases/tag/v1.24.2)
library for the target platform. Tested model sources are
[Silero v4](https://github.com/snakers4/silero-vad/tree/v4.0/files),
[Parakeet int8](https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx),
and [Piper LJSpeech medium](https://huggingface.co/rhasspy/piper-voices/tree/main/en/en_US/ljspeech/medium).
The Parakeet directory needs `encoder-model.int8.onnx`,
`decoder_joint-model.int8.onnx`, `nemo128.onnx`, and `vocab.txt`.
Parakeet's model card lists CC BY 4.0; check each model's license before
redistribution.
Build the desktop opt-in with `cargo build -p atom-app --features atom-core/voice-onnx`.
With the test fixtures configured above, run
`cargo test -p atom-core --features voice-onnx real_ -- --ignored --test-threads=1`.

An isolated voice LLM router can use a short prompt, a 128-token output cap,
per-satellite conversation history and a lexical shortlist of tool schemas. It
honors the same tool approval prompts as chat. Schemas for shortlisted tools
are loaded from a persistent index; the experimental ONNX host attaches the
router and shares the application's approval queue.

For media-player playback, the feature-gated clip server converts Piper's WAV
output to FLAC with the pure-Rust `flacenc` encoder and serves bounded,
short-lived clips at unguessable URLs. The opt-in live host sends the URL using
ESPHome TTS events. Clip
delivery is HTTP: use a trusted network, since anyone who obtains a URL before
it expires can fetch that audio. The default audio server binds all interfaces
so remote satellites can reach it; restrict access with your firewall or set
`http_bind` to a trusted LAN interface.

Home Assistant tokens and satellite encryption keys are kept outside `voice.toml`:
desktop uses the OS credential store, and Android encrypts app-private files with
a non-exportable Android Keystore key. Existing plaintext settings migrate when
loaded; old backups may still contain secrets and should be protected.
