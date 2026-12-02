//! 原生变调阶段：0 半音完全旁路，非 0 时用 vendored SoundTouch 只改 pitch。
//!
//! 控制面复用 Vtun 的命名管道（`SHIFT n`）：Windows 下由一次性后台线程接入，
//! 断线自动归零并重连。所有引擎共享 [`PitchControl::global`]。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use rodio::{Source, source::SeekError};
use soundtouch_rs::{InterpolationAlgorithm, SoundTouch, SoundTouchPreset};

const FEED_FRAMES: usize = 4096;
const MAX_SEMITONES: i32 = 12;
const PIPE_NAME: &str = r"\\.\pipe\vtun-kugou-pitch";

/// 跨线程半音/人声消除控制：命令线程/管道线程写，音频线程在下一个块边界读取。
#[derive(Clone, Debug, Default)]
pub struct PitchControl {
    semitones: Arc<AtomicI32>,
    vocals: Arc<AtomicI32>,
}

impl PitchControl {
    pub fn request(&self, semitones: i32) {
        self.semitones.store(
            semitones.clamp(-MAX_SEMITONES, MAX_SEMITONES),
            Ordering::Release,
        );
    }

    pub fn get(&self) -> i32 {
        self.semitones.load(Ordering::Acquire)
    }

    /// 人声消除强度 0–100；0 表示完全旁路。
    pub fn vocals(&self) -> i32 {
        self.vocals.load(Ordering::Acquire)
    }

    pub fn request_vocals(&self, level: i32) {
        self.vocals.store(level.clamp(0, 100), Ordering::Release);
    }

    /// 全进程共享的控制面；首次创建时启动 Vtun 管道接入（仅 Windows）。
    pub fn global() -> PitchControl {
        static GLOBAL: LazyLock<PitchControl> = LazyLock::new(|| {
            let control = PitchControl::default();
            spawn_pipe_bridge(control.clone());
            control
        });
        GLOBAL.clone()
    }
}

/// 把解码样本按帧喂给 SoundTouch，只改 pitch；0 半音时直接透传 inner。
pub struct PitchSource<S> {
    inner: S,
    control: PitchControl,
    engine: Option<SoundTouch>,
    semitones: i32,
    channels: usize,
    rate: u32,
    input_planar: Vec<Vec<f32>>,
    output_planar: Vec<Vec<f32>>,
    pending_out: VecDeque<f32>,
    drained: bool,
}

impl<S> PitchSource<S>
where
    S: Source<Item = f32>,
{
    pub fn new(inner: S, control: PitchControl) -> Self {
        let channels = inner.channels().get().max(1) as usize;
        let rate = inner.sample_rate().get().max(1);
        let semitones = control.get();
        let mut source = Self {
            inner,
            control,
            engine: None,
            semitones: 0,
            channels,
            rate,
            input_planar: vec![Vec::with_capacity(FEED_FRAMES); channels],
            // receive_samples 按切片长度写入，缓冲必须保持固定长度
            output_planar: vec![vec![0.0; FEED_FRAMES]; channels],
            pending_out: VecDeque::new(),
            drained: false,
        };
        if semitones != 0 {
            source.apply_semitones(semitones);
        }
        source
    }

    fn build_engine(&self, semitones: i32) -> Option<SoundTouch> {
        SoundTouch::builder(self.channels, self.rate as usize)
            .tempo(1.0)
            .pitch_semi_tones(semitones as f64)
            .rate(1.0)
            .preset(SoundTouchPreset::Music)
            .interpolation_algo(InterpolationAlgorithm::Shannon)
            .build()
            .ok()
    }

    fn apply_semitones(&mut self, semitones: i32) {
        let semitones = semitones.clamp(-MAX_SEMITONES, MAX_SEMITONES);
        if semitones == self.semitones && self.engine.is_some() == (semitones != 0) {
            return;
        }
        self.semitones = semitones;
        if semitones == 0 {
            self.engine = None;
        } else if self.engine.is_none() {
            self.engine = self.build_engine(semitones);
        } else if let Some(engine) = self.engine.as_mut() {
            let guard = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                engine.set_pitch_semi_tones(semitones as f64);
                let _ = engine.clear();
            }));
            if guard.is_err() {
                log::warn!("pitch: soundtouch rejected {semitones} semitones, rebuilding");
                self.engine = self.build_engine(semitones);
            }
        }
        self.pending_out.clear();
        self.drained = false;
    }

    fn check_format(&mut self) {
        let channels = self.inner.channels().get().max(1) as usize;
        let rate = self.inner.sample_rate().get().max(1);
        if channels == self.channels && rate == self.rate {
            return;
        }
        self.channels = channels;
        self.rate = rate;
        self.input_planar = vec![Vec::with_capacity(FEED_FRAMES); channels];
        self.output_planar = vec![vec![0.0; FEED_FRAMES]; channels];
        self.pending_out.clear();
        self.engine = if self.semitones != 0 {
            self.build_engine(self.semitones)
        } else {
            None
        };
        self.drained = false;
    }

    fn receive_into_pending(&mut self) -> bool {
        let Some(engine) = self.engine.as_mut() else {
            return false;
        };
        let mut any = false;
        while let Ok(frames) = engine.receive_samples(&mut self.output_planar) {
            if frames == 0 {
                break;
            }
            any = true;
            for index in 0..frames {
                for channel in 0..self.channels {
                    let sample = self.output_planar[channel][index].clamp(-1., 1.);
                    self.pending_out.push_back(sample);
                }
            }
        }
        any
    }


    fn process_chunk(&mut self) {
        self.check_format();
        for channel in self.input_planar.iter_mut() {
            channel.clear();
        }
        let mut frames = 0usize;
        let mut frame = Vec::with_capacity(self.channels);
        while frames < FEED_FRAMES {
            frame.clear();
            for _ in 0..self.channels {
                match self.inner.next() {
                    Some(sample) => frame.push(sample),
                    None => break,
                }
            }
            if frame.len() < self.channels {
                break;
            }
            for (channel, sample) in frame.iter().take(self.channels).enumerate() {
                self.input_planar[channel].push(*sample);
            }
            frames += 1;
        }
        if frames == 0 {
            if let Some(engine) = self.engine.as_mut() {
                let _ = engine.flush();
            }
            self.receive_into_pending();
            self.drained = true;
            return;
        }
        let pushed = match self.engine.as_mut() {
            Some(engine) => engine.put_samples(&self.input_planar).is_ok(),
            None => false,
        };
        if !pushed {
            self.drained = true;
            return;
        }
        let produced = self.receive_into_pending();
        if !produced && frames < FEED_FRAMES {
            if let Some(engine) = self.engine.as_mut() {
                let _ = engine.flush();
            }
            self.receive_into_pending();
            self.drained = true;
        }
    }
}

impl<S> Iterator for PitchSource<S>
where
    S: Source<Item = f32>,
{
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        loop {
            if let Some(sample) = self.pending_out.pop_front() {
                return Some(sample);
            }
            if self.drained {
                return None;
            }
            self.check_format();
            self.apply_semitones(self.control.get());
            // 0 半音（或引擎不可用）时逐样本直通，保持格式变化与队列的原始时序
            if self.engine.is_none() {
                return self.inner.next();
            }
            self.process_chunk();
        }
    }
}

impl<S> Source for PitchSource<S>
where
    S: Source<Item = f32>,
{
    fn current_span_len(&self) -> Option<usize> {
        Some(self.pending_out.len())
    }

    fn channels(&self) -> rodio::ChannelCount {
        self.inner.channels()
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let result = self.inner.try_seek(pos);
        if let Some(engine) = self.engine.as_mut() {
            let _ = engine.clear();
        }
        self.pending_out.clear();
        self.drained = false;
        result
    }
}

#[cfg(windows)]
fn spawn_pipe_bridge(control: PitchControl) {
    use std::ffi::c_void;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const INVALID_HANDLE: *mut c_void = -1isize as *mut c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn WaitNamedPipeW(name: *const u16, timeout: u32) -> i32;
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *mut c_void,
            creation: u32,
            flags: u32,
            template: *mut c_void,
        ) -> *mut c_void;
        fn ReadFile(
            handle: *mut c_void,
            buffer: *mut u8,
            size: u32,
            read: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    let spawned = std::thread::Builder::new()
        .name("vtun-pitch-pipe".to_owned())
        .spawn(move || {
            log::info!("pitch: 控制管道线程已启动");
            let name: Vec<u16> = PIPE_NAME.encode_utf16().chain(std::iter::once(0)).collect();
            let mut buffer = [0u8; 256];
            let mut pending: Vec<u8> = Vec::new();
            loop {
                let handle = unsafe {
                    let _ = WaitNamedPipeW(name.as_ptr(), 500);
                    CreateFileW(
                        name.as_ptr(),
                        GENERIC_READ | GENERIC_WRITE,
                        0,
                        std::ptr::null_mut(),
                        OPEN_EXISTING,
                        0,
                        std::ptr::null_mut(),
                    )
                };
                if handle == INVALID_HANDLE {
                    control.request(0);
                    control.request_vocals(0);
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
                log::info!("pitch: 已连接 Vtun 控制管道");
                loop {
                    let mut read = 0u32;
                    let ok = unsafe {
                        ReadFile(
                            handle,
                            buffer.as_mut_ptr(),
                            buffer.len() as u32,
                            &mut read,
                            std::ptr::null_mut(),
                        )
                    };
                    if ok == 0 || read == 0 {
                        break;
                    }
                    pending.extend_from_slice(&buffer[..read as usize]);
                    while let Some(position) = pending.iter().position(|byte| *byte == b'\n') {
                        let line = String::from_utf8_lossy(&pending[..position]).trim().to_owned();
                        pending.drain(..=position);
                        if let Some(rest) = line.strip_prefix("SHIFT ")
                            && let Ok(value) = rest.trim().parse::<i32>()
                        {
                            control.request(value);
                        }
                        if let Some(rest) = line.strip_prefix("VOCALS ")
                            && let Ok(value) = rest.trim().parse::<i32>()
                        {
                            let level = value.clamp(0, 100);
                            if control.vocals() != level {
                                control.request_vocals(level);
                                log::info!("pitch: VOCALS {level}");
                            }
                        }
                    }
                    if pending.len() > 4096 {
                        pending.clear();
                    }
                }
                unsafe { CloseHandle(handle) };
                log::info!("pitch: 控制管道断开");
                control.request(0);
                control.request_vocals(0);
                std::thread::sleep(Duration::from_millis(500));
            }
        });
    if let Err(error) = spawned {
        log::warn!("pitch: cannot spawn the Vtun pipe bridge: {error}");
    }
}

#[cfg(not(windows))]
fn spawn_pipe_bridge(_control: PitchControl) {}

#[cfg(test)]
mod tests {
    use super::*;

    struct Sine {
        at: usize,
        rate: u32,
        total: usize,
    }

    impl Iterator for Sine {
        type Item = f32;
        fn next(&mut self) -> Option<f32> {
            if self.at >= self.total {
                return None;
            }
            let value =
                (2. * std::f64::consts::PI * 440. * self.at as f64 / self.rate as f64).sin() as f32;
            self.at += 1;
            Some(value)
        }
    }

    impl Source for Sine {
        fn current_span_len(&self) -> Option<usize> {
            Some(self.total - self.at)
        }
        fn channels(&self) -> rodio::ChannelCount {
            std::num::NonZero::new(1).unwrap()
        }
        fn sample_rate(&self) -> rodio::SampleRate {
            std::num::NonZero::new(self.rate).unwrap()
        }
        fn total_duration(&self) -> Option<Duration> {
            None
        }
    }

    fn frequency(samples: &[f32], rate: u32) -> f32 {
        let crossings = samples
            .windows(2)
            .filter(|pair| pair[0] <= 0.0 && pair[1] > 0.0)
            .count();
        crossings as f32 * rate as f32 / samples.len() as f32
    }

    #[test]
    fn zero_semitones_is_a_true_bypass() {
        let rate = 44_100;
        let input: Vec<f32> = Sine {
            at: 0,
            rate,
            total: rate as usize / 2,
        }
        .collect();
        let control = PitchControl::default();
        let source = PitchSource::new(
            Sine {
                at: 0,
                rate,
                total: input.len(),
            },
            control,
        );
        let output: Vec<f32> = source.collect();
        assert_eq!(output.len(), input.len());
        assert!(output.iter().zip(&input).all(|(a, b)| a == b));
    }

    #[test]
    fn pitch_shift_moves_the_sine_up_and_down() {
        let rate = 44_100u32;
        for (semitones, expected) in [(2, 493.88f32), (-2, 392.00)] {
            let control = PitchControl::default();
            control.request(semitones);
            let source = PitchSource::new(
                Sine {
                    at: 0,
                    rate,
                    total: rate as usize * 3,
                },
                control,
            );
            let output: Vec<f32> = source.collect();
            let skip = rate as usize / 2;
            let window = &output[skip..(skip + rate as usize).min(output.len())];
            let measured = frequency(window, rate);
            assert!(
                (measured - expected).abs() < 10.0,
                "{semitones} semitones measured {measured}"
            );
        }
    }
}