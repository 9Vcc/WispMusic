//! Type-erased decoders for the engine's audio thread.

use std::io::{self, IoSliceMut, Read, Seek, SeekFrom};
use std::time::Duration;

use rodio::Source;
use rodio::decoder::DecoderBuilder;
use rodio::source::SeekError;
use symphonia::core::codecs::audio::AudioCodecParameters;
use symphonia::core::codecs::audio::well_known::{
    CODEC_ID_AAC, CODEC_ID_ALAC, CODEC_ID_FLAC, CODEC_ID_MP3, CODEC_ID_OPUS, CODEC_ID_PCM_MULAW,
    CODEC_ID_PCM_S32LE, CODEC_ID_VORBIS,
};

use crate::aac::Aac;
use crate::audio::Trimmed;
use crate::opus::Opus;

/// A provider reader behind one type, so every decoder is compiled in this crate.
pub struct Media(Box<dyn Readable>);

trait Readable: Read + Seek + Send + Sync {}
impl<T: Read + Seek + Send + Sync> Readable for T {}

impl Media {
    pub fn new(reader: impl Read + Seek + Send + Sync + 'static) -> Self {
        Self(Box::new(reader))
    }
}

impl Read for Media {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }

    fn read_vectored(&mut self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        self.0.read_vectored(bufs)
    }

    fn read_to_end(&mut self, buf: &mut Vec<u8>) -> io::Result<usize> {
        self.0.read_to_end(buf)
    }

    fn read_to_string(&mut self, buf: &mut String) -> io::Result<usize> {
        self.0.read_to_string(buf)
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        self.0.read_exact(buf)
    }
}

/// A rodio decoder builder with Wisp's own AAC and Opus decoders in place of the ones rodio
/// brings. Every track a provider decodes is opened through it.
pub fn builder() -> DecoderBuilder<Media> {
    rodio::Decoder::builder()
        .with_symphonia_decoder::<Aac>()
        .with_symphonia_decoder::<Opus>()
}

impl Seek for Media {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.0.seek(pos)
    }

    fn stream_position(&mut self) -> io::Result<u64> {
        self.0.stream_position()
    }

    fn seek_relative(&mut self, offset: i64) -> io::Result<()> {
        self.0.seek_relative(offset)
    }
}

/// The codec a stream is in, with the bits per sample of a lossless one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    Flac { depth: u8 },
    Alac { depth: u8 },
    Pcm { depth: u8 },
    Aac,
    Vorbis,
    Mp3,
    Opus,
}

impl Codec {
    /// The codec a decoder was opened for. `None` for one not listed here, and for a lossless
    /// stream that does not say its bit depth.
    fn of(params: &AudioCodecParameters) -> Option<Self> {
        let depth = || u8::try_from(params.bits_per_coded_sample.or(params.bits_per_sample)?).ok();
        Some(match params.codec {
            CODEC_ID_FLAC => Self::Flac { depth: depth()? },
            // only the cookie an ALAC stream opens with names its depth, in its sixth byte
            CODEC_ID_ALAC => Self::Alac {
                depth: *params.extra_data.as_deref()?.get(5)?,
            },
            CODEC_ID_AAC => Self::Aac,
            CODEC_ID_VORBIS => Self::Vorbis,
            CODEC_ID_MP3 => Self::Mp3,
            CODEC_ID_OPUS => Self::Opus,
            codec if (CODEC_ID_PCM_S32LE..=CODEC_ID_PCM_MULAW).contains(&codec) => {
                Self::Pcm { depth: depth()? }
            }
            _ => return None,
        })
    }
}

/// A decoder as the engine plays it.
pub struct Decoded {
    inner: Inner,
    codec: Option<Codec>,
}

enum Inner {
    Whole(rodio::Decoder<'static, Media>),
    Trimmed(Trimmed<rodio::Decoder<'static, Media>>),
    Wrapped(Box<dyn Erased>),
}

trait Erased: Source<Item = f32> + Send {}
impl<T: Source<Item = f32> + Send + 'static> Erased for T {}

impl Decoded {
    /// Every sample `decoder` yields.
    pub fn new(decoder: rodio::Decoder<'static, Media>) -> Self {
        Self {
            codec: decoder.codec_params().and_then(Codec::of),
            inner: Inner::Whole(decoder),
        }
    }

    /// The samples of `decoder` from `skip` on, and only the `take` that follow when given.
    pub fn trimmed(
        decoder: rodio::Decoder<'static, Media>,
        skip: Duration,
        take: Option<Duration>,
    ) -> Self {
        Self {
            codec: decoder.codec_params().and_then(Codec::of),
            inner: Inner::Trimmed(Trimmed::new(decoder, skip, take)),
        }
    }

    /// A provider-specific source wrapper, such as Wisp's seamless speed control.
    pub fn wrapped(source: impl Source<Item = f32> + Send + 'static) -> Self {
        Self {
            inner: Inner::Wrapped(Box::new(source)),
            codec: None,
        }
    }

    /// The codec the stream itself turned out to be in, when it is one Wisp names.
    pub fn codec(&self) -> Option<Codec> {
        self.codec
    }

    pub fn channels(&self) -> u16 {
        match &self.inner {
            Inner::Whole(decoder) => decoder.channels().get(),
            Inner::Trimmed(trimmed) => trimmed.channels().get(),
            Inner::Wrapped(source) => source.channels().get(),
        }
    }

    pub fn sample_rate(&self) -> u32 {
        match &self.inner {
            Inner::Whole(decoder) => decoder.sample_rate().get(),
            Inner::Trimmed(trimmed) => trimmed.sample_rate().get(),
            Inner::Wrapped(source) => source.sample_rate().get(),
        }
    }

    pub fn try_seek(&mut self, position: Duration) -> Result<(), SeekError> {
        match &mut self.inner {
            Inner::Whole(decoder) => decoder.try_seek(position),
            Inner::Trimmed(trimmed) => trimmed.try_seek(position),
            Inner::Wrapped(source) => source.try_seek(position),
        }
    }

    /// Pulls up to `wanted` samples onto the end of `samples`, each multiplied by `gain`.
    pub fn read(&mut self, wanted: usize, gain: f32, samples: Vec<f32>) -> Vec<f32> {
        match &mut self.inner {
            Inner::Whole(decoder) => fill(decoder, wanted, gain, samples),
            Inner::Trimmed(trimmed) => fill(trimmed, wanted, gain, samples),
            Inner::Wrapped(source) => fill(&mut **source, wanted, gain, samples),
        }
    }
}

impl Iterator for Decoded {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.inner {
            Inner::Whole(decoder) => decoder.next(),
            Inner::Trimmed(trimmed) => trimmed.next(),
            Inner::Wrapped(source) => source.next(),
        }
    }
}

impl Source for Decoded {
    fn current_span_len(&self) -> Option<usize> {
        match &self.inner {
            Inner::Whole(decoder) => decoder.current_span_len(),
            Inner::Trimmed(trimmed) => trimmed.current_span_len(),
            Inner::Wrapped(source) => source.current_span_len(),
        }
    }

    fn total_duration(&self) -> Option<Duration> {
        match &self.inner {
            Inner::Whole(decoder) => decoder.total_duration(),
            Inner::Trimmed(trimmed) => trimmed.total_duration(),
            Inner::Wrapped(source) => source.total_duration(),
        }
    }

    fn channels(&self) -> rodio::ChannelCount {
        rodio::ChannelCount::new(Decoded::channels(self)).expect("decoder channel count is nonzero")
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        rodio::SampleRate::new(Decoded::sample_rate(self)).expect("decoder sample rate is nonzero")
    }

    fn try_seek(&mut self, position: Duration) -> Result<(), SeekError> {
        Decoded::try_seek(self, position)
    }
}

fn fill(
    source: &mut (impl Source<Item = f32> + ?Sized),
    wanted: usize,
    gain: f32,
    mut samples: Vec<f32>,
) -> Vec<f32> {
    for _ in 0..wanted {
        let Some(sample) = source.next() else {
            break;
        };
        samples.push(sample * gain);
    }
    samples
}

#[cfg(test)]
mod tests {
    use symphonia::core::codecs::audio::well_known::CODEC_ID_PCM_S24LE;

    use super::*;

    #[test]
    fn a_lossless_codec_comes_with_its_bit_depth() {
        let mut alac = AudioCodecParameters::new();
        alac.for_codec(CODEC_ID_ALAC);
        assert_eq!(Codec::of(&alac), None, "no cookie");
        let cookie = [0, 0, 16, 0, 0, 24, 40, 10, 14, 2, 0, 255];
        alac.with_extra_data(Box::new(cookie));
        assert_eq!(Codec::of(&alac), Some(Codec::Alac { depth: 24 }));

        let mut pcm = AudioCodecParameters::new();
        pcm.for_codec(CODEC_ID_PCM_S24LE).with_bits_per_sample(24);
        assert_eq!(Codec::of(&pcm), Some(Codec::Pcm { depth: 24 }));
    }
}
