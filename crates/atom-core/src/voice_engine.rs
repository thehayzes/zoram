//! In-process, CPU Sherpa engines for the traits in `voice`.
//!
//! STT accepts mono, 16-bit PCM WAV at 16 kHz; VAD accepts consecutive mono
//! 16 kHz PCM samples, at most 512 per call. TTS returns mono, 16-bit PCM WAV
//! at the voice's native sample rate. No implicit resampling is performed.
//!
//! Load STT and TTS once and clone their handles to share the resident models.
//! Each independent audio stream needs its own `SherpaVad`: its detection state
//! is continuous across calls. All loading and inference run on blocking threads.
//!
//! Sherpa 0.6.8 does not expose null-constructor checks for Silero or VITS,
//! and native model loading can terminate the process on invalid model data.
//! File checks here cannot make untrusted or corrupt model bundles safe.

use std::{
    io::Cursor,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::{anyhow, ensure, Context, Result};
use sherpa_rs::{
    silero_vad::{SileroVad, SileroVadConfig},
    tts::{CommonTtsConfig, VitsTts, VitsTtsConfig},
    whisper::{WhisperConfig, WhisperRecognizer},
    OnnxConfig,
};

use crate::voice::{Stt, Tts, Vad};

const SAMPLE_RATE: u32 = 16_000;
const VAD_WINDOW: usize = 512;
// Bound WAV decoding and the sample count passed through Sherpa's i32 API.
const MAX_WAV_BYTES: usize = 64 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 64 * 1024;

/// Files from a sherpa-onnx Whisper model bundle.
#[derive(Debug, Clone)]
pub struct WhisperModel {
    pub encoder: PathBuf,
    pub decoder: PathBuf,
    pub tokens: PathBuf,
    /// Whisper language code, e.g. `"en"`; an empty string enables auto detection.
    pub language: String,
}

/// Files from a sherpa-onnx Piper/VITS voice bundle.
#[derive(Debug, Clone)]
pub struct PiperModel {
    pub model: PathBuf,
    pub tokens: PathBuf,
    /// espeak-ng-data directory containing phontab, phonindex, phondata and intonations.
    pub espeak_data: PathBuf,
}

/// One stateful Silero detector per satellite/audio stream.
pub struct SherpaVad {
    inner: Arc<Mutex<SileroVad>>,
}

/// Cloneable handle to a single resident Whisper recognizer.
#[derive(Clone)]
pub struct SherpaStt {
    inner: Arc<Mutex<WhisperRecognizer>>,
}

/// Cloneable handle to a single resident Piper/VITS voice (speaker 0).
#[derive(Clone)]
pub struct SherpaTts {
    inner: Arc<Mutex<VitsTts>>,
}

fn checked_string(value: &str, name: &str) -> Result<()> {
    ensure!(!value.contains('\0'), "{name} contains a NUL byte");
    Ok(())
}

fn model_file(path: &Path, name: &str) -> Result<String> {
    let value = path
        .to_str()
        .with_context(|| format!("{name} path is not UTF-8"))?;
    checked_string(value, name)?;
    ensure!(path.is_file(), "{name} is not a file: {}", path.display());
    Ok(value.to_owned())
}

fn espeak_dir(path: &Path) -> Result<String> {
    let value = path.to_str().context("espeak data path is not UTF-8")?;
    checked_string(value, "espeak data path")?;
    ensure!(
        path.is_dir(),
        "espeak data is not a directory: {}",
        path.display()
    );
    for file in ["phontab", "phonindex", "phondata", "intonations"] {
        model_file(&path.join(file), "espeak data file")?;
    }
    Ok(value.to_owned())
}

fn lock<T>(mutex: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>> {
    mutex
        .lock()
        .map_err(|_| anyhow!("voice engine lock poisoned"))
}

impl SherpaVad {
    /// Load a Silero v4 model for a single continuous 16 kHz stream.
    pub async fn load(model: PathBuf) -> Result<Self> {
        tokio::task::spawn_blocking(move || {
            let model = model_file(&model, "Silero model")?;
            ensure!(
                !model.ends_with(".rknn"),
                "Silero CPU requires an ONNX model"
            );
            let config = SileroVadConfig {
                model,
                min_silence_duration: 0.5,
                min_speech_duration: 0.25,
                max_speech_duration: 30.0,
                threshold: 0.5,
                sample_rate: SAMPLE_RATE,
                window_size: VAD_WINDOW as i32,
                provider: Some("cpu".into()),
                num_threads: Some(1),
                debug: false,
            };
            let vad = SileroVad::new(config, 60.0).map_err(|e| anyhow!("load Silero VAD: {e}"))?;
            Ok(Self {
                inner: Arc::new(Mutex::new(vad)),
            })
        })
        .await
        .context("Silero loading task failed")?
    }
}

impl SherpaStt {
    /// Load a Whisper recognizer once; clones serialize inference on that model.
    pub async fn load(model: WhisperModel) -> Result<Self> {
        tokio::task::spawn_blocking(move || {
            checked_string(&model.language, "Whisper language")?;
            let config = WhisperConfig {
                encoder: model_file(&model.encoder, "Whisper encoder")?,
                decoder: model_file(&model.decoder, "Whisper decoder")?,
                tokens: model_file(&model.tokens, "Whisper tokens")?,
                language: model.language,
                provider: Some("cpu".into()),
                num_threads: Some(1),
                ..Default::default()
            };
            let recognizer = WhisperRecognizer::new(config)
                .map_err(|e| anyhow!("load Whisper recognizer: {e}"))?;
            Ok(Self {
                inner: Arc::new(Mutex::new(recognizer)),
            })
        })
        .await
        .context("Whisper loading task failed")?
    }
}

impl SherpaTts {
    /// Load a Piper voice once; clones serialize inference on that model.
    pub async fn load(model: PiperModel) -> Result<Self> {
        tokio::task::spawn_blocking(move || {
            let config = VitsTtsConfig {
                model: model_file(&model.model, "Piper model")?,
                tokens: model_file(&model.tokens, "Piper tokens")?,
                data_dir: espeak_dir(&model.espeak_data)?,
                length_scale: 1.0,
                noise_scale: 0.667,
                noise_scale_w: 0.8,
                silence_scale: 1.0,
                onnx_config: OnnxConfig {
                    provider: "cpu".into(),
                    num_threads: 1,
                    debug: false,
                },
                tts_config: CommonTtsConfig {
                    max_num_sentences: 1,
                    ..Default::default()
                },
                ..Default::default()
            };
            let tts = VitsTts::new(config);
            Ok(Self {
                inner: Arc::new(Mutex::new(tts)),
            })
        })
        .await
        .context("Piper loading task failed")?
    }
}

fn pcm_to_float(sample: i16) -> f32 {
    f32::from(sample) / 32768.0
}

fn read_wav(wav: &[u8]) -> Result<Vec<f32>> {
    ensure!(wav.len() <= MAX_WAV_BYTES, "WAV exceeds size limit");
    let mut reader = hound::WavReader::new(Cursor::new(wav)).context("read STT WAV")?;
    let spec = reader.spec();
    ensure!(
        spec.channels == 1
            && spec.sample_rate == SAMPLE_RATE
            && spec.bits_per_sample == 16
            && spec.sample_format == hound::SampleFormat::Int,
        "STT requires mono 16 kHz 16-bit PCM WAV"
    );
    let samples = reader
        .samples::<i16>()
        .map(|s| s.map(pcm_to_float))
        .collect::<std::result::Result<Vec<_>, _>>()
        .context("decode STT WAV samples")?;
    ensure!(!samples.is_empty(), "STT WAV contains no samples");
    Ok(samples)
}

fn write_wav(sample_rate: u32, samples: &[f32]) -> Result<Vec<u8>> {
    ensure!(sample_rate > 0, "TTS returned an invalid sample rate");
    ensure!(!samples.is_empty(), "TTS returned no samples");
    let mut cursor = Cursor::new(Vec::new());
    {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::new(&mut cursor, spec).context("create TTS WAV")?;
        for &sample in samples {
            ensure!(sample.is_finite(), "TTS returned a non-finite sample");
            let pcm = (sample.clamp(-1.0, 1.0) * 32768.0)
                .round()
                .clamp(i16::MIN as f32, i16::MAX as f32) as i16;
            writer.write_sample(pcm).context("write TTS WAV sample")?;
        }
        writer.finalize().context("finalize TTS WAV")?;
    }
    Ok(cursor.into_inner())
}

#[async_trait::async_trait]
impl Vad for SherpaVad {
    async fn is_speech(&mut self, samples: &[i16]) -> Result<bool> {
        ensure!(
            samples.len() <= VAD_WINDOW,
            "VAD accepts at most 512 samples per call"
        );
        let samples = samples.to_vec();
        let inner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || {
            let mut vad = lock(&inner)?;
            if !samples.is_empty() {
                vad.accept_waveform(samples.into_iter().map(pcm_to_float).collect());
            }
            let detected = vad.is_speech();
            // The trait returns a state, not the queued speech segments.
            while !vad.is_empty() {
                vad.pop();
            }
            Ok(detected)
        })
        .await
        .context("Silero inference task failed")?
    }
}

#[async_trait::async_trait]
impl Stt for SherpaStt {
    async fn transcribe(&mut self, wav: &[u8]) -> Result<String> {
        ensure!(wav.len() <= MAX_WAV_BYTES, "WAV exceeds size limit");
        let wav = wav.to_vec();
        let inner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || {
            let samples = read_wav(&wav)?;
            let text = lock(&inner)?.transcribe(SAMPLE_RATE, &samples).text;
            Ok(text.trim().to_owned())
        })
        .await
        .context("Whisper inference task failed")?
    }
}

#[async_trait::async_trait]
impl Tts for SherpaTts {
    async fn synthesize(&mut self, text: &str) -> Result<Vec<u8>> {
        ensure!(!text.trim().is_empty(), "TTS text is empty");
        ensure!(text.len() <= MAX_TEXT_BYTES, "TTS text exceeds size limit");
        checked_string(text, "TTS text")?;
        let text = text.to_owned();
        let inner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || {
            let audio = lock(&inner)?
                .create(&text, 0, 1.0)
                .map_err(|e| anyhow!("Piper synthesis failed: {e}"))?;
            write_wav(audio.sample_rate, &audio.samples)
        })
        .await
        .context("Piper inference task failed")?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::{run_utterance, AudioInput, PipelineEvent, Router};
    use tokio::sync::mpsc;

    struct TestRouter;

    #[async_trait::async_trait]
    impl Router for TestRouter {
        async fn route(&mut self, transcript: &str) -> Result<String> {
            ensure!(!transcript.trim().is_empty(), "empty transcript");
            Ok("I heard you.".into())
        }
    }

    #[tokio::test]
    #[ignore = "requires public test models in ZORAM_TEST_VOICE_MODELS"]
    async fn real_models_process_bundled_speech_and_generate_audio() {
        let root = PathBuf::from(
            std::env::var_os("ZORAM_TEST_VOICE_MODELS").expect("set ZORAM_TEST_VOICE_MODELS"),
        );
        let whisper = root.join("sherpa-onnx-whisper-tiny.en");
        let piper = root.join("vits-piper-en_US-lessac-low");
        let mut vad = SherpaVad::load(root.join("silero_vad.onnx")).await.unwrap();
        let mut stt = SherpaStt::load(WhisperModel {
            encoder: whisper.join("tiny.en-encoder.int8.onnx"),
            decoder: whisper.join("tiny.en-decoder.int8.onnx"),
            tokens: whisper.join("tiny.en-tokens.txt"),
            language: "en".into(),
        })
        .await
        .unwrap();
        let mut tts = SherpaTts::load(PiperModel {
            model: piper.join("en_US-lessac-low.onnx"),
            tokens: piper.join("tokens.txt"),
            espeak_data: piper.join("espeak-ng-data"),
        })
        .await
        .unwrap();
        let wav = std::fs::read(whisper.join("test_wavs").join("0.wav")).unwrap();
        let transcript = stt.transcribe(&wav).await.unwrap().to_lowercase();
        assert!(transcript.contains("yellow lamps"), "{transcript}");

        let mut reader = hound::WavReader::new(Cursor::new(wav)).unwrap();
        let pcm: Vec<u8> = reader
            .samples::<i16>()
            .flat_map(|sample| sample.unwrap().to_le_bytes())
            .collect();
        let (input_tx, input_rx) = mpsc::channel(4);
        let (event_tx, mut event_rx) = mpsc::channel(4);
        let producer = tokio::spawn(async move {
            for packet in pcm.chunks(1024) {
                if input_tx.send(AudioInput::Pcm(packet.to_vec())).await.is_err() {
                    return;
                }
            }
            let _ = input_tx.send(AudioInput::End).await;
        });
        let pipeline = tokio::spawn(async move {
            run_utterance(
                input_rx,
                event_tx,
                &mut vad,
                &mut stt,
                &mut TestRouter,
                &mut tts,
            )
            .await
        });
        let mut saw_transcript = false;
        let mut saw_audio = false;
        while let Some(event) = event_rx.recv().await {
            match event {
                PipelineEvent::Transcript(text) => {
                    assert!(!text.trim().is_empty());
                    saw_transcript = true;
                }
                PipelineEvent::Audio(audio) => {
                    let reader = hound::WavReader::new(Cursor::new(audio)).unwrap();
                    assert_eq!(reader.spec().channels, 1);
                    assert!(reader.duration() > 0);
                    saw_audio = true;
                }
                PipelineEvent::NoSpeech => panic!("VAD did not detect the bundled speech"),
                _ => {}
            }
        }
        producer.await.unwrap();
        pipeline.await.unwrap().unwrap();
        assert!(saw_transcript && saw_audio);
    }

    #[test]
    fn wav_round_trip_and_clipping() {
        let wav = write_wav(SAMPLE_RATE, &[-2.0, -0.5, 0.0, 0.5, 2.0]).unwrap();
        let samples = read_wav(&wav).unwrap();
        assert_eq!(samples, vec![-1.0, -0.5, 0.0, 0.5, 32767.0 / 32768.0]);
    }

    #[test]
    fn rejects_wrong_format_and_bad_audio() {
        let wav = write_wav(24_000, &[0.0]).unwrap();
        assert!(read_wav(&wav).is_err());
        assert!(read_wav(b"not a wav").is_err());
        let mut wav = write_wav(SAMPLE_RATE, &[0.0, 0.1]).unwrap();
        wav.pop();
        assert!(read_wav(&wav).is_err());
        assert!(write_wav(0, &[0.0]).is_err());
        assert!(write_wav(SAMPLE_RATE, &[f32::NAN]).is_err());
    }

    #[test]
    fn rejects_missing_models_and_nul_strings() {
        assert!(model_file(Path::new("nonexistent-voice-model.onnx"), "model").is_err());
        assert!(checked_string("hello\0world", "text").is_err());
    }

    #[tokio::test]
    async fn loading_missing_model_files_returns_errors() {
        let missing = PathBuf::from("nonexistent-voice-model.onnx");
        assert!(SherpaVad::load(missing.clone()).await.is_err());
        assert!(SherpaStt::load(WhisperModel {
            encoder: missing.clone(),
            decoder: missing.clone(),
            tokens: missing.clone(),
            language: "en".into(),
        })
        .await
        .is_err());
        assert!(SherpaTts::load(PiperModel {
            model: missing.clone(),
            tokens: missing.clone(),
            espeak_data: missing,
        })
        .await
        .is_err());
    }
}
