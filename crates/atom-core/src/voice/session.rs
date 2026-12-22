use std::{net::SocketAddr, time::Duration};

use anyhow::{bail, Context, Result};
use prost::Message;
use tokio::sync::mpsc;

use super::{
    connect_satellite, run_utterance, AudioInput, ClipStore, PipelineEvent, Router,
    SatelliteClient, Stt, Tts, Vad,
};

const SUBSCRIBE: u32 = 89;
const REQUEST: u32 = 90;
const RESPONSE: u32 = 91;
const EVENT: u32 = 92;
const AUDIO: u32 = 106;
const SUBSCRIBE_API_AUDIO: u32 = 1 << 2;
const MAX_PACKET: usize = 64 * 1024;
const SESSION_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Message)]
struct Subscribe {
    #[prost(bool, tag = "1")]
    subscribe: bool,
    #[prost(uint32, tag = "2")]
    flags: u32,
}

#[derive(Message)]
struct Request {
    #[prost(bool, tag = "1")]
    start: bool,
    #[prost(string, tag = "2")]
    conversation_id: String,
    #[prost(uint32, tag = "3")]
    flags: u32,
}

#[derive(Message)]
struct Response {
    #[prost(uint32, tag = "1")]
    port: u32,
    #[prost(bool, tag = "2")]
    error: bool,
}

#[derive(Message)]
struct Audio {
    #[prost(bytes, tag = "1")]
    data: Vec<u8>,
    #[prost(bool, tag = "2")]
    end: bool,
}

#[derive(Message)]
struct EventData {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(string, tag = "2")]
    value: String,
}

#[derive(Message)]
struct Event {
    #[prost(int32, tag = "1")]
    event_type: i32,
    #[prost(message, repeated, tag = "2")]
    data: Vec<EventData>,
}

async fn event(client: &mut SatelliteClient, event_type: i32, data: &[(&str, &str)]) -> Result<()> {
    let message = Event {
        event_type,
        data: data
            .iter()
            .map(|(name, value)| EventData {
                name: (*name).into(),
                value: (*value).into(),
            })
            .collect(),
    };
    client.send(EVENT, &message.encode_to_vec()).await
}

async fn error_event(client: &mut SatelliteClient, code: &str, message: &str) -> Result<()> {
    event(client, 0, &[("code", code), ("message", message)]).await?;
    event(client, 2, &[]).await
}

/// Run a connected ESPHome API voice session using supplied, ready-to-use engines.
///
/// The caller must run the clip server for the lifetime of this future. The
/// production host deliberately does not call this until its engines are ready.
/// Only API-transport, primary-channel 16 kHz mono PCM and media-player URL
/// playback are supported. Each utterance is bounded to 90 seconds; a full
/// audio queue fails the utterance rather than blocking protocol keepalives.
/// The caller owns reconnection and must provide a VAD suitable for the stream.
pub async fn run_satellite_session(
    satellite: &crate::voice_config::SatelliteConfig,
    clip_server: SocketAddr,
    clips: &ClipStore,
    vad: &mut impl Vad,
    stt: &mut impl Stt,
    router: &mut impl Router,
    tts: &mut impl Tts,
) -> Result<()> {
    run_session(satellite, clip_server, clips, vad, stt, router, tts, || {}).await
}

pub(super) async fn run_session(
    satellite: &crate::voice_config::SatelliteConfig,
    clip_server: SocketAddr,
    clips: &ClipStore,
    vad: &mut impl Vad,
    stt: &mut impl Stt,
    router: &mut impl Router,
    tts: &mut impl Tts,
    connected: impl FnOnce(),
) -> Result<()> {
    let mut client = connect_satellite(satellite).await?;
    // Validate the interface before claiming the satellite's voice assistant.
    let _ = clips.url(clip_server, client.stream.local_addr()?, uuid::Uuid::nil())?;
    client
        .send(
            SUBSCRIBE,
            &Subscribe {
                subscribe: true,
                flags: SUBSCRIBE_API_AUDIO,
            }
            .encode_to_vec(),
        )
        .await?;
    connected();
    loop {
        let (kind, payload) = client.receive().await?;
        match kind {
            7 => client.send(8, &[]).await?,
            5 => {
                client.send(6, &[]).await?;
                return Ok(());
            }
            90 => {
                let request =
                    Request::decode(payload.as_slice()).context("decode voice request")?;
                if !request.start {
                    continue;
                }
                // Server-side wake word detection is not implemented.
                if request.flags & 2 != 0 || request.conversation_id.len() > 1024 {
                    client
                        .send(
                            RESPONSE,
                            &Response {
                                port: 0,
                                error: true,
                            }
                            .encode_to_vec(),
                        )
                        .await?;
                    continue;
                }
                router.start_turn(&request.conversation_id);
                client
                    .send(
                        RESPONSE,
                        &Response {
                            port: 0,
                            error: false,
                        }
                        .encode_to_vec(),
                    )
                    .await?;
                event(&mut client, 1, &[]).await?;
                event(&mut client, 3, &[]).await?;
                let result = tokio::time::timeout(
                    SESSION_TIMEOUT,
                    utterance(&mut client, clip_server, clips, vad, stt, router, tts),
                )
                .await;
                match result {
                    Ok(Ok(UtteranceOutcome::Complete)) => {}
                    Ok(Ok(UtteranceOutcome::Cancelled)) => router.clear_conversation(),
                    Ok(Ok(UtteranceOutcome::Disconnected)) => return Ok(()),
                    Ok(Err(error)) => {
                        router.clear_conversation();
                        tracing::warn!(%error, "voice utterance failed");
                        error_event(&mut client, "pipeline-error", "Voice processing failed")
                            .await?;
                    }
                    Err(_) => bail!("voice processing timed out"),
                }
            }
            _ => {}
        }
    }
}

enum UtteranceOutcome {
    Complete,
    Cancelled,
    Disconnected,
}

// Dropping this future cancels its bounded channels; SatelliteClient retains partial frames.
async fn utterance(
    client: &mut SatelliteClient,
    clip_server: SocketAddr,
    clips: &ClipStore,
    vad: &mut impl Vad,
    stt: &mut impl Stt,
    router: &mut impl Router,
    tts: &mut impl Tts,
) -> Result<UtteranceOutcome> {
    let (input_tx, input_rx) = mpsc::channel(16);
    let (event_tx, mut event_rx) = mpsc::channel(4);
    let pipeline = run_utterance(input_rx, event_tx, vad, stt, router, tts);
    tokio::pin!(pipeline);
    let mut pipeline_result = None;
    let mut capture_ended = false;
    let mut input_ended = false;
    let mut no_speech = false;
    loop {
        tokio::select! {
            biased;
            next = event_rx.recv() => {
                match next {
                    Some(PipelineEvent::CaptureEnded) => {
                        capture_ended = true;
                        event(client, 12, &[]).await?;
                    }
                    Some(PipelineEvent::Transcript(text)) => {
                        event(client, 4, &[("text", &text)]).await?;
                        event(client, 5, &[]).await?;
                    }
                    Some(PipelineEvent::Response { text, conversation_id }) => {
                        if let Some(id) = conversation_id.as_deref() {
                            event(client, 6, &[("conversation_id", id), ("continue_conversation", "1")]).await?;
                        } else {
                            event(client, 6, &[("conversation_id", ""), ("continue_conversation", "0")]).await?;
                        }
                        event(client, 7, &[("text", &text)]).await?;
                    }
                    Some(PipelineEvent::Audio(wav)) => {
                        let insertion = clips.insert_wav(wav);
                        tokio::pin!(insertion);
                        let id = loop {
                            tokio::select! {
                                result = &mut insertion => break result?,
                                frame = client.receive() => {
                                    let (kind, payload) = frame?;
                                    match kind {
                                        7 => client.send(8, &[]).await?,
                                        5 => { client.send(6, &[]).await?; return Ok(UtteranceOutcome::Disconnected); }
                                        REQUEST => {
                                            let request = Request::decode(payload.as_slice())
                                                .context("decode voice request")?;
                                            if request.start { bail!("overlapping voice requests"); }
                                            event(client, 2, &[]).await?;
                                            return Ok(UtteranceOutcome::Cancelled);
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        };
                        let url = clips.url(clip_server, client.stream.local_addr()?, id)?;
                        event(client, 8, &[("url", &url)]).await?;
                        event(client, 2, &[]).await?;
                    }
                    Some(PipelineEvent::NoSpeech) => {
                        capture_ended = true;
                        no_speech = true;
                        error_event(client, "stt-no-text-recognized", "No speech detected").await?;
                    }
                    None => {
                        match pipeline_result {
                            Some(result) => result?,
                            None => (&mut pipeline).await?,
                        }
                        return Ok(if no_speech { UtteranceOutcome::Cancelled } else { UtteranceOutcome::Complete });
                    }
                }
            }
            result = &mut pipeline, if pipeline_result.is_none() => {
                pipeline_result = Some(result);
            }
            frame = client.receive() => {
                let (kind, payload) = frame?;
                match kind {
                    7 => client.send(8, &[]).await?,
                    5 => { client.send(6, &[]).await?; return Ok(UtteranceOutcome::Disconnected); }
                    REQUEST => {
                        let request = Request::decode(payload.as_slice()).context("decode voice request")?;
                        if request.start {
                            bail!("overlapping voice requests");
                        }
                        event(client, 2, &[]).await?;
                        return Ok(UtteranceOutcome::Cancelled);
                    }
                    AUDIO if !capture_ended && !input_ended => {
                        let audio = Audio::decode(payload.as_slice()).context("decode voice audio")?;
                        if audio.data.len() > MAX_PACKET { bail!("voice audio packet is too large"); }
                        if !audio.data.is_empty() {
                            input_tx.try_send(AudioInput::Pcm(audio.data)).context("voice audio queue full")?;
                        }
                        if audio.end {
                            input_tx.try_send(AudioInput::End).context("voice audio queue full")?;
                            input_ended = true;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::{encode_frame, read_frame, wav_bytes, HELLO_REQUEST};
    use tokio::{io::AsyncWriteExt, net::TcpStream};

    struct SpeechVad;
    struct MockStt;
    struct MockRouter;
    struct MockTts;
    struct FailingStt;

    #[async_trait::async_trait]
    impl Vad for SpeechVad {
        async fn is_speech(&mut self, samples: &[i16]) -> Result<bool> {
            Ok(samples.iter().any(|sample| *sample != 0))
        }
    }
    #[async_trait::async_trait]
    impl Stt for MockStt {
        async fn transcribe(&mut self, wav: &[u8]) -> Result<String> {
            let reader = hound::WavReader::new(std::io::Cursor::new(wav))?;
            assert_eq!(reader.spec().sample_rate, 16_000);
            assert!(matches!(reader.duration(), 512 | 11776));
            Ok("turn on light".into())
        }
    }
    #[async_trait::async_trait]
    impl Stt for FailingStt {
        async fn transcribe(&mut self, _: &[u8]) -> Result<String> {
            bail!("injected failure")
        }
    }
    #[async_trait::async_trait]
    impl Router for MockRouter {
        async fn route(&mut self, transcript: &str) -> Result<String> {
            assert_eq!(transcript, "turn on light");
            Ok("Done".into())
        }

        fn conversation_id(&self) -> Option<&str> {
            Some("conversation-one")
        }
    }
    #[async_trait::async_trait]
    impl Tts for MockTts {
        async fn synthesize(&mut self, text: &str) -> Result<Vec<u8>> {
            assert_eq!(text, "Done");
            tokio::time::sleep(Duration::from_millis(100)).await;
            wav_bytes(16_000, &samples())
        }
    }

    fn samples() -> Vec<i16> {
        (0..4096).map(|i| (i * 13 - 26000) as i16).collect()
    }
    async fn send(stream: &mut TcpStream, kind: u32, message: impl Message) {
        stream
            .write_all(&encode_frame(kind, &message.encode_to_vec()))
            .await
            .unwrap();
    }
    async fn receive(stream: &mut TcpStream, kind: u32) -> Vec<u8> {
        let (actual, payload) = tokio::time::timeout(Duration::from_secs(10), read_frame(stream))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(actual, kind);
        payload
    }
    async fn expect_event(stream: &mut TcpStream, kind: i32) -> Event {
        let event = Event::decode(receive(stream, EVENT).await.as_slice()).unwrap();
        assert_eq!(event.event_type, kind);
        event
    }
    async fn start(stream: &mut TcpStream) {
        send(
            stream,
            REQUEST,
            Request {
                start: true,
                conversation_id: String::new(),
                flags: 1,
            },
        )
        .await;
        let response = Response::decode(receive(stream, RESPONSE).await.as_slice()).unwrap();
        assert!(!response.error);
        assert_eq!(response.port, 0);
        expect_event(stream, 1).await;
        expect_event(stream, 3).await;
    }

    #[cfg(feature = "voice-onnx")]
    #[tokio::test]
    #[ignore = "requires ONNX Runtime and real speech model fixtures"]
    async fn fake_satellite_processes_real_speech_models() -> Result<()> {
        use crate::voice_onnx::{initialize_runtime, OnnxStt, OnnxTts, OnnxVad};
        use std::{io::Cursor, path::PathBuf};

        struct Reply;
        #[async_trait::async_trait]
        impl Router for Reply {
            async fn route(&mut self, transcript: &str) -> Result<String> {
                assert!(transcript.to_lowercase().contains("fellow americans"), "{transcript}");
                Ok("Hello, world.".into())
            }
        }

        let root = PathBuf::from(std::env::var("ZORAM_VOICE_TEST_DIR")?);
        initialize_runtime(&PathBuf::from(std::env::var("ZORAM_ONNX_RUNTIME")?))?;
        let mut vad = OnnxVad::load(root.join("silero_vad_v4.onnx")).await?;
        let mut stt = OnnxStt::load(root.join("parakeet")).await?;
        let mut tts = OnnxTts::load(root.join("en_US-ljspeech-medium.onnx")).await?;
        let reader = hound::WavReader::open(root.join("jfk.wav"))?;
        assert_eq!(reader.spec().sample_rate, 16_000);
        let samples = reader.into_samples::<i16>().collect::<std::result::Result<Vec<_>, _>>()?;
        let clip_server = super::super::ClipServer::bind("127.0.0.1:0").await?;
        let address = clip_server.local_addr()?;
        let clips = clip_server.store();
        let clip_task = tokio::spawn(clip_server.serve());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let fake = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            receive(&mut stream, HELLO_REQUEST).await;
            stream.write_all(&encode_frame(2, &[8, 1, 16, 10])).await.unwrap();
            receive(&mut stream, SUBSCRIBE).await;
            start(&mut stream).await;
            for chunk in samples.chunks(512) {
                let data = chunk.iter().flat_map(|sample| sample.to_le_bytes()).collect();
                send(&mut stream, AUDIO, Audio { data, end: false }).await;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            send(&mut stream, AUDIO, Audio { data: vec![0; 1024], end: true }).await;
            let url = loop {
                let event = Event::decode(receive(&mut stream, EVENT).await.as_slice()).unwrap();
                assert_ne!(event.event_type, 0, "voice pipeline reported an error");
                if event.event_type == 8 {
                    break event.data.into_iter().find(|item| item.name == "url").unwrap().value;
                }
            };
            let data = reqwest::get(url).await.unwrap().bytes().await.unwrap();
            let mut flac = claxon::FlacReader::new(Cursor::new(data)).unwrap();
            assert!(flac.samples().any(|sample| sample.unwrap() != 0));
            expect_event(&mut stream, 2).await;
            stream.write_all(&encode_frame(5, &[])).await.unwrap();
            receive(&mut stream, 6).await;
        });
        let satellite = crate::voice_config::SatelliteConfig {
            name: "test".into(), host: "127.0.0.1".into(), port,
            noise_psk: None, room: String::new(), ha_device_id: String::new(),
        };
        let result = tokio::time::timeout(
            Duration::from_secs(60),
            run_satellite_session(&satellite, address, &clips, &mut vad, &mut stt, &mut Reply, &mut tts),
        ).await.context("real-model satellite session timed out")?;
        fake.await?;
        clip_task.abort();
        let _ = clip_task.await;
        result
    }

    #[tokio::test]
    async fn fake_satellite_processes_audio_and_fetches_flac() {
        let clip_server = super::super::ClipServer::bind("127.0.0.1:0").await.unwrap();
        let address = clip_server.local_addr().unwrap();
        let clips = clip_server.store();
        let clip_task = tokio::spawn(clip_server.serve());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let fake = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            receive(&mut stream, HELLO_REQUEST).await;
            stream
                .write_all(&encode_frame(2, &[8, 1, 16, 10]))
                .await
                .unwrap();
            let subscribe =
                Subscribe::decode(receive(&mut stream, SUBSCRIBE).await.as_slice()).unwrap();
            assert!(subscribe.subscribe);
            assert_eq!(subscribe.flags, SUBSCRIBE_API_AUDIO);
            stream.write_all(&encode_frame(7, &[])).await.unwrap();
            receive(&mut stream, 8).await;

            send(
                &mut stream,
                REQUEST,
                Request {
                    start: true,
                    conversation_id: String::new(),
                    flags: 2,
                },
            )
            .await;
            assert!(
                Response::decode(receive(&mut stream, RESPONSE).await.as_slice())
                    .unwrap()
                    .error
            );
            start(&mut stream).await;
            send(
                &mut stream,
                AUDIO,
                Audio {
                    data: vec![1; 1024],
                    end: false,
                },
            )
            .await;
            let frame = encode_frame(
                AUDIO,
                &Audio {
                    data: vec![0; 22 * 512 * 2],
                    end: false,
                }
                .encode_to_vec(),
            );
            stream.write_all(&frame[..2]).await.unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
            let mut rest = frame[2..].to_vec();
            rest.extend(encode_frame(7, &[]));
            stream.write_all(&rest).await.unwrap();

            let mut kinds = Vec::new();
            let mut url = String::new();
            let mut saw_ping = false;
            let mut ended = false;
            loop {
                let (kind, payload) =
                    tokio::time::timeout(Duration::from_secs(10), read_frame(&mut stream))
                        .await
                        .unwrap()
                        .unwrap();
                if kind == 8 {
                    saw_ping = true;
                    if ended {
                        break;
                    }
                    continue;
                }
                assert_eq!(kind, EVENT);
                let event = Event::decode(payload.as_slice()).unwrap();
                kinds.push(event.event_type);
                if event.event_type == 4 {
                    assert_eq!(event.data[0].value, "turn on light");
                }
                if event.event_type == 6 {
                    assert!(event.data.iter().any(|item| item.name == "conversation_id" && item.value == "conversation-one"));
                    assert!(event.data.iter().any(|item| item.name == "continue_conversation" && item.value == "1"));
                }
                if event.event_type == 8 {
                    url = event
                        .data
                        .iter()
                        .find(|item| item.name == "url")
                        .unwrap()
                        .value
                        .clone();
                }
                if event.event_type == 2 {
                    ended = true;
                    if saw_ping {
                        break;
                    }
                }
            }
            assert_eq!(kinds, [12, 4, 5, 6, 7, 8, 2]);
            let response = reqwest::get(url).await.unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers()["content-type"], "audio/flac");
            let data = response.bytes().await.unwrap();
            let mut flac = claxon::FlacReader::new(std::io::Cursor::new(data)).unwrap();
            assert_eq!(flac.streaminfo().sample_rate, 16_000);
            assert_eq!(
                flac.samples()
                    .map(|sample| sample.unwrap() as i16)
                    .collect::<Vec<_>>(),
                samples()
            );

            start(&mut stream).await;
            send(
                &mut stream,
                REQUEST,
                Request {
                    start: false,
                    conversation_id: String::new(),
                    flags: 0,
                },
            )
            .await;
            expect_event(&mut stream, 2).await;

            start(&mut stream).await;
            send(
                &mut stream,
                AUDIO,
                Audio {
                    data: vec![1; 1024],
                    end: true,
                },
            )
            .await;
            expect_event(&mut stream, 12).await;
            send(
                &mut stream,
                REQUEST,
                Request {
                    start: false,
                    conversation_id: String::new(),
                    flags: 0,
                },
            )
            .await;
            loop {
                let event = Event::decode(receive(&mut stream, EVENT).await.as_slice()).unwrap();
                if event.event_type == 2 {
                    break;
                }
                assert_ne!(event.event_type, 8, "cancelled request played audio");
            }

            start(&mut stream).await;
            send(
                &mut stream,
                AUDIO,
                Audio {
                    data: vec![],
                    end: true,
                },
            )
            .await;
            expect_event(&mut stream, 0).await;
            expect_event(&mut stream, 2).await;
            stream.write_all(&encode_frame(5, &[])).await.unwrap();
            receive(&mut stream, 6).await;
        });
        let satellite = crate::voice_config::SatelliteConfig {
            name: "test".into(),
            host: "127.0.0.1".into(),
            port,
            noise_psk: None,
            room: String::new(),
            ha_device_id: String::new(),
        };
        let result = tokio::time::timeout(
            Duration::from_secs(30),
            run_satellite_session(
                &satellite,
                address,
                &clips,
                &mut SpeechVad,
                &mut MockStt,
                &mut MockRouter,
                &mut MockTts,
            ),
        )
        .await
        .unwrap();
        result.unwrap();
        fake.await.unwrap();
        clip_task.abort();
        let _ = clip_task.await;
    }

    #[tokio::test]
    async fn pipeline_error_is_reported_and_next_request_can_start() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let fake = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            receive(&mut stream, HELLO_REQUEST).await;
            stream.write_all(&encode_frame(2, &[8, 1])).await.unwrap();
            receive(&mut stream, SUBSCRIBE).await;
            start(&mut stream).await;
            send(
                &mut stream,
                AUDIO,
                Audio {
                    data: vec![1; 1024],
                    end: true,
                },
            )
            .await;
            expect_event(&mut stream, 12).await;
            let error = expect_event(&mut stream, 0).await;
            assert!(error
                .data
                .iter()
                .any(|entry| entry.name == "code" && entry.value == "pipeline-error"));
            expect_event(&mut stream, 2).await;
            start(&mut stream).await;
            send(
                &mut stream,
                REQUEST,
                Request {
                    start: false,
                    conversation_id: String::new(),
                    flags: 0,
                },
            )
            .await;
            expect_event(&mut stream, 2).await;
            stream.write_all(&encode_frame(5, &[])).await.unwrap();
            receive(&mut stream, 6).await;
        });
        let satellite = crate::voice_config::SatelliteConfig {
            name: "test".into(),
            host: "127.0.0.1".into(),
            port,
            noise_psk: None,
            room: String::new(),
            ha_device_id: String::new(),
        };
        tokio::time::timeout(
            Duration::from_secs(10),
            run_satellite_session(
                &satellite,
                "127.0.0.1:8765".parse().unwrap(),
                &ClipStore::default(),
                &mut SpeechVad,
                &mut FailingStt,
                &mut MockRouter,
                &mut MockTts,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        fake.await.unwrap();
    }
}
