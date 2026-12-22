use anyhow::{bail, Context, Result};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::mpsc;

use super::{wav_bytes, CaptureResult, Router, Stt, Tts, UtteranceCapture, Vad};

const MAX_TRANSCRIPT_BYTES: usize = 8192;
const MAX_AUDIO_BYTES: usize = 64 * 1024 * 1024;
const AUDIO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
const MAX_ACK_AUDIO_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone)]
pub struct CachedTts<T> {
    inner: T,
    phrases: Arc<HashMap<String, Vec<u8>>>,
}

impl<T: Tts> CachedTts<T> {
    pub async fn prepare(mut inner: T, phrases: &[String]) -> Result<Self> {
        crate::voice_config::validate_ack_phrases(phrases)?;
        let mut prepared = HashMap::new();
        let mut total = 0usize;
        for phrase in phrases {
            let phrase = phrase.trim();
            if prepared.contains_key(phrase) {
                continue;
            }
            let audio = inner.synthesize(phrase).await.context("render acknowledgement phrase")?;
            total = total.saturating_add(audio.len());
            if audio.is_empty() || total > MAX_ACK_AUDIO_BYTES {
                bail!("rendered acknowledgement audio is empty or too large");
            }
            prepared.insert(phrase.to_owned(), audio);
        }
        Ok(Self { inner, phrases: Arc::new(prepared) })
    }
}

#[async_trait::async_trait]
impl<T: Tts> Tts for CachedTts<T> {
    async fn synthesize(&mut self, text: &str) -> Result<Vec<u8>> {
        match self.phrases.get(text.trim()) {
            Some(audio) => Ok(audio.clone()),
            None => self.inner.synthesize(text).await,
        }
    }
}

pub enum AudioInput {
    Pcm(Vec<u8>),
    End,
}

pub enum PipelineEvent {
    CaptureEnded,
    Transcript(String),
    Response { text: String, conversation_id: Option<String> },
    Audio(Vec<u8>),
    NoSpeech,
}

/// Process one satellite utterance. Callers must use bounded channels and
/// consume events concurrently so endpointing can stop the device microphone.
pub async fn run_utterance(
    mut input: mpsc::Receiver<AudioInput>,
    output: mpsc::Sender<PipelineEvent>,
    vad: &mut impl Vad,
    stt: &mut impl Stt,
    router: &mut impl Router,
    tts: &mut impl Tts,
) -> Result<()> {
    vad.reset().await.context("reset voice activity detector")?;
    let mut capture = UtteranceCapture::default();
    let samples = loop {
        let frame = tokio::time::timeout(AUDIO_TIMEOUT, input.recv()).await
            .context("timed out waiting for satellite audio")?
            .context("satellite audio channel closed")?;
        let result = match frame {
            AudioInput::Pcm(pcm) => capture.push(&pcm, vad).await?,
            AudioInput::End => capture.finish()?,
        };
        match result {
            CaptureResult::Pending => {}
            CaptureResult::Complete(samples) => break samples,
            CaptureResult::NoSpeech => {
                output.send(PipelineEvent::NoSpeech).await.context("voice event channel closed")?;
                return Ok(());
            }
        }
    };
    output.send(PipelineEvent::CaptureEnded).await.context("voice event channel closed")?;
    let wav = wav_bytes(16_000, &samples)?;
    let transcript = stt.transcribe(&wav).await.context("voice transcription failed")?;
    if transcript.trim().is_empty() || transcript.len() > MAX_TRANSCRIPT_BYTES {
        bail!("voice transcription is empty or too large");
    }
    output.send(PipelineEvent::Transcript(transcript.clone())).await.context("voice event channel closed")?;
    let response = router.route(&transcript).await.context("voice routing failed")?;
    if response.trim().is_empty() || response.len() > MAX_TRANSCRIPT_BYTES {
        bail!("voice response is empty or too large");
    }
    output.send(PipelineEvent::Response {
        text: response.clone(),
        conversation_id: router.conversation_id().map(str::to_owned),
    }).await.context("voice event channel closed")?;
    let audio = tts.synthesize(&response).await.context("voice synthesis failed")?;
    if audio.is_empty() || audio.len() > MAX_AUDIO_BYTES {
        bail!("synthesized audio is empty or too large");
    }
    output.send(PipelineEvent::Audio(audio)).await.context("voice event channel closed")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct SpeechVad;
    struct MockStt;
    struct MockRouter;
    struct MockTts;
    struct StatefulVad {
        stale: bool,
        resets: usize,
    }
    #[derive(Clone)]
    struct CountingTts(Arc<AtomicUsize>);

    #[async_trait::async_trait]
    impl Tts for CountingTts {
        async fn synthesize(&mut self, text: &str) -> Result<Vec<u8>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(text.as_bytes().to_vec())
        }
    }

    #[tokio::test]
    async fn cached_phrases_are_prepared_once_and_shared() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut tts = CachedTts::prepare(CountingTts(calls.clone()), &["Done".into(), "Done".into()]).await.unwrap();
        let mut other = tts.clone();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(tts.synthesize("Done").await.unwrap(), b"Done");
        assert_eq!(other.synthesize("Done").await.unwrap(), b"Done");
        assert_eq!(other.synthesize("Different").await.unwrap(), b"Different");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn rejects_invalid_acknowledgement_settings() {
        let calls = Arc::new(AtomicUsize::new(0));
        assert!(CachedTts::prepare(CountingTts(calls.clone()), &[" ".into()]).await.is_err());
        assert!(CachedTts::prepare(CountingTts(calls), &vec!["Done".into(); 17]).await.is_err());
    }

    #[async_trait::async_trait]
    impl Vad for SpeechVad {
        async fn is_speech(&mut self, samples: &[i16]) -> Result<bool> {
            Ok(samples.iter().any(|sample| *sample != 0))
        }
    }
    #[async_trait::async_trait]
    impl Vad for StatefulVad {
        async fn reset(&mut self) -> Result<()> {
            self.stale = false;
            self.resets += 1;
            Ok(())
        }

        async fn is_speech(&mut self, _: &[i16]) -> Result<bool> {
            if self.stale {
                bail!("VAD retained state from the previous turn");
            }
            self.stale = true;
            Ok(true)
        }
    }
    #[async_trait::async_trait]
    impl Stt for MockStt {
        async fn transcribe(&mut self, wav: &[u8]) -> Result<String> {
            let reader = hound::WavReader::new(std::io::Cursor::new(wav))?;
            assert_eq!(reader.spec().sample_rate, 16_000);
            assert_eq!(reader.duration(), 512);
            Ok("turn on the light".into())
        }
    }
    #[async_trait::async_trait]
    impl Router for MockRouter {
        async fn route(&mut self, transcript: &str) -> Result<String> {
            assert_eq!(transcript, "turn on the light");
            Ok("Done".into())
        }
    }
    #[async_trait::async_trait]
    impl Tts for MockTts {
        async fn synthesize(&mut self, text: &str) -> Result<Vec<u8>> {
            assert_eq!(text, "Done");
            Ok(vec![1, 2, 3])
        }
    }

    #[tokio::test]
    async fn runs_capture_transcription_routing_and_synthesis() {
        let (input_tx, input_rx) = mpsc::channel(2);
        let (event_tx, mut event_rx) = mpsc::channel(1);
        let task = tokio::spawn(async move {
            run_utterance(input_rx, event_tx, &mut SpeechVad, &mut MockStt, &mut MockRouter, &mut MockTts).await
        });
        input_tx.send(AudioInput::Pcm(vec![1; 1024])).await.unwrap();
        input_tx.send(AudioInput::End).await.unwrap();
        assert!(matches!(event_rx.recv().await, Some(PipelineEvent::CaptureEnded)));
        assert!(matches!(event_rx.recv().await, Some(PipelineEvent::Transcript(text)) if text == "turn on the light"));
        assert!(matches!(event_rx.recv().await, Some(PipelineEvent::Response { text, conversation_id: None }) if text == "Done"));
        assert!(matches!(event_rx.recv().await, Some(PipelineEvent::Audio(audio)) if audio == [1, 2, 3]));
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn no_speech_does_not_run_later_stages() {
        let (input_tx, input_rx) = mpsc::channel(1);
        let (event_tx, mut event_rx) = mpsc::channel(1);
        let task = tokio::spawn(async move {
            run_utterance(input_rx, event_tx, &mut SpeechVad, &mut MockStt, &mut MockRouter, &mut MockTts).await
        });
        input_tx.send(AudioInput::End).await.unwrap();
        assert!(matches!(event_rx.recv().await, Some(PipelineEvent::NoSpeech)));
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn resets_vad_between_utterances() {
        let mut vad = StatefulVad { stale: true, resets: 0 };
        for _ in 0..2 {
            let (input_tx, input_rx) = mpsc::channel(2);
            let (event_tx, mut event_rx) = mpsc::channel(4);
            input_tx.send(AudioInput::Pcm(vec![1; 1024])).await.unwrap();
            input_tx.send(AudioInput::End).await.unwrap();
            run_utterance(input_rx, event_tx, &mut vad, &mut MockStt, &mut MockRouter, &mut MockTts).await.unwrap();
            assert!(matches!(event_rx.recv().await, Some(PipelineEvent::CaptureEnded)));
        }
        assert_eq!(vad.resets, 2);
    }
}
