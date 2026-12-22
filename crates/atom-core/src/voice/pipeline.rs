use anyhow::{bail, Context, Result};
use tokio::sync::mpsc;

use super::{wav_bytes, CaptureResult, Router, Stt, Tts, UtteranceCapture, Vad};

const MAX_TRANSCRIPT_BYTES: usize = 8192;
const MAX_AUDIO_BYTES: usize = 64 * 1024 * 1024;
const AUDIO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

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

    struct SpeechVad;
    struct MockStt;
    struct MockRouter;
    struct MockTts;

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
}
