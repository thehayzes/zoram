use anyhow::{bail, Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

mod capture;
#[cfg(feature = "voice-pipeline")]
mod clips;
#[cfg(feature = "voice-pipeline")]
mod host;
#[cfg(feature = "voice-pipeline")]
mod pipeline;
#[cfg(feature = "voice-pipeline")]
mod session;
mod router;
pub use capture::{CaptureResult, UtteranceCapture};
#[cfg(feature = "voice-pipeline")]
pub use clips::{ClipServer, ClipStore};
#[cfg(feature = "voice-pipeline")]
pub use host::{run_with_engines, VoiceStages};
#[cfg(feature = "voice-pipeline")]
pub use pipeline::{run_utterance, AudioInput, CachedTts, PipelineEvent};
#[cfg(feature = "voice-pipeline")]
pub use session::run_satellite_session;
pub use router::HomeAssistantRouter;

pub const HELLO_REQUEST: u32 = 1;

pub const fn processing_available() -> bool {
    cfg!(feature = "voice-onnx")
}

#[cfg(feature = "voice-pipeline")]
use {
    axum as _,
    hound as _,
    rubato as _,
};

#[async_trait::async_trait]
pub trait Vad: Send + Sync {
    async fn reset(&mut self) -> Result<()> {
        Ok(())
    }

    async fn is_speech(&mut self, samples: &[i16]) -> Result<bool>;
}

#[async_trait::async_trait]
pub trait Stt: Send + Sync {
    async fn transcribe(&mut self, wav: &[u8]) -> Result<String>;
}

#[async_trait::async_trait]
pub trait Tts: Send + Sync {
    async fn synthesize(&mut self, text: &str) -> Result<Vec<u8>>;
}

#[async_trait::async_trait]
pub trait Router: Send + Sync {
    async fn route(&mut self, transcript: &str) -> Result<String>;

    fn start_turn(&mut self, _conversation_id: &str) {}

    fn clear_conversation(&mut self) {}

    fn conversation_id(&self) -> Option<&str> {
        None
    }
}

#[cfg(feature = "voice-pipeline")]
pub fn wav_bytes(sample_rate: u32, samples: &[i16]) -> Result<Vec<u8>> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut writer = hound::WavWriter::new(&mut cursor, hound::WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        }).context("create voice WAV writer")?;
        for sample in samples {
            writer.write_sample(*sample).context("write voice WAV sample")?;
        }
        writer.finalize().context("finalize voice WAV")?;
    }
    Ok(cursor.into_inner())
}

#[cfg(feature = "voice-pipeline")]
pub async fn serve_tts(bind: &str) -> Result<()> {
    use axum::{routing::get, Router};

    let app = Router::new().route("/health", get(|| async { "ok" }));
    let listener = tokio::net::TcpListener::bind(bind).await.context("bind voice TTS server")?;
    axum::serve(listener, app).await.context("serve voice TTS HTTP")
}

fn encode_varint(mut value: u64, output: &mut Vec<u8>) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        output.push(byte);
        if value == 0 {
            break;
        }
    }
}

fn decode_varint(input: &[u8]) -> Result<(u64, usize)> {
    let mut value = 0u64;
    for (index, &byte) in input.iter().take(10).enumerate() {
        if index == 9 && byte > 1 {
            bail!("ESPHome varint is too large");
        }
        value |= u64::from(byte & 0x7f) << (index * 7);
        if byte & 0x80 == 0 {
            return Ok((value, index + 1));
        }
    }
    bail!("unfinished ESPHome varint");
}

pub fn encode_frame(message_type: u32, payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![0];
    encode_varint(payload.len() as u64, &mut frame);
    encode_varint(message_type as u64, &mut frame);
    frame.extend_from_slice(payload);
    frame
}

fn hello_payload(client_info: &str) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.push(0x0a);
    encode_varint(client_info.len() as u64, &mut payload);
    payload.extend_from_slice(client_info.as_bytes());
    payload.extend_from_slice(&[0x10, 0x01, 0x18, 0x0a]);
    payload
}

pub fn hello_request(client_info: &str) -> Vec<u8> {
    encode_frame(HELLO_REQUEST, &hello_payload(client_info))
}

pub fn split_command_line(command_line: &str) -> Result<Vec<String>> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for character in command_line.chars() {
        if character == '"' {
            quoted = !quoted;
        } else if character.is_whitespace() && !quoted {
            if !current.is_empty() {
                parts.push(std::mem::take(&mut current));
            }
        } else {
            current.push(character);
        }
    }
    if quoted {
        bail!("unterminated quote in voice command");
    }
    if !current.is_empty() {
        parts.push(current);
    }
    if parts.is_empty() {
        bail!("voice command is empty");
    }
    Ok(parts)
}

pub fn run_external_stt(command_line: &str, wav_path: &std::path::Path) -> Result<String> {
    let mut parts = split_command_line(command_line)?;
    let executable = parts.remove(0);
    let wav = wav_path.to_string_lossy();
    let mut has_wav = false;
    for argument in &mut parts {
        if argument.contains("%WAV%") {
            *argument = argument.replace("%WAV%", &wav);
            has_wav = true;
        }
    }
    if !has_wav {
        parts.push(wav.into_owned());
    }
    let output = std::process::Command::new(executable).args(parts).output()
        .context("run external STT command")?;
    if !output.status.success() {
        bail!("external STT failed: {}", String::from_utf8_lossy(&output.stderr));
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

pub fn run_external_tts(command_line: &str, text: &str, wav_path: &std::path::Path) -> Result<()> {
    let mut parts = split_command_line(command_line)?;
    let executable = parts.remove(0);
    let wav = wav_path.to_string_lossy();
    let mut has_text = false;
    let mut has_wav = false;
    for argument in &mut parts {
        if argument.contains("%TEXT%") {
            *argument = argument.replace("%TEXT%", text);
            has_text = true;
        }
        if argument.contains("%WAV%") {
            *argument = argument.replace("%WAV%", &wav);
            has_wav = true;
        }
    }
    if !has_text {
        parts.push(text.to_owned());
    }
    if !has_wav {
        parts.push(wav.into_owned());
    }
    let output = std::process::Command::new(executable).args(parts).output()
        .context("run external TTS command")?;
    if !output.status.success() {
        bail!("external TTS failed: {}", String::from_utf8_lossy(&output.stderr));
    }
    if !wav_path.exists() {
        bail!("external TTS did not write {}", wav_path.display());
    }
    Ok(())
}

pub async fn read_frame(stream: &mut TcpStream) -> Result<(u32, Vec<u8>)> {
    const MAX_FRAME_SIZE: u64 = 1024 * 1024;
    let prefix = stream.read_u8().await.context("read ESPHome prefix")?;
    if prefix != 0 {
        bail!("invalid ESPHome prefix {prefix}");
    }
    let mut varint = [0u8; 10];
    let mut length_bytes = 0;
    for byte in &mut varint {
        *byte = stream.read_u8().await.context("read ESPHome varint")?;
        length_bytes += 1;
        if *byte & 0x80 == 0 {
            break;
        }
    }
    let (payload_len, _) = decode_varint(&varint[..length_bytes])?;
    let mut type_bytes = [0u8; 10];
    let mut type_length = 0;
    for byte in &mut type_bytes {
        *byte = stream.read_u8().await.context("read ESPHome message type")?;
        type_length += 1;
        if *byte & 0x80 == 0 {
            break;
        }
    }
    let (message_type, _) = decode_varint(&type_bytes[..type_length])?;
    if payload_len > MAX_FRAME_SIZE {
        bail!("ESPHome frame exceeds the maximum size");
    }
    let message_type = u32::try_from(message_type).context("ESPHome message type is too large")?;
    let mut payload = vec![0u8; payload_len as usize];
    stream.read_exact(&mut payload).await.context("read ESPHome payload")?;
    Ok((message_type, payload))
}

pub async fn connect_and_log(host: &str, port: u16) -> Result<()> {
    let mut stream = TcpStream::connect((host, port)).await.context("connect to ESPHome API")?;
    stream.write_all(&hello_request("Zoram")).await.context("send ESPHome HelloRequest")?;
    loop {
        let (message_type, payload) = read_frame(&mut stream).await?;
        tracing::info!(message_type, payload_len = payload.len(), "ESPHome API message");
    }
}

#[derive(prost::Message)]
struct HelloResponse {
    #[prost(uint32, tag = "1")]
    api_version_major: u32,
}

enum SatelliteTransport {
    Plain,
    Encrypted(snow::TransportState),
}

struct SatelliteClient {
    stream: TcpStream,
    transport: SatelliteTransport,
    incoming: Vec<u8>,
}

async fn read_noise_frame(stream: &mut TcpStream) -> Result<Vec<u8>> {
    if stream.read_u8().await.context("read ESPHome Noise marker")? != 1 {
        bail!("invalid ESPHome Noise frame marker");
    }
    let length = usize::from(stream.read_u16().await.context("read ESPHome Noise frame length")?);
    let mut payload = vec![0; length];
    stream.read_exact(&mut payload).await.context("read ESPHome Noise frame")?;
    Ok(payload)
}

async fn write_noise_frame(stream: &mut TcpStream, payload: &[u8]) -> Result<()> {
    let length = u16::try_from(payload.len()).context("ESPHome Noise frame is too large")?;
    stream.write_u8(1).await.context("write ESPHome Noise marker")?;
    stream.write_u16(length).await.context("write ESPHome Noise frame length")?;
    stream.write_all(payload).await.context("write ESPHome Noise frame")?;
    Ok(())
}

impl SatelliteClient {
    async fn send(&mut self, message_type: u32, payload: &[u8]) -> Result<()> {
        match &mut self.transport {
            SatelliteTransport::Plain => self.stream.write_all(&encode_frame(message_type, payload))
                .await.context("write ESPHome frame"),
            SatelliteTransport::Encrypted(noise) => {
                let message_type = u16::try_from(message_type).context("ESPHome message type is too large")?;
                let payload_len = u16::try_from(payload.len()).context("ESPHome payload is too large")?;
                let mut plaintext = Vec::with_capacity(payload.len() + 4);
                plaintext.extend_from_slice(&message_type.to_be_bytes());
                plaintext.extend_from_slice(&payload_len.to_be_bytes());
                plaintext.extend_from_slice(payload);
                let mut encrypted = vec![0; 65535];
                let length = noise.write_message(&plaintext, &mut encrypted)
                    .context("encode ESPHome Noise message")?;
                write_noise_frame(&mut self.stream, &encrypted[..length]).await
            }
        }
    }

    async fn receive(&mut self) -> Result<(u32, Vec<u8>)> {
        loop {
            if let Some(frame) = self.try_receive()? {
                return Ok(frame);
            }
            let mut chunk = [0; 8192];
            let n = self.stream.read(&mut chunk).await.context("read ESPHome frame")?;
            if n == 0 {
                bail!("ESPHome connection closed");
            }
            self.incoming.extend_from_slice(&chunk[..n]);
        }
    }

    fn try_receive(&mut self) -> Result<Option<(u32, Vec<u8>)>> {
        match &mut self.transport {
            SatelliteTransport::Plain => {
                if self.incoming.is_empty() { return Ok(None); }
                if self.incoming[0] != 0 { bail!("invalid ESPHome prefix {}", self.incoming[0]); }
                let Some((payload_len, len_bytes)) = partial_varint(&self.incoming[1..])? else { return Ok(None) };
                if payload_len > 1024 * 1024 { bail!("ESPHome frame exceeds the maximum size"); }
                let type_start = 1 + len_bytes;
                let Some((message_type, type_bytes)) = partial_varint(&self.incoming[type_start..])? else { return Ok(None) };
                let message_type = u32::try_from(message_type).context("ESPHome message type is too large")?;
                let payload_start = type_start + type_bytes;
                let end = payload_start + payload_len as usize;
                if self.incoming.len() < end { return Ok(None); }
                let payload = self.incoming[payload_start..end].to_vec();
                self.incoming.drain(..end);
                Ok(Some((message_type, payload)))
            }
            SatelliteTransport::Encrypted(noise) => {
                if self.incoming.is_empty() { return Ok(None); }
                if self.incoming[0] != 1 { bail!("invalid ESPHome Noise frame marker"); }
                if self.incoming.len() < 3 { return Ok(None); }
                let length = usize::from(u16::from_be_bytes([self.incoming[1], self.incoming[2]]));
                if self.incoming.len() < length + 3 { return Ok(None); }
                let mut plaintext = vec![0; length];
                let decoded = noise.read_message(&self.incoming[3..length + 3], &mut plaintext)
                    .context("decode ESPHome Noise message")?;
                self.incoming.drain(..length + 3);
                plaintext.truncate(decoded);
                if plaintext.len() < 4 { bail!("ESPHome Noise message header is incomplete"); }
                let message_type = u16::from_be_bytes([plaintext[0], plaintext[1]]);
                let payload_len = usize::from(u16::from_be_bytes([plaintext[2], plaintext[3]]));
                if plaintext.len() != payload_len + 4 {
                    bail!("ESPHome Noise payload length does not match its header");
                }
                Ok(Some((u32::from(message_type), plaintext[4..].to_vec())))
            }
        }
    }
}

fn partial_varint(bytes: &[u8]) -> Result<Option<(u64, usize)>> {
    for (index, &byte) in bytes.iter().take(10).enumerate() {
        if index == 9 && byte > 1 { bail!("ESPHome varint is too large"); }
        if byte & 0x80 == 0 { return decode_varint(&bytes[..=index]).map(Some); }
    }
    if bytes.len() >= 10 { bail!("ESPHome varint is too large"); }
    Ok(None)
}

async fn connect_satellite(
    satellite: &crate::voice_config::SatelliteConfig,
) -> Result<SatelliteClient> {
    use base64::Engine as _;
    use prost::Message as _;

    let host = satellite.host.trim();
    if host.is_empty() {
        bail!("satellite host is empty");
    }
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let mut stream = TcpStream::connect((host, satellite.port)).await.context("connect to ESPHome API")?;
        let transport = if let Some(key) = &satellite.noise_psk {
            let key: [u8; 32] = base64::engine::general_purpose::STANDARD.decode(key.trim())
                .context("satellite encryption key is not valid base64")?
                .try_into().map_err(|_| anyhow::anyhow!("satellite encryption key must decode to 32 bytes"))?;
            let mut handshake = snow::Builder::new("Noise_NNpsk0_25519_ChaChaPoly_SHA256".parse()?)
                .prologue(b"NoiseAPIInit\0\0")?.psk(0, &key)?.build_initiator()
                .context("initialize ESPHome Noise client")?;
            write_noise_frame(&mut stream, &[]).await?;
            let mut message = vec![0; 128];
            let length = handshake.write_message(&[], &mut message).context("create ESPHome Noise handshake")?;
            let mut request = vec![0];
            request.extend_from_slice(&message[..length]);
            write_noise_frame(&mut stream, &request).await?;
            let hello = read_noise_frame(&mut stream).await?;
            if hello.first() != Some(&1) {
                bail!("ESPHome device rejected the Noise connection");
            }
            let response = read_noise_frame(&mut stream).await?;
            if response.first() != Some(&0) {
                bail!("ESPHome device rejected the Noise handshake");
            }
            handshake.read_message(&response[1..], &mut message)
                .context("complete ESPHome Noise handshake")?;
            SatelliteTransport::Encrypted(handshake.into_transport_mode().context("start ESPHome Noise transport")?)
        } else {
            SatelliteTransport::Plain
        };
        let mut client = SatelliteClient { stream, transport, incoming: Vec::new() };
        client.send(HELLO_REQUEST, &hello_payload("Zoram")).await?;
        let (message_type, payload) = client.receive().await?;
        if message_type != 2 {
            bail!("expected ESPHome HelloResponse, received message type {message_type}");
        }
        let hello = HelloResponse::decode(payload.as_slice()).context("decode ESPHome HelloResponse")?;
        if hello.api_version_major != 1 {
            bail!("unsupported ESPHome API major version {}", hello.api_version_major);
        }
        Ok(client)
    }).await.context("ESPHome connection or handshake timed out")?
}

pub async fn host_loop(
    status: impl Fn(String, String) + Send + Sync + 'static,
) -> Result<()> {
    let config = crate::voice_config::VoiceConfig::load().context("load voice settings")?;
    run_host(config, status).await
}

async fn run_host(
    config: crate::voice_config::VoiceConfig,
    status: impl Fn(String, String) + Send + Sync + 'static,
) -> Result<()> {
    let status = std::sync::Arc::new(status);
    if config.satellites.is_empty() {
        status("Voice".into(), "No satellites configured".into());
        return Ok(());
    }
    let mut tasks = tokio::task::JoinSet::new();
    for satellite in config.satellites {
        let status = status.clone();
        tasks.spawn(async move {
            let mut delay = std::time::Duration::from_secs(1);
            loop {
                status(satellite.name.clone(), "Connecting".into());
                match connect_satellite(&satellite).await {
                    Ok(mut client) => {
                        let connected_at = tokio::time::Instant::now();
                        status(satellite.name.clone(), "Connected; voice processing is not available".into());
                        loop {
                            match client.receive().await {
                                Ok((7, _)) => {
                                    if let Err(error) = client.send(8, &[]).await {
                                        status(satellite.name.clone(), format!("Ping response failed: {error:#}"));
                                        break;
                                    }
                                }
                                Ok((5, _)) => {
                                    if let Err(error) = client.send(6, &[]).await {
                                        status(satellite.name.clone(), format!("Disconnect response failed: {error:#}"));
                                    }
                                    break;
                                }
                                Ok((message_type, payload)) => tracing::debug!(
                                    satellite = %satellite.name, message_type, payload_len = payload.len(),
                                    "ESPHome API message"
                                ),
                                Err(error) => {
                                    status(satellite.name.clone(), format!("Disconnected: {error}"));
                                    break;
                                }
                            }
                        }
                        if connected_at.elapsed() >= std::time::Duration::from_secs(30) {
                            delay = std::time::Duration::from_secs(1);
                        }
                    }
                    Err(error) => status(satellite.name.clone(), format!("Connection failed: {error:#}")),
                }
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(std::time::Duration::from_secs(60));
            }
        });
    }
    while let Some(result) = tasks.join_next().await {
        result.context("voice satellite task failed")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_esp_home_frame() {
        let frame = encode_frame(300, &[1, 2, 3]);
        assert_eq!(&frame[..1], &[0]);
        assert_eq!(&frame[1..], &[3, 172, 2, 1, 2, 3]);
    }

    #[test]
    fn hello_request_has_expected_message_type() {
        let frame = hello_request("Zoram");
        assert_eq!(&frame[..1], &[0]);
        assert_eq!(&frame[2..3], &[0x01]);
    }

    #[test]
    fn splits_quoted_voice_commands() {
        assert_eq!(
            split_command_line(r#"C:\Tools\engine.exe --model "My Model" "%WAV%""#).unwrap(),
            vec![r"C:\Tools\engine.exe", "--model", "My Model", "%WAV%"]
        );
    }

    #[tokio::test]
    async fn connects_plaintext_without_claiming_voice_assistant() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            assert_eq!(read_frame(&mut stream).await.unwrap().0, HELLO_REQUEST);
            stream.write_all(&encode_frame(2, &[8, 1, 16, 16])).await.unwrap();
            stream.write_all(&encode_frame(7, &[])).await.unwrap();
            stream.write_all(&encode_frame(9, &[])).await.unwrap();
            assert_eq!(read_frame(&mut stream).await.unwrap().0, 8);
            assert!(tokio::time::timeout(
                std::time::Duration::from_millis(100),
                read_frame(&mut stream)
            ).await.is_err(), "must not subscribe while voice processing is unavailable");
        });
        let satellite = crate::voice_config::SatelliteConfig {
            name: "test".into(), host: "127.0.0.1".into(), port,
            noise_psk: None, room: String::new(), ha_device_id: String::new(),
        };
        let mut client = connect_satellite(&satellite).await.unwrap();
        assert_eq!(client.receive().await.unwrap().0, 7);
        client.send(8, &[]).await.unwrap();
        assert_eq!(client.receive().await.unwrap().0, 9);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn rejects_oversized_plaintext_frame() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut frame = vec![0];
            encode_varint(1024 * 1024 + 1, &mut frame);
            encode_varint(1, &mut frame);
            stream.write_all(&frame).await.unwrap();
        });
        let mut client = TcpStream::connect(address).await.unwrap();
        assert!(read_frame(&mut client).await.unwrap_err().to_string().contains("maximum size"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn cancelled_receive_preserves_fragmented_and_coalesced_frames() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sent_tx, sent_rx) = tokio::sync::oneshot::channel();
        let (continue_tx, continue_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let frame = encode_frame(90, &[1, 2, 3, 4]);
            stream.write_all(&frame[..4]).await.unwrap();
            sent_tx.send(()).unwrap();
            continue_rx.await.unwrap();
            let mut rest = frame[4..].to_vec();
            rest.extend(encode_frame(7, &[]));
            stream.write_all(&rest).await.unwrap();
        });
        let stream = TcpStream::connect(address).await.unwrap();
        let mut client = SatelliteClient { stream, transport: SatelliteTransport::Plain, incoming: Vec::new() };
        sent_rx.await.unwrap();
        assert!(tokio::time::timeout(std::time::Duration::from_millis(50), client.receive()).await.is_err());
        continue_tx.send(()).unwrap();
        assert_eq!(client.receive().await.unwrap(), (90, vec![1, 2, 3, 4]));
        assert_eq!(client.receive().await.unwrap(), (7, vec![]));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn connects_to_noise_satellite_with_configured_key() {
        async fn receive(stream: &mut TcpStream) -> Vec<u8> {
            assert_eq!(stream.read_u8().await.unwrap(), 1);
            let len = stream.read_u16().await.unwrap() as usize;
            let mut payload = vec![0; len];
            stream.read_exact(&mut payload).await.unwrap();
            payload
        }

        async fn send(stream: &mut TcpStream, data: &[u8]) {
            stream.write_u8(1).await.unwrap();
            stream.write_u16(u16::try_from(data.len()).unwrap()).await.unwrap();
            if data.len() > 3 {
                let split = data.len() - 3;
                stream.write_all(&data[..split]).await.unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                stream.write_all(&data[split..]).await.unwrap();
            } else {
                stream.write_all(data).await.unwrap();
            }
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sent_tx, sent_rx) = tokio::sync::oneshot::channel();
        let (continue_tx, continue_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            assert!(receive(&mut stream).await.is_empty());
            let handshake = receive(&mut stream).await;
            assert_eq!(handshake[0], 0);
            let key = [0u8; 32];
            let mut responder = snow::Builder::new(
                "Noise_NNpsk0_25519_ChaChaPoly_SHA256".parse().unwrap()
            ).prologue(b"NoiseAPIInit\0\0").unwrap()
                .psk(0, &key).unwrap()
                .build_responder().unwrap();
            responder.read_message(&handshake[1..], &mut [0u8; 64]).unwrap();
            send(&mut stream, b"\x01test-device\x00").await;
            let mut reply = [0u8; 128];
            let size = responder.write_message(&[], &mut reply).unwrap();
            let mut response = vec![0];
            response.extend_from_slice(&reply[..size]);
            send(&mut stream, &response).await;
            let mut transport = responder.into_transport_mode().unwrap();
            let request = receive(&mut stream).await;
            let mut plaintext = [0u8; 1024];
            let size = transport.read_message(&request, &mut plaintext).unwrap();
            assert!(size >= 4);
            assert_eq!(u16::from_be_bytes([plaintext[0], plaintext[1]]), 1);
            let hello = [0, 2, 0, 4, 8, 1, 16, 16];
            let size = transport.write_message(&hello, &mut plaintext).unwrap();
            send(&mut stream, &plaintext[..size]).await;
            let size = transport.write_message(&[0, 106, 0, 2, 1, 2], &mut plaintext).unwrap();
            let mut frame = vec![1];
            frame.extend_from_slice(&(size as u16).to_be_bytes());
            frame.extend_from_slice(&plaintext[..size]);
            stream.write_all(&frame[..5]).await.unwrap();
            sent_tx.send(()).unwrap();
            continue_rx.await.unwrap();
            stream.write_all(&frame[5..]).await.unwrap();
        });
        let satellite = crate::voice_config::SatelliteConfig {
            name: "test".into(), host: "127.0.0.1".into(), port,
            noise_psk: Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into()),
            room: String::new(),
            ha_device_id: String::new(),
        };
        let mut client = connect_satellite(&satellite).await.expect("Noise connection failed");
        sent_rx.await.unwrap();
        assert!(tokio::time::timeout(std::time::Duration::from_millis(50), client.receive()).await.is_err());
        continue_tx.send(()).unwrap();
        assert_eq!(client.receive().await.unwrap(), (106, vec![1, 2]));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn stopping_host_closes_satellite_connections() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            assert_eq!(read_frame(&mut stream).await.unwrap().0, HELLO_REQUEST);
            stream.write_all(&encode_frame(2, &[8, 1, 16, 16])).await.unwrap();
            stream.write_all(&encode_frame(7, &[])).await.unwrap();
            assert_eq!(read_frame(&mut stream).await.unwrap().0, 8);
            ready_tx.send(()).unwrap();
            let mut byte = [0];
            assert_eq!(tokio::time::timeout(
                std::time::Duration::from_secs(2),
                stream.read(&mut byte)
            ).await.unwrap().unwrap(), 0);
        });
        let satellite = crate::voice_config::SatelliteConfig {
            name: "test".into(), host: "127.0.0.1".into(), port,
            noise_psk: None, room: String::new(), ha_device_id: String::new(),
        };
        let config = crate::voice_config::VoiceConfig {
            satellites: vec![satellite], ..Default::default()
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let host = tokio::spawn(run_host(config, move |_, status| {
            let _ = tx.send(status);
        }));
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while let Some(status) = rx.recv().await {
                if status.starts_with("Connected;") {
                    return;
                }
            }
            panic!("voice host exited without connecting");
        }).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), ready_rx).await.unwrap().unwrap();
        host.abort();
        let _ = host.await;
        server.await.unwrap();
    }
}
