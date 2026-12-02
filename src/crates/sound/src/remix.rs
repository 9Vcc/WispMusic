//! 人声消除阶段：立体声块经命名管道交给 Vtun 的 x86 Remix 桥处理。
//!
//! 桥不在、断流或强度为 0 时逐样本直通；接通后输出桥处理的主混音。
//! 工作线程独占管道与阻塞 IO，音频线程只读 rtrb 环形缓冲。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use rodio::{Source, source::SeekError};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::audio::PublishedFormat;
use crate::pitch::PitchControl;

const PIPE_NAME: &str = r"\\.\pipe\vtun-remix-audio";
/// 单元测试不能依赖本机是否恰好开着 Vtun 桥，改用不存在的管道名。
fn pipe_name() -> &'static str {
    if cfg!(test) {
        r"\\.\pipe\vtun-remix-audio-test"
    } else {
        PIPE_NAME
    }
}
const MAGIC: u32 = u32::from_le_bytes(*b"RMXB");
const BLOCK_FRAMES: usize = 2048;
/// 约 0.74 秒立体声；桥每处理完一块就推入，正常不会积满。
const RING_SAMPLES: usize = 1 << 16;

struct Block {
    frames: usize,
    rate: u32,
    level: u16,
    samples: Vec<f32>,
}

struct Worker {
    tx: mpsc::Sender<Block>,
    rx: Consumer<f32>,
    connected: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

/// 在 [`crate::pitch::PitchSource`] 之前运行：先消人声，再变调。
pub(crate) struct RemixSource<S> {
    inner: S,
    control: PitchControl,
    format: PublishedFormat,
    channels: u16,
    block: Vec<f32>,
    worker: Option<Worker>,
    active: bool,
    logged_level: i32,
}

impl<S> RemixSource<S>
where
    S: Source<Item = f32>,
{
    pub(crate) fn new(inner: S, control: PitchControl, format: PublishedFormat) -> Self {
        log::info!("remix: 创建 Source");
        Self {
            inner,
            control,
            format,
            channels: 0,
            block: Vec::with_capacity(BLOCK_FRAMES * 2),
            worker: None,
            active: false,
            logged_level: -1,
        }
    }

    fn start_worker(&mut self) {
        if self.worker.is_some() {
            return;
        }
        log::info!("remix: 启动桥工作线程（{} ch）", self.channels);
        let (tx, rx_blocks) = mpsc::channel::<Block>();
        let (producer, consumer) = RingBuffer::<f32>::new(RING_SAMPLES);
        let connected = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_connected = Arc::clone(&connected);
        let worker_stop = Arc::clone(&stop);
        let spawned = std::thread::Builder::new()
            .name("vtun-remix-bridge".to_owned())
            .spawn(move || worker_main(rx_blocks, producer, worker_connected, worker_stop));
        if let Err(error) = spawned {
            log::warn!("remix: cannot spawn the Vtun bridge worker: {error}");
        }
        self.worker = Some(Worker {
            tx,
            rx: consumer,
            connected,
            stop,
        });
    }

    fn stop_worker(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.stop.store(true, Ordering::Release);
            log::info!("remix: 停止桥工作线程");
            // 丢掉发送端让工作线程退出阻塞 recv；连接随线程结束关闭，桥销毁实例。
        }
        self.active = false;
        self.block.clear();
    }
}

impl<S> Iterator for RemixSource<S>
where
    S: Source<Item = f32>,
{
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let level = self.control.vocals();
        let channels = self.format.channels();
        if level != self.logged_level || channels != self.channels {
            self.logged_level = level;
            if channels != self.channels {
                self.channels = channels;
                self.block.clear();
                self.active = false;
            }
            log::info!("remix: 强度 {level}，{channels} ch");
        }
        if channels != 2 || level == 0 {
            self.stop_worker();
            return self.inner.next();
        }
        self.start_worker();
        let worker = self.worker.as_mut().expect("worker 刚创建");
        if !worker.connected.load(Ordering::Acquire) {
            self.active = false;
            self.block.clear();
            return self.inner.next();
        }
        if !self.active {
            self.active = true;
            self.block.clear();
            // 接通过程中可能残留上一段的输出，丢弃后再开始。
            while worker.rx.pop().is_ok() {}
        }
        let Some(sample) = self.inner.next() else {
            return worker.rx.pop().ok();
        };
        self.block.push(sample);
        if self.block.len() >= BLOCK_FRAMES * 2 {
            let samples =
                std::mem::replace(&mut self.block, Vec::with_capacity(BLOCK_FRAMES * 2));
            let rate = match self.format.rate() {
                0 => self.inner.sample_rate().get(),
                rate => rate,
            };
            let block = Block {
                frames: samples.len() / 2,
                rate,
                level: level as u16,
                samples,
            };
            let _ = worker.tx.send(block);
        }
        worker.rx.pop().ok().or(Some(0.0))
    }
}

impl<S> Source for RemixSource<S>
where
    S: Source<Item = f32>,
{
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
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

    fn try_seek(&mut self, position: Duration) -> Result<(), SeekError> {
        self.stop_worker();
        self.inner.try_seek(position)
    }
}

#[cfg(windows)]
fn worker_main(
    rx: mpsc::Receiver<Block>,
    mut producer: Producer<f32>,
    connected: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    let mut failures = 0u32;
    while !stop.load(Ordering::Acquire) {
        let Some(mut pipe) = PipeStream::connect(pipe_name(), 500) else {
            failures += 1;
            if failures % 20 == 1 {
                log::debug!("remix: 桥不可用（第 {failures} 次尝试）");
            }
            std::thread::sleep(Duration::from_millis(500));
            continue;
        };
        failures = 0;
        connected.store(true, Ordering::Release);
        log::info!("remix: 已连接 Vtun 桥");
        let mut first = true;
        loop {
            let Ok(block) = rx.recv() else {
                connected.store(false, Ordering::Release);
                return;
            };
            if stop.load(Ordering::Acquire) {
                connected.store(false, Ordering::Release);
                return;
            }
            if block.level == 0 {
                continue;
            }
            let Some((response, processed)) = pipe.exchange(&block) else {
                log::warn!("remix: 桥交换失败，准备重连");
                break;
            };
            if first {
                first = false;
                log::info!(
                    "remix: 首块已处理（{} 帧 / {} Hz / 强度 {}，桥{}）",
                    block.frames,
                    block.rate,
                    block.level,
                    if processed { "处理生效" } else { "直通（Remix 未加载）" }
                );
            }
            for sample in response {
                let _ = producer.push(sample);
            }
        }
        connected.store(false, Ordering::Release);
        // 重连前清掉积压的旧块，避免桥的实例状态错位。
        while rx.try_recv().is_ok() {}
    }
}

#[cfg(not(windows))]
fn worker_main(
    rx: mpsc::Receiver<Block>,
    _producer: Producer<f32>,
    _connected: Arc<AtomicBool>,
    _stop: Arc<AtomicBool>,
) {
    // 非 Windows 没有桥：保持阻塞等待，发送端释放后退出。
    while rx.recv().is_ok() {}
}

#[cfg(windows)]
struct PipeStream {
    handle: *mut std::ffi::c_void,
}

#[cfg(windows)]
unsafe impl Send for PipeStream {}

#[cfg(windows)]
impl PipeStream {
    fn connect(name: &str, timeout_ms: u32) -> Option<Self> {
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
        }

        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let handle = unsafe {
            let _ = WaitNamedPipeW(wide.as_ptr(), timeout_ms);
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE {
            None
        } else {
            Some(Self { handle })
        }
    }

    fn exchange(&mut self, block: &Block) -> Option<(Vec<f32>, bool)> {
        let channels = block.samples.len() / block.frames.max(1);
        let mut header = [0u8; 16];
        header[0..4].copy_from_slice(&MAGIC.to_le_bytes());
        header[4..6].copy_from_slice(&(channels as u16).to_le_bytes());
        header[6..8].copy_from_slice(&block.level.to_le_bytes());
        header[8..12].copy_from_slice(&block.rate.to_le_bytes());
        header[12..16].copy_from_slice(&(block.frames as u32).to_le_bytes());
        let mut request = Vec::with_capacity(16 + block.samples.len() * 4);
        request.extend_from_slice(&header);
        for sample in &block.samples {
            request.extend_from_slice(&sample.to_le_bytes());
        }
        if !write_all(self.handle, &request) {
            return None;
        }
        let mut header = [0u8; 8];
        if !read_exact(self.handle, &mut header) {
            return None;
        }
        let magic = u32::from_le_bytes(header[0..4].try_into().ok()?);
        let flags = u32::from_le_bytes(header[4..8].try_into().ok()?);
        let frames = (flags & 0xFFFF) as usize;
        if magic != MAGIC || frames != block.frames {
            return None;
        }
        let mut raw = vec![0u8; frames * channels * 4];
        if !read_exact(self.handle, &mut raw) {
            return None;
        }
        Some((
            raw.as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| f32::from_le_bytes(*bytes))
                .collect(),
            flags & 0x4000_0000 != 0,
        ))
    }
}

#[cfg(windows)]
impl Drop for PipeStream {
    fn drop(&mut self) {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        }
        unsafe { CloseHandle(self.handle) };
    }
}

#[cfg(windows)]
fn read_exact(handle: *mut std::ffi::c_void, mut buffer: &mut [u8]) -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn ReadFile(
            handle: *mut std::ffi::c_void,
            buffer: *mut u8,
            size: u32,
            read: *mut u32,
            overlapped: *mut std::ffi::c_void,
        ) -> i32;
    }
    while !buffer.is_empty() {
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
            return false;
        }
        buffer = &mut buffer[read as usize..];
    }
    true
}

#[cfg(windows)]
fn write_all(handle: *mut std::ffi::c_void, mut data: &[u8]) -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn WriteFile(
            handle: *mut std::ffi::c_void,
            buffer: *const u8,
            size: u32,
            written: *mut u32,
            overlapped: *mut std::ffi::c_void,
        ) -> i32;
    }
    while !data.is_empty() {
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                handle,
                data.as_ptr(),
                data.len() as u32,
                &mut written,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || written == 0 {
            return false;
        }
        data = &data[written as usize..];
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stereo_format() -> PublishedFormat {
        let format = PublishedFormat::default();
        format.publish(
            std::num::NonZero::new(44_100).unwrap(),
            std::num::NonZero::new(2).unwrap(),
        );
        format
    }

    struct Sine {
        at: usize,
        total: usize,
        rate: u32,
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
            std::num::NonZero::new(2).unwrap()
        }
        fn sample_rate(&self) -> rodio::SampleRate {
            std::num::NonZero::new(self.rate).unwrap()
        }
        fn total_duration(&self) -> Option<Duration> {
            None
        }
    }

    #[test]
    fn zero_level_passes_samples_through() {
        let control = PitchControl::default();
        let source = Sine {
            at: 0,
            total: 4096,
            rate: 44_100,
        };
        let expected: Vec<f32> = source.collect();
        let source = Sine {
            at: 0,
            total: 4096,
            rate: 44_100,
        };
        let output: Vec<f32> = RemixSource::new(source, control, stereo_format()).collect();
        assert_eq!(output, expected);
    }

    #[test]
    fn missing_bridge_falls_back_to_passthrough() {
        let control = PitchControl::default();
        control.request_vocals(100);
        let source = Sine {
            at: 0,
            total: 8192,
            rate: 44_100,
        };
        let expected: Vec<f32> = source.collect();
        let source = Sine {
            at: 0,
            total: 8192,
            rate: 44_100,
        };
        let output: Vec<f32> = RemixSource::new(source, control, stereo_format()).collect();
        assert_eq!(output, expected);
    }
}