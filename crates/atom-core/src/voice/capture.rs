use anyhow::{bail, Result};
use std::collections::VecDeque;

use super::Vad;

const WINDOW_SAMPLES: usize = 512;
const SAMPLE_RATE: usize = 16_000;
const PRE_ROLL_WINDOWS: usize = 16;
const SILENCE_SAMPLES: usize = SAMPLE_RATE * 7 / 10;
const NO_SPEECH_SAMPLES: usize = SAMPLE_RATE * 10;
const MAX_SAMPLES: usize = SAMPLE_RATE * 30;
const MAX_PACKET_BYTES: usize = 64 * 1024;

/// Result of feeding 16 kHz, mono, signed 16-bit little-endian PCM to a capture.
#[derive(Debug, PartialEq, Eq)]
pub enum CaptureResult {
    Pending,
    Complete(Vec<i16>),
    NoSpeech,
}

/// A bounded utterance buffer. Create a separate capture and VAD for each stream.
pub struct UtteranceCapture {
    pending: Vec<u8>,
    pre_roll: VecDeque<Vec<i16>>,
    samples: Vec<i16>,
    total_samples: usize,
    silence_samples: usize,
    speaking: bool,
    finished: bool,
}

impl Default for UtteranceCapture {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
            pre_roll: VecDeque::new(),
            samples: Vec::new(),
            total_samples: 0,
            silence_samples: 0,
            speaking: false,
            finished: false,
        }
    }
}

impl UtteranceCapture {
    pub async fn push(&mut self, pcm: &[u8], vad: &mut impl Vad) -> Result<CaptureResult> {
        if self.finished {
            bail!("voice capture is already finished");
        }
        if pcm.len() > MAX_PACKET_BYTES {
            bail!("voice audio packet is too large");
        }
        self.pending.extend_from_slice(pcm);
        while self.pending.len() >= WINDOW_SAMPLES * 2 {
            let window: Vec<i16> = self.pending.drain(..WINDOW_SAMPLES * 2)
                .collect::<Vec<_>>().chunks_exact(2)
                .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            let detected = vad.is_speech(&window).await?;
            self.total_samples += window.len();
            if self.speaking {
                self.samples.extend_from_slice(&window);
                self.silence_samples = if detected { 0 } else { self.silence_samples + window.len() };
            } else {
                self.pre_roll.push_back(window);
                if self.pre_roll.len() > PRE_ROLL_WINDOWS {
                    self.pre_roll.pop_front();
                }
                if detected {
                    self.speaking = true;
                    for prior in self.pre_roll.drain(..) {
                        self.samples.extend(prior);
                    }
                }
            }
            if self.speaking && (self.silence_samples >= SILENCE_SAMPLES || self.total_samples >= MAX_SAMPLES) {
                self.finished = true;
                return Ok(CaptureResult::Complete(std::mem::take(&mut self.samples)));
            }
            if !self.speaking && self.total_samples >= NO_SPEECH_SAMPLES {
                self.finished = true;
                return Ok(CaptureResult::NoSpeech);
            }
        }
        Ok(CaptureResult::Pending)
    }

    pub fn finish(&mut self) -> Result<CaptureResult> {
        if self.finished {
            bail!("voice capture is already finished");
        }
        if self.pending.len() % 2 != 0 {
            bail!("voice audio ended with an incomplete PCM sample");
        }
        self.finished = true;
        if !self.speaking {
            return Ok(CaptureResult::NoSpeech);
        }
        self.samples.extend(self.pending.chunks_exact(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]])));
        Ok(CaptureResult::Complete(std::mem::take(&mut self.samples)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestVad;

    #[async_trait::async_trait]
    impl Vad for TestVad {
        async fn is_speech(&mut self, samples: &[i16]) -> Result<bool> {
            Ok(samples.iter().any(|sample| *sample != 0))
        }
    }

    fn pcm(sample: i16, count: usize) -> Vec<u8> {
        std::iter::repeat_n(sample.to_le_bytes(), count).flatten().collect()
    }

    #[tokio::test]
    async fn ends_after_silence_and_preserves_pre_roll_across_fragmented_packets() {
        let mut capture = UtteranceCapture::default();
        let mut vad = TestVad;
        let mut input = pcm(0, WINDOW_SAMPLES * 2);
        input.extend(pcm(42, WINDOW_SAMPLES));
        input.extend(pcm(0, WINDOW_SAMPLES * 22));
        assert_eq!(capture.push(&input[..333], &mut vad).await.unwrap(), CaptureResult::Pending);
        let CaptureResult::Complete(samples) = capture.push(&input[333..], &mut vad).await.unwrap() else {
            panic!("expected an utterance");
        };
        assert_eq!(&samples[..WINDOW_SAMPLES * 2], vec![0; WINDOW_SAMPLES * 2]);
        assert_eq!(&samples[WINDOW_SAMPLES * 2..WINDOW_SAMPLES * 3], vec![42; WINDOW_SAMPLES]);
        assert!(capture.push(&[], &mut vad).await.is_err());
    }

    #[tokio::test]
    async fn stops_waiting_after_ten_seconds_without_speech() {
        let mut capture = UtteranceCapture::default();
        let mut vad = TestVad;
        let silence = pcm(0, WINDOW_SAMPLES);
        for _ in 0..(NO_SPEECH_SAMPLES / WINDOW_SAMPLES) {
            assert_eq!(capture.push(&silence, &mut vad).await.unwrap(), CaptureResult::Pending);
        }
        assert_eq!(capture.push(&silence, &mut vad).await.unwrap(), CaptureResult::NoSpeech);
    }

    #[tokio::test]
    async fn bounds_continuous_speech_and_pre_roll() {
        let mut capture = UtteranceCapture::default();
        let mut vad = TestVad;
        let silence = pcm(0, WINDOW_SAMPLES);
        for _ in 0..(PRE_ROLL_WINDOWS + 5) {
            assert_eq!(capture.push(&silence, &mut vad).await.unwrap(), CaptureResult::Pending);
        }
        let speech = pcm(1, WINDOW_SAMPLES);
        loop {
            match capture.push(&speech, &mut vad).await.unwrap() {
                CaptureResult::Pending => {}
                CaptureResult::Complete(samples) => {
                    assert_eq!(&samples[..(PRE_ROLL_WINDOWS - 1) * WINDOW_SAMPLES],
                        vec![0; (PRE_ROLL_WINDOWS - 1) * WINDOW_SAMPLES]);
                    assert!(samples.len() <= MAX_SAMPLES + WINDOW_SAMPLES);
                    break;
                }
                CaptureResult::NoSpeech => panic!("expected speech"),
            }
        }
    }

    #[tokio::test]
    async fn end_of_stream_preserves_partial_window_and_rejects_bad_pcm() {
        let mut capture = UtteranceCapture::default();
        assert_eq!(capture.push(&pcm(1, WINDOW_SAMPLES + 3), &mut TestVad).await.unwrap(), CaptureResult::Pending);
        let CaptureResult::Complete(samples) = capture.finish().unwrap() else { panic!("expected audio"); };
        assert_eq!(samples.len(), WINDOW_SAMPLES + 3);
        let mut capture = UtteranceCapture::default();
        capture.push(&[1], &mut TestVad).await.unwrap();
        assert!(capture.finish().is_err());
        assert!(capture.push(&vec![0; MAX_PACKET_BYTES + 1], &mut TestVad).await.is_err());
    }
}
