use anyhow::{bail, Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub const HELLO_REQUEST: u32 = 1;

#[cfg(feature = "voice")]
use {
    axum as _,
    hound as _,
    mdns_sd as _,
    prost as _,
    rubato as _,
    sherpa_rs as _,
    snow as _,
};

#[async_trait::async_trait]
pub trait Vad: Send + Sync {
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
}

#[cfg(feature = "voice")]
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

#[cfg(feature = "voice")]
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

pub fn hello_request(client_info: &str) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.push(0x0a);
    encode_varint(client_info.len() as u64, &mut payload);
    payload.extend_from_slice(client_info.as_bytes());
    payload.extend_from_slice(&[0x10, 0x01, 0x18, 0x0a]);
    encode_frame(HELLO_REQUEST, &payload)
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
    let mut payload = vec![0u8; payload_len as usize];
    stream.read_exact(&mut payload).await.context("read ESPHome payload")?;
    Ok((message_type as u32, payload))
}

pub async fn connect_and_log(host: &str, port: u16) -> Result<()> {
    let mut stream = TcpStream::connect((host, port)).await.context("connect to ESPHome API")?;
    stream.write_all(&hello_request("Zoram")).await.context("send ESPHome HelloRequest")?;
    loop {
        let (message_type, payload) = read_frame(&mut stream).await?;
        tracing::info!(message_type, payload_len = payload.len(), "ESPHome API message");
    }
}

pub async fn host_loop(
    status: impl Fn(String, String) + Send + Sync + 'static,
) -> Result<()> {
    let status = std::sync::Arc::new(status);
    let config = crate::voice_config::VoiceConfig::load().unwrap_or_default();
    if config.satellites.is_empty() {
        status("Voice".into(), "No satellites configured".into());
        return Ok(());
    }
    for satellite in config.satellites {
        let host = satellite.host.clone();
        let port = satellite.port;
        let name = satellite.name.clone();
        let status = status.clone();
        status(name.clone(), "Connecting".into());
        tokio::spawn(async move {
            let mut delay = std::time::Duration::from_secs(1);
            loop {
                status(name.clone(), "Connecting".into());
                match TcpStream::connect((host.as_str(), port)).await {
                    Ok(mut stream) => {
                        if let Err(error) = stream.write_all(&hello_request("Zoram")).await {
                            status(name.clone(), format!("Disconnected: {error:#}"));
                        } else {
                            status(name.clone(), "Connected".into());
                            // SubscribeVoiceAssistantRequest: subscribe=true, flags=API audio (1).
                            let subscribe = encode_frame(89, &[0x08, 0x01, 0x10, 0x01]);
                            if let Err(error) = stream.write_all(&subscribe).await {
                                status(name.clone(), format!("Subscription failed: {error:#}"));
                                // Leave the connection and follow the reconnect backoff below.
                            } else {
                                loop {
                                    match read_frame(&mut stream).await {
                                        Ok((90, payload)) if payload.first().copied() == Some(0x08) && payload.get(1).copied().unwrap_or(0) != 0 => {
                                            let udp = tokio::net::UdpSocket::bind("0.0.0.0:0").await;
                                            if let Ok(udp) = udp {
                                                let port = udp.local_addr().map(|a| a.port()).unwrap_or(0);
                                                if port != 0 {
                                                    let mut response = Vec::new();
                                                    response.push(0x08);
                                                    encode_varint(port as u64, &mut response);
                                                    if let Err(error) = stream.write_all(&encode_frame(91, &response)).await {
                                                        status(name.clone(), format!("Voice response failed: {error:#}"));
                                                        break;
                                                    }
                                                    let satellite_name = name.clone();
                                                    tokio::spawn(async move {
                                                        let mut packet = vec![0u8; 4096];
                                                        loop {
                                                            if udp.recv(&mut packet).await.is_err() {
                                                                break;
                                                            }
                                                            tracing::debug!(satellite = %satellite_name, "ESPHome voice UDP packet");
                                                        }
                                                    });
                                                    status(name.clone(), format!("Connected — voice UDP {port}"));
                                                }
                                            }
                                        }
                                        Ok((message_type, payload)) => {
                                            tracing::info!(satellite = %name, message_type, payload_len = payload.len(), "ESPHome API message");
                                        }
                                        Err(error) => {
                                            status(name.clone(), format!("Disconnected: {error:#}"));
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Err(error) => status(name.clone(), format!("Connection failed: {error:#}")),
                }
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(std::time::Duration::from_secs(60));
            }
        });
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
}
