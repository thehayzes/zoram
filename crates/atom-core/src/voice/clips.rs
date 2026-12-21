use anyhow::{bail, Context, Result};
use axum::{body::{Body, Bytes}, extract::{Path, State}, http::{header, Response, StatusCode}, routing::get, Router};
use flacenc::{component::BitRepr, error::Verify};
use std::{collections::HashMap, net::SocketAddr, sync::{Arc, Mutex}, time::{Duration, Instant}};
use uuid::Uuid;

const MAX_WAV_BYTES: usize = 64 * 1024 * 1024;
const MAX_CLIP_BYTES: usize = 4 * 1024 * 1024;
const MAX_CLIPS: usize = 16;
const CLIP_LIFETIME: Duration = Duration::from_secs(120);

struct Clip {
    data: Bytes,
    expires: Instant,
}

/// Short-lived, unguessable playback URLs for a satellite's synthesized audio.
#[derive(Clone, Default)]
pub struct ClipStore(Arc<Mutex<HashMap<Uuid, Clip>>>);

pub struct ClipServer {
    listener: tokio::net::TcpListener,
    store: ClipStore,
}

impl ClipServer {
    pub async fn bind(address: &str) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind(address).await.context("bind voice clip server")?;
        Ok(Self { listener, store: ClipStore::default() })
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        self.listener.local_addr().context("read voice clip server address")
    }

    pub fn store(&self) -> ClipStore {
        self.store.clone()
    }

    pub async fn serve(self) -> Result<()> {
        let store = self.store;
        let app = Router::new().route("/clips/{name}", get(get_clip)).with_state(store.clone());
        let server = async move {
            axum::serve(self.listener, app).await.context("voice clip server failed")
        };
        tokio::pin!(server);
        let mut cleanup = tokio::time::interval(Duration::from_secs(30));
        loop {
            tokio::select! {
                result = &mut server => return result,
                _ = cleanup.tick() => store.remove_expired()?,
            }
        }
    }
}

impl ClipStore {
    fn remove_expired(&self) -> Result<()> {
        let mut clips = self.0.lock().map_err(|_| anyhow::anyhow!("voice clip store lock poisoned"))?;
        let now = Instant::now();
        clips.retain(|_, clip| clip.expires > now);
        Ok(())
    }

    pub async fn insert_wav(&self, wav: Vec<u8>) -> Result<Uuid> {
        if wav.len() > MAX_WAV_BYTES {
            bail!("synthesized WAV is too large");
        }
        let flac = tokio::task::spawn_blocking(move || encode_flac(&wav)).await
            .context("FLAC encoding task failed")??;
        if flac.len() > MAX_CLIP_BYTES {
            bail!("synthesized FLAC is too large");
        }
        let mut clips = self.0.lock().map_err(|_| anyhow::anyhow!("voice clip store lock poisoned"))?;
        let now = Instant::now();
        clips.retain(|_, clip| clip.expires > now);
        if clips.len() >= MAX_CLIPS {
            bail!("voice clip store is full");
        }
        let id = Uuid::new_v4();
        clips.insert(id, Clip { data: Bytes::from(flac), expires: now + CLIP_LIFETIME });
        Ok(id)
    }

    /// `device_local` is the local end of the satellite's TCP connection.
    pub fn url(&self, server: SocketAddr, mut device_local: SocketAddr, id: Uuid) -> Result<String> {
        if server.is_ipv4() != device_local.is_ipv4()
            || (!server.ip().is_unspecified() && server.ip() != device_local.ip())
        {
            bail!("voice clip server is not bound to the satellite's local interface");
        }
        device_local.set_port(server.port());
        Ok(format!("http://{device_local}/clips/{id}.flac"))
    }
}

fn encode_flac(wav: &[u8]) -> Result<Vec<u8>> {
    let mut reader = hound::WavReader::new(std::io::Cursor::new(wav)).context("read synthesized WAV")?;
    let spec = reader.spec();
    if spec.channels != 1 || spec.bits_per_sample != 16 || spec.sample_format != hound::SampleFormat::Int
        || !(8_000..=192_000).contains(&spec.sample_rate)
    {
        bail!("synthesized WAV must be mono 16-bit PCM at 8-192 kHz");
    }
    let samples: Vec<i32> = reader.samples::<i16>()
        .map(|sample| sample.map(i32::from))
        .collect::<std::result::Result<_, _>>().context("read synthesized WAV samples")?;
    if samples.is_empty() {
        bail!("synthesized WAV has no samples");
    }
    let config = flacenc::config::Encoder::default().into_verified()
        .map_err(|error| anyhow::anyhow!("invalid FLAC encoder configuration: {error:?}"))?;
    let source = flacenc::source::MemSource::from_samples(&samples, 1, 16, spec.sample_rate as usize);
    let stream = flacenc::encode_with_fixed_block_size(&config, source, config.block_size)
        .map_err(|error| anyhow::anyhow!("encode FLAC: {error}"))?;
    let mut sink = flacenc::bitsink::ByteSink::new();
    stream.write(&mut sink).map_err(|error| anyhow::anyhow!("write FLAC: {error}"))?;
    Ok(sink.as_slice().to_vec())
}

async fn get_clip(State(store): State<ClipStore>, Path(name): Path<String>) -> Response<Body> {
    let Some(id) = name.strip_suffix(".flac").and_then(|id| Uuid::parse_str(id).ok()) else {
        return Response::builder().status(StatusCode::NOT_FOUND).body(Body::empty()).unwrap();
    };
    let clips = match store.0.lock() {
        Ok(clips) => clips,
        Err(_) => return Response::builder().status(StatusCode::INTERNAL_SERVER_ERROR).body(Body::empty()).unwrap(),
    };
    match clips.get(&id).filter(|clip| clip.expires > Instant::now()) {
        Some(clip) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "audio/flac")
            .header(header::CACHE_CONTROL, "no-store")
            .body(Body::from(clip.data.clone())).unwrap(),
        None => Response::builder().status(StatusCode::NOT_FOUND).body(Body::empty()).unwrap(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn serves_real_flac_with_lossless_pcm_and_rejects_unknown_urls() {
        let server = ClipServer::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        let store = server.store();
        let samples: Vec<i16> = (0..4096).map(|i| (i * 13 - 26000) as i16).collect();
        let wav = crate::voice::wav_bytes(16_000, &samples).unwrap();
        let id = store.insert_wav(wav).await.unwrap();
        let url = store.url(addr, addr, id).unwrap();
        let task = tokio::spawn(server.serve());
        let response = reqwest::get(&url).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "audio/flac");
        let data = response.bytes().await.unwrap();
        let mut reader = claxon::FlacReader::new(std::io::Cursor::new(data)).unwrap();
        assert_eq!(reader.streaminfo().sample_rate, 16_000);
        let decoded: Vec<i16> = reader.samples().map(|sample| sample.unwrap() as i16).collect();
        assert_eq!(decoded, samples);
        store.0.lock().unwrap().get_mut(&id).unwrap().expires = Instant::now() - Duration::from_secs(1);
        assert_eq!(reqwest::get(&url).await.unwrap().status(), StatusCode::NOT_FOUND);
        store.remove_expired().unwrap();
        assert!(store.0.lock().unwrap().is_empty());
        let missing = format!("http://{addr}/clips/{}.flac", Uuid::new_v4());
        assert_eq!(reqwest::get(missing).await.unwrap().status(), StatusCode::NOT_FOUND);
        task.abort();
        let _ = task.await;
    }

    #[tokio::test]
    async fn rejects_invalid_wav_and_unreachable_bind_address() {
        let store = ClipStore::default();
        assert!(store.insert_wav(b"not audio".to_vec()).await.is_err());
        let bound = "127.0.0.1:8765".parse().unwrap();
        let interface = "192.0.2.1:6053".parse().unwrap();
        assert!(store.url(bound, interface, Uuid::new_v4()).is_err());
    }
}
