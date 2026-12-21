use anyhow::{bail, Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub const HELLO_REQUEST: u32 = 1;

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
}
