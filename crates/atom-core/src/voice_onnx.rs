//! In-process CPU speech engines using ONNX Runtime.

use std::{
    io::Cursor,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
};

use anyhow::{bail, ensure, Context, Result};
use ort::{session::Session, value::Tensor};
use serde::Deserialize;
use text_to_phonemes::{G2p, PhonemeIdMap};
use transcribe_rs::{
    onnx::{parakeet::ParakeetModel, Quantization},
    vad::SileroVad,
};

use crate::voice::{Stt, Tts, Vad};

const SAMPLE_RATE: u32 = 16_000;
const MAX_WAV_BYTES: usize = 64 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 8192;
const MAX_TTS_SAMPLES: usize = 16_000_000;
const VAD_FRAME: usize = 480;
static RUNTIME_PATH: OnceLock<PathBuf> = OnceLock::new();
static RUNTIME_INIT: Mutex<()> = Mutex::new(());

/// An explicit path takes precedence over the runtime packaged with the app.
pub fn runtime_path(configured: &str) -> Result<PathBuf> {
    if !configured.trim().is_empty() {
        return Ok(PathBuf::from(configured));
    }
    #[cfg(target_os = "android")]
    {
        return Ok(crate::android::native_lib_dir()
            .context("Android native library directory is not initialized")?
            .join("libonnxruntime.so"));
    }
    #[cfg(target_os = "windows")]
    {
        let exe = std::env::current_exe().context("locate application executable")?;
        return Ok(exe.parent().context("application executable has no directory")?.join("onnxruntime.dll"));
    }
    #[cfg(target_os = "macos")]
    {
        let exe = std::env::current_exe().context("locate application executable")?;
        return Ok(exe.parent().context("application executable has no directory")?
            .join("..").join("Frameworks").join("libonnxruntime.dylib"));
    }
    #[cfg(all(unix, not(any(target_os = "android", target_os = "macos"))))]
    {
        Ok(PathBuf::from("/").join("usr").join("lib").join("atom").join("libonnxruntime.so"))
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        bail!("no bundled ONNX Runtime location for this platform")
    }
}

/// Load the runtime before any model is constructed.
pub fn initialize_runtime(path: &std::path::Path) -> Result<()> {
    let path = std::fs::canonicalize(path).context("locate ONNX Runtime library")?;
    let _guard = RUNTIME_INIT
        .lock()
        .map_err(|_| anyhow::anyhow!("ONNX Runtime initialization lock poisoned"))?;
    if let Some(loaded) = RUNTIME_PATH.get() {
        ensure!(
            loaded == &path,
            "a different ONNX Runtime is already loaded; restart to change it"
        );
        return Ok(());
    }
    // ort's dynamic-loader error path can recursively initialize itself; check
    // the library and API before entering that loader.
    let library =
        unsafe { libloading::Library::new(&path) }.context("open ONNX Runtime library")?;
    let get_base = unsafe {
        library.get::<unsafe extern "system" fn() -> *const ort::sys::OrtApiBase>(b"OrtGetApiBase")
    }
    .context("ONNX Runtime library has no API entry point")?;
    let base = unsafe { get_base() };
    ensure!(!base.is_null(), "ONNX Runtime returned no API base");
    let version = unsafe { ((*base).GetVersionString)() };
    ensure!(!version.is_null(), "ONNX Runtime returned no version");
    let version = unsafe { std::ffi::CStr::from_ptr(version) }.to_string_lossy();
    let minor = version
        .split('.')
        .nth(1)
        .and_then(|part| part.parse::<u32>().ok())
        .unwrap_or(0);
    ensure!(
        minor >= ort::MINOR_VERSION,
        "ONNX Runtime {version} is too old"
    );
    let api = unsafe { ((*base).GetApi)(ort::sys::ORT_API_VERSION) };
    ensure!(
        !api.is_null(),
        "ONNX Runtime does not support the required API version"
    );
    ensure!(
        ort::init_from(&path)
            .context("load ONNX Runtime library")?
            .commit(),
        "ONNX Runtime was initialized elsewhere; restart before enabling voice"
    );
    RUNTIME_PATH
        .set(path)
        .map_err(|_| anyhow::anyhow!("ONNX Runtime was initialized concurrently"))?;
    Ok(())
}

fn require_runtime() -> Result<()> {
    ensure!(
        RUNTIME_PATH.get().is_some(),
        "initialize ONNX Runtime before loading voice models"
    );
    Ok(())
}

pub struct OnnxVad {
    inner: Arc<Mutex<VadState>>,
}

struct VadState {
    model: SileroVad,
    pending: Vec<f32>,
}

#[derive(Clone)]
pub struct OnnxStt(Arc<Mutex<ParakeetModel>>);

#[derive(Clone)]
pub struct OnnxTts(Arc<Mutex<Piper>>);

struct Piper {
    session: Session,
    phonemes: PhonemeIdMap,
    g2p: G2p,
    sample_rate: u32,
    scales: [f32; 3],
    speakers: u32,
}

#[derive(Deserialize)]
struct VoiceMetadata {
    audio: VoiceAudio,
    inference: VoiceInference,
    num_speakers: u32,
    language: VoiceLanguage,
}

#[derive(Deserialize)]
struct VoiceAudio {
    sample_rate: u32,
}

#[derive(Deserialize)]
struct VoiceInference {
    noise_scale: f32,
    length_scale: f32,
    noise_w: f32,
}

#[derive(Deserialize)]
struct VoiceLanguage {
    code: String,
}

fn lock<T>(inner: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>> {
    inner
        .lock()
        .map_err(|_| anyhow::anyhow!("voice engine lock poisoned"))
}

impl OnnxVad {
    pub async fn load(path: PathBuf) -> Result<Self> {
        require_runtime()?;
        tokio::task::spawn_blocking(move || {
            let model = SileroVad::new(&path, 0.3).context("load Silero VAD")?;
            Ok(Self {
                inner: Arc::new(Mutex::new(VadState {
                    model,
                    pending: Vec::new(),
                })),
            })
        })
        .await
        .context("VAD loading task failed")?
    }
}

impl OnnxStt {
    pub async fn load(path: PathBuf) -> Result<Self> {
        require_runtime()?;
        tokio::task::spawn_blocking(move || {
            let model =
                ParakeetModel::load(&path, &Quantization::Int8).context("load Parakeet STT")?;
            Ok(Self(Arc::new(Mutex::new(model))))
        })
        .await
        .context("STT loading task failed")?
    }
}

impl OnnxTts {
    /// `path` is a Piper ONNX voice; its JSON config must be alongside it.
    pub async fn load(path: PathBuf) -> Result<Self> {
        require_runtime()?;
        tokio::task::spawn_blocking(move || {
            let json_path = path.with_extension("onnx.json");
            let json = std::fs::read_to_string(&json_path).context("read Piper voice config")?;
            let meta: VoiceMetadata =
                serde_json::from_str(&json).context("parse Piper voice config")?;
            ensure!(
                meta.language.code.starts_with("en_") || meta.language.code == "en",
                "this Piper engine currently supports English voices only"
            );
            ensure!(
                (8_000..=192_000).contains(&meta.audio.sample_rate),
                "invalid Piper sample rate"
            );
            ensure!(meta.num_speakers > 0, "Piper voice has no speakers");
            let phonemes = text_to_phonemes::phoneme_id_map_from_config(&json)
                .map_err(|error| anyhow::anyhow!("parse Piper phoneme map: {error}"))?;
            for required in ["^", "_", "$"] {
                ensure!(
                    phonemes.get(required).is_some_and(|ids| !ids.is_empty()),
                    "Piper phoneme map is missing {required}"
                );
            }
            let scales = [
                meta.inference.noise_scale,
                meta.inference.length_scale,
                meta.inference.noise_w,
            ];
            ensure!(
                scales
                    .iter()
                    .all(|value| value.is_finite() && *value >= 0.0)
                    && scales[1] > 0.0,
                "invalid Piper inference scales"
            );
            let session = Session::builder()?
                .with_intra_threads(1)
                .map_err(|error| anyhow::anyhow!("configure Piper ONNX session: {error}"))?
                .commit_from_file(&path)
                .context("load Piper ONNX voice")?;
            Ok(Self(Arc::new(Mutex::new(Piper {
                session,
                phonemes,
                g2p: G2p::new(),
                sample_rate: meta.audio.sample_rate,
                scales,
                speakers: meta.num_speakers,
            }))))
        })
        .await
        .context("TTS loading task failed")?
    }
}

#[async_trait::async_trait]
impl Vad for OnnxVad {
    async fn reset(&mut self) -> Result<()> {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            use transcribe_rs::vad::Vad as _;
            let mut state = lock(&inner)?;
            state.pending.clear();
            state.model.reset();
            Ok(())
        })
        .await
        .context("VAD reset task failed")?
    }

    async fn is_speech(&mut self, samples: &[i16]) -> Result<bool> {
        ensure!(
            samples.len() <= 512,
            "VAD accepts at most 512 samples at a time"
        );
        let samples = samples.to_vec();
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            use transcribe_rs::vad::Vad as _;
            let mut state = lock(&inner)?;
            state.pending.extend(
                samples
                    .into_iter()
                    .map(|sample| f32::from(sample) / 32768.0),
            );
            let mut speech = false;
            while state.pending.len() >= VAD_FRAME {
                let frame: Vec<_> = state.pending.drain(..VAD_FRAME).collect();
                speech |= state.model.is_speech(&frame).context("run Silero VAD")?;
            }
            Ok(speech)
        })
        .await
        .context("VAD inference task failed")?
    }
}

#[async_trait::async_trait]
impl Stt for OnnxStt {
    async fn transcribe(&mut self, wav: &[u8]) -> Result<String> {
        ensure!(wav.len() <= MAX_WAV_BYTES, "WAV exceeds size limit");
        let wav = wav.to_vec();
        let inner = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let mut reader = hound::WavReader::new(Cursor::new(wav)).context("read STT WAV")?;
            let spec = reader.spec();
            ensure!(
                spec.channels == 1
                    && spec.sample_rate == SAMPLE_RATE
                    && spec.bits_per_sample == 16
                    && spec.sample_format == hound::SampleFormat::Int,
                "STT requires mono 16 kHz 16-bit PCM WAV"
            );
            let samples: Vec<f32> = reader
                .samples::<i16>()
                .map(|sample| sample.map(|sample| f32::from(sample) / 32768.0))
                .collect::<std::result::Result<_, _>>()
                .context("decode STT WAV")?;
            ensure!(!samples.is_empty(), "STT WAV contains no samples");
            let result = lock(&inner)?
                .transcribe_with(&samples, &Default::default())
                .context("run Parakeet transcription")?;
            Ok(result.text.trim().to_owned())
        })
        .await
        .context("STT inference task failed")?
    }
}

#[async_trait::async_trait]
impl Tts for OnnxTts {
    async fn synthesize(&mut self, text: &str) -> Result<Vec<u8>> {
        ensure!(
            !text.trim().is_empty() && text.len() <= MAX_TEXT_BYTES,
            "TTS text is empty or too large"
        );
        let text = text.to_owned();
        let inner = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let mut piper = lock(&inner)?;
            let sentences = piper.g2p.sentences(&text);
            ensure!(!sentences.is_empty(), "TTS text contains no speech");
            let mut samples = Vec::new();
            for sentence in sentences {
                let ids = text_to_phonemes::to_ids(&sentence, &piper.phonemes);
                ensure!(ids.len() > 3, "Piper voice cannot pronounce the text");
                let count = ids.len();
                let input = Tensor::from_array(([1usize, count], ids))?;
                let lengths = Tensor::from_array(([1usize], vec![count as i64]))?;
                let scales = Tensor::from_array(([3usize], piper.scales.to_vec()))?;
                let output = if piper.speakers > 1 {
                    let speaker = Tensor::from_array(([1usize], vec![0i64]))?;
                    piper.session.run(ort::inputs!["input" => input, "input_lengths" => lengths,
                        "scales" => scales, "sid" => speaker])?
                } else {
                    piper.session.run(ort::inputs!["input" => input, "input_lengths" => lengths, "scales" => scales])?
                };
                let (_, audio) = output.get("output").context("Piper returned no audio")?
                    .try_extract_tensor::<f32>().context("decode Piper audio")?;
                ensure!(!audio.is_empty() && samples.len().saturating_add(audio.len()) <= MAX_TTS_SAMPLES,
                    "Piper returned empty or excessive audio");
                for sample in audio {
                    if !sample.is_finite() { bail!("Piper returned a non-finite audio sample"); }
                    samples.push((sample.clamp(-1.0, 1.0) * 32768.0)
                        .round().clamp(i16::MIN as f32, i16::MAX as f32) as i16);
                }
            }

            crate::voice::wav_bytes(piper.sample_rate, &samples)
        }).await.context("TTS inference task failed")?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_runtime_path_overrides_the_bundled_location() {
        assert_eq!(runtime_path("custom-runtime").unwrap(), PathBuf::from("custom-runtime"));
        #[cfg(not(target_os = "android"))]
        assert!(runtime_path("").unwrap().is_absolute());
    }

    #[test]
    fn invalid_runtime_paths_fail_without_loading_ort() {
        assert!(initialize_runtime(std::path::Path::new("missing-onnx-runtime")).is_err());
        assert!(initialize_runtime(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("Cargo.toml")
                .as_path()
        )
        .is_err());
    }

    #[test]
    #[ignore = "requires ZORAM_ONNX_RUNTIME to name a packaged runtime"]
    fn bundled_runtime_loads() -> Result<()> {
        let path = PathBuf::from(
            std::env::var("ZORAM_ONNX_RUNTIME").context("ZORAM_ONNX_RUNTIME is required")?,
        );
        initialize_runtime(&path)
    }

    #[tokio::test]
    #[ignore = "requires ONNX Runtime and real speech model fixtures"]
    async fn real_models_recognize_and_synthesize_speech() -> Result<()> {
        let root = PathBuf::from(
            std::env::var("ZORAM_VOICE_TEST_DIR").context("ZORAM_VOICE_TEST_DIR is required")?,
        );
        let runtime = PathBuf::from(
            std::env::var("ZORAM_ONNX_RUNTIME").context("ZORAM_ONNX_RUNTIME is required")?,
        );
        initialize_runtime(&runtime)?;
        initialize_runtime(&runtime)?;
        assert!(initialize_runtime(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("Cargo.toml")
                .as_path()
        )
        .is_err());
        assert!(OnnxVad::load(root.join("missing.onnx")).await.is_err());
        assert!(OnnxVad::load(root.join("jfk.wav")).await.is_err());
        assert!(OnnxStt::load(root.join("missing-stt")).await.is_err());
        assert!(OnnxTts::load(root.join("missing-voice.onnx"))
            .await
            .is_err());

        let mut vad = OnnxVad::load(root.join("silero_vad_v4.onnx")).await?;
        assert!(!vad.is_speech(&[0; 512]).await?);
        assert!(vad.is_speech(&[0; 513]).await.is_err());

        let recording = std::fs::read(root.join("jfk.wav"))?;
        let reader = hound::WavReader::new(Cursor::new(&recording))?;
        let samples = reader
            .into_samples::<i16>()
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut speech_frames = 0;
        for frame in samples.chunks(512) {
            speech_frames += usize::from(vad.is_speech(frame).await?);
        }
        assert!(speech_frames > 20, "VAD did not detect the recorded speech");
        vad.reset().await?;
        assert!(lock(&vad.inner)?.pending.is_empty());
        let mut first_pass = Vec::new();
        for frame in samples.chunks(512).take(100) {
            first_pass.push(vad.is_speech(frame).await?);
        }
        vad.reset().await?;
        for (frame, expected) in samples.chunks(512).take(100).zip(first_pass) {
            assert_eq!(vad.is_speech(frame).await?, expected);
        }

        let mut stt = OnnxStt::load(root.join("parakeet")).await?;
        assert!(stt.transcribe(b"not a wav").await.is_err());
        let text = stt.transcribe(&recording).await?;
        assert!(text.to_lowercase().contains("fellow americans"), "{text}");

        let mut tts = OnnxTts::load(root.join("en_US-ljspeech-medium.onnx")).await?;
        assert!(tts.synthesize("").await.is_err());
        let audio = tts.synthesize("Hello, world.").await?;
        let mut wav = hound::WavReader::new(Cursor::new(audio))?;
        assert!(wav
            .samples::<i16>()
            .any(|sample| sample.is_ok_and(|value| value != 0)));
        Ok(())
    }
}
