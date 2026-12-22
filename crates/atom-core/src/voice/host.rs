use std::{future::Future, sync::Arc, time::Duration};

use anyhow::{bail, Context, Result};
use tokio::task::JoinSet;

use super::{session::run_session, ClipServer, Router, Stt, Tts, Vad};
use crate::voice_config::{SatelliteConfig, VoiceConfig};

const INITIAL_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
const STABLE_SESSION: Duration = Duration::from_secs(30);

/// Engines and routing state for one satellite.
pub struct VoiceStages<V, S, R, T> {
    pub vad: V,
    pub stt: S,
    pub router: R,
    pub tts: T,
}

/// Supervises independent satellite sessions with caller-supplied, ready engines.
///
/// The factory must provide independent VAD and router state for each satellite;
/// STT and TTS handles may share resident models. Dropping this future closes the
/// clip server and cancels all satellite tasks. Production must not call this
/// until model initialization can safely reject invalid or incompatible models.
pub async fn run_with_engines<F, Fut, V, S, R, T>(
    config: VoiceConfig,
    factory: F,
    status: impl Fn(String, String) + Send + Sync + 'static,
) -> Result<()>
where
    F: Fn(SatelliteConfig) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<VoiceStages<V, S, R, T>>> + Send + 'static,
    V: Vad + 'static,
    S: Stt + 'static,
    R: Router + 'static,
    T: Tts + 'static,
{
    if config.satellites.is_empty() {
        bail!("add at least one voice satellite");
    }
    let mut names = std::collections::HashSet::new();
    for satellite in &config.satellites {
        if satellite.name.trim().is_empty()
            || satellite.host.trim().is_empty()
            || satellite.port == 0
            || !names.insert(satellite.name.to_ascii_lowercase())
        {
            bail!("voice satellites need unique names, hosts and valid ports");
        }
    }

    let server = ClipServer::bind(&config.http_bind).await?;
    let address = server.local_addr()?;
    let clips = server.store();
    let status = Arc::new(status);
    let factory = Arc::new(factory);
    let mut tasks = JoinSet::new();
    for satellite in config.satellites {
        let (factory, clips, status) = (factory.clone(), clips.clone(), status.clone());
        tasks.spawn(async move {
            let mut backoff = INITIAL_BACKOFF;
            loop {
                let mut stages = match factory(satellite.clone()).await {
                    Ok(stages) => stages,
                    Err(error) => {
                        status(satellite.name.clone(), format!("Voice engine unavailable: {error:#}"));
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(MAX_BACKOFF);
                        continue;
                    }
                };
                status(satellite.name.clone(), "Connecting".into());
                let connected_status = status.clone();
                let connected_name = satellite.name.clone();
                let started = tokio::time::Instant::now();
                let result = run_session(
                    &satellite, address, &clips, &mut stages.vad, &mut stages.stt,
                    &mut stages.router, &mut stages.tts,
                    move || connected_status(connected_name, "Connected".into()),
                ).await;
                let message = match result {
                    Ok(()) => "Disconnected; reconnecting".to_owned(),
                    Err(error) => format!("Voice session failed; reconnecting: {error:#}"),
                };
                status(satellite.name.clone(), message);
                if started.elapsed() >= STABLE_SESSION {
                    backoff = INITIAL_BACKOFF;
                }
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        });
    }

    tokio::select! {
        result = server.serve() => {
            result.context("voice clip server stopped")?;
            bail!("voice clip server stopped unexpectedly")
        },
        result = tasks.join_next() => match result {
            Some(Err(error)) => Err(error).context("voice satellite task failed"),
            Some(Ok(())) => bail!("voice satellite task stopped unexpectedly"),
            None => bail!("no voice satellite tasks are running"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::{encode_frame, read_frame};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncWriteExt;

    struct MockEngine;

    #[async_trait::async_trait]
    impl Vad for MockEngine {
        async fn is_speech(&mut self, _: &[i16]) -> Result<bool> { Ok(false) }
    }
    #[async_trait::async_trait]
    impl Stt for MockEngine {
        async fn transcribe(&mut self, _: &[u8]) -> Result<String> { Ok(String::new()) }
    }
    #[async_trait::async_trait]
    impl Tts for MockEngine {
        async fn synthesize(&mut self, _: &str) -> Result<Vec<u8>> { Ok(Vec::new()) }
    }
    #[async_trait::async_trait]
    impl Router for MockEngine {
        async fn route(&mut self, _: &str) -> Result<String> { Ok(String::new()) }
    }

    #[tokio::test]
    async fn supervises_and_recreates_stream_state_on_reconnect() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (observed, mut connections) = tokio::sync::mpsc::unbounded_channel();
        let fake = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                assert_eq!(read_frame(&mut socket).await.unwrap().0, 1);
                socket.write_all(&encode_frame(2, &[8, 1, 16, 10])).await.unwrap();
                assert_eq!(read_frame(&mut socket).await.unwrap().0, 89);
                observed.send(()).unwrap();
            }
        });
        let config = VoiceConfig {
            http_bind: "127.0.0.1:0".into(),
            satellites: vec![SatelliteConfig {
                name: "Kitchen".into(), host: "127.0.0.1".into(), port,
                noise_psk: None, room: "kitchen".into(), ha_device_id: String::new(),
            }],
            ..VoiceConfig::default()
        };
        let loads = Arc::new(AtomicUsize::new(0));
        let loaded = loads.clone();
        let (updates, mut statuses) = tokio::sync::mpsc::unbounded_channel();
        let host = tokio::spawn(run_with_engines(config, move |_| {
            loaded.fetch_add(1, Ordering::SeqCst);
            async { Ok(VoiceStages { vad: MockEngine, stt: MockEngine, router: MockEngine, tts: MockEngine }) }
        }, move |name, status| { let _ = updates.send((name, status)); }));
        for _ in 0..2 {
            tokio::time::timeout(Duration::from_secs(5), connections.recv()).await.unwrap().unwrap();
        }
        assert_eq!(loads.load(Ordering::SeqCst), 2);
        assert!(std::iter::from_fn(|| statuses.try_recv().ok()).any(|(name, state)| name == "Kitchen" && state == "Connected"));
        host.abort();
        assert!(host.await.unwrap_err().is_cancelled());
        fake.await.unwrap();
    }

    #[tokio::test]
    async fn one_failed_engine_does_not_stop_another_satellite() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (subscribed, observed) = tokio::sync::oneshot::channel();
        let fake = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            assert_eq!(read_frame(&mut socket).await.unwrap().0, 1);
            socket.write_all(&encode_frame(2, &[8, 1, 16, 10])).await.unwrap();
            assert_eq!(read_frame(&mut socket).await.unwrap().0, 89);
            subscribed.send(()).unwrap();
            assert!(read_frame(&mut socket).await.is_err(), "host shutdown must close the device connection");
        });
        let satellite = |name: &str| SatelliteConfig {
            name: name.into(), host: "127.0.0.1".into(), port,
            noise_psk: None, room: String::new(), ha_device_id: String::new(),
        };
        let config = VoiceConfig {
            http_bind: "127.0.0.1:0".into(),
            satellites: vec![satellite("Broken"), satellite("Working")],
            ..VoiceConfig::default()
        };
        let (updates, mut statuses) = tokio::sync::mpsc::unbounded_channel();
        let host = tokio::spawn(run_with_engines(config, |satellite| async move {
            if satellite.name == "Broken" { bail!("injected engine failure"); }
            Ok(VoiceStages { vad: MockEngine, stt: MockEngine, router: MockEngine, tts: MockEngine })
        }, move |name, status| { let _ = updates.send((name, status)); }));
        tokio::time::timeout(Duration::from_secs(5), observed).await.unwrap().unwrap();
        let failure = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let (name, status) = statuses.recv().await.unwrap();
                if name == "Broken" && status.contains("injected engine failure") { break; }
            }
        });
        failure.await.unwrap();
        host.abort();
        assert!(host.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(5), fake).await.unwrap().unwrap();
    }
}
