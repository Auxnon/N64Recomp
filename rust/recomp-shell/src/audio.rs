//! Sound output: the game queues samples at its own rate, and the sound card takes them at its.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};

/// Queued stereo sound and where playback is in it.
#[derive(Debug)]
struct Source {
    queue: VecDeque<[i16; 2]>,
    /// Frames per second in the queue.
    rate: u32,
    /// Playback is this far (0 to 1) from `before` to `after`.
    between: f64,
    before: [f32; 2],
    after: [f32; 2],
}

impl Source {
    const fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            rate: 48000,
            between: 0.0,
            before: [0.0; 2],
            after: [0.0; 2],
        }
    }

    /// The next frame for a sound card at `device_rate`, interpolated; silence when the queue
    /// is empty.
    /// How fast to play, against the game's rate: [`KEEP_QUEUED`] says why.
    fn speed(&self) -> f64 {
        let keep = f64::from(self.rate) * KEEP_QUEUED;
        1.0 + ((self.queue.len() as f64 - keep) / keep).clamp(-1.0, 1.0) * MOST_CHANGE
    }

    fn next(&mut self, device_rate: u32) -> [f32; 2] {
        self.between += f64::from(self.rate) / f64::from(device_rate) * self.speed();
        while self.between >= 1.0 {
            self.between -= 1.0;
            self.before = self.after;
            let frame = self.queue.pop_front().unwrap_or_default();
            self.after = frame.map(|sample| f32::from(sample) / 32768.0);
        }
        let t = self.between as f32;
        [0, 1].map(|side| self.before[side] + (self.after[side] - self.before[side]) * t)
    }

    /// Queues frames, unless [`MOST_QUEUED`] already are.
    fn add(&mut self, frames: &[[i16; 2]]) {
        let most = (f64::from(self.rate) * MOST_QUEUED) as usize;
        if self.queue.len() < most {
            self.queue.extend(frames);
        }
    }

    /// Fills interleaved `output` for a sound card with this many channels: the first two get
    /// left and right (a single one gets both), and the others stay silent.
    fn fill<T: SizedSample + FromSample<f32>>(
        &mut self,
        output: &mut [T],
        channels: usize,
        rate: u32,
    ) {
        for frame in output.chunks_mut(channels) {
            let [left, right] = self.next(rate);
            if let [only] = frame {
                *only = T::from_sample((left + right) / 2.0);
                continue;
            }
            for (n, sample) in frame.iter_mut().enumerate() {
                *sample = T::from_sample([left, right].get(n).copied().unwrap_or(0.0));
            }
        }
    }
}

static SOURCE: Mutex<Source> = Mutex::new(Source::new());
/// The open sound card: `None` until [`open`], and still if there isn't one.
static STREAM: Mutex<Option<Stream>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: StreamConfig,
) -> Result<Stream, cpal::Error> {
    let (channels, rate) = (usize::from(config.channels), config.sample_rate);
    device.build_output_stream(
        config,
        move |output: &mut [T], _: &_| lock(&SOURCE).fill(output, channels, rate),
        |e| eprintln!("[audio] {e}"),
        None,
    )
}

fn start() -> Result<Stream, String> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("there is no sound card")?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let config = supported.config();
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, config),
        SampleFormat::I16 => build::<i16>(&device, config),
        SampleFormat::I32 => build::<i32>(&device, config),
        SampleFormat::U8 => build::<u8>(&device, config),
        other => return Err(format!("the sound card wants {other} samples")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Opens the sound card. Without one, says so and plays nothing.
pub fn open() {
    match start() {
        Ok(stream) => *lock(&STREAM) = Some(stream),
        Err(e) => eprintln!("[audio] no sound: {e}"),
    }
}

/// Sets how many frames per second the game queues.
pub fn set_rate(rate: u32) {
    lock(&SOURCE).rate = rate.max(1);
}

/// Seconds of sound to keep queued. The game's clock and the sound card's drift apart a little,
/// so playback goes up to [`MOST_CHANGE`] faster when more is queued, and slower when less is:
/// too little to hear, and enough that it never runs dry or piles up for that reason.
const KEEP_QUEUED: f64 = 0.06;
const MOST_CHANGE: f64 = 0.005;

/// The most sound queued, in seconds. More is dropped, so that a game that runs ahead of the
/// sound card, or catches up after a pause, isn't heard later and later.
const MOST_QUEUED: f64 = 0.15;

/// Queues interleaved left and right samples. Dropped if there is no sound card, as nothing
/// would ever take them, or if [`MOST_QUEUED`] is.
pub fn queue(samples: &[i16]) {
    if lock(&STREAM).is_some() {
        lock(&SOURCE).add(samples.as_chunks().0);
    }
}

/// How many frames the sound card has yet to take.
pub fn queued_frames() -> usize {
    lock(&SOURCE).queue.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Equal but for the drift correction, which these short queues slow by up to 0.5%.
    fn about(left: &[f32], right: &[f32]) {
        let close =
            left.len() == right.len() && left.iter().zip(right).all(|(a, b)| (a - b).abs() < 0.01);
        assert!(close, "{left:?} is not about {right:?}");
    }

    fn source(rate: u32, frames: &[[i16; 2]]) -> Source {
        Source {
            queue: frames.iter().copied().collect(),
            rate,
            ..Source::new()
        }
    }

    #[test]
    fn same_rate_plays_every_sample_once() {
        let mut source = source(48000, &[[16384, -16384], [8192, 0], [0, 8192]]);
        let mut output = [1.0f32; 10];
        source.fill(&mut output, 2, 48000);
        // One frame late, then as queued, then silence.
        about(
            &output,
            &[0.0, 0.0, 0.5, -0.5, 0.25, 0.0, 0.0, 0.25, 0.0, 0.0],
        );
    }

    #[test]
    fn slower_sound_is_interpolated() {
        let mut source = source(24000, &[[16384, 0], [0, 0]]);
        let left: Vec<f32> = (0..5).map(|_| source.next(48000)[0]).collect();
        about(&left, &[0.0, 0.0, 0.25, 0.5, 0.25]);
    }

    #[test]
    fn a_second_of_sound_takes_a_second() {
        for (rate, device) in [(22050, 48000), (44100, 48000), (48000, 44100)] {
            let mut source = source(rate, &vec![[100, 100]; rate as usize]);
            for _ in 0..device {
                source.next(device);
            }
            assert!(source.queue.len() <= 1, "{rate} to {device}");
        }
    }

    #[test]
    fn a_full_queue_takes_no_more() {
        let mut source = source(22050, &[]);
        for _ in 0..100 {
            source.add(&[[1, 1]; 192]);
        }
        let most = (22050.0 * MOST_QUEUED) as usize;
        assert!((most..most + 192).contains(&source.queue.len()));
    }

    #[test]
    fn other_channel_counts() {
        let mut mono = source(48000, &[[16384, 0]]);
        let mut output = [0.0f32; 2];
        mono.fill(&mut output, 1, 48000);
        about(&output, &[0.0, 0.25]);

        let mut surround = source(48000, &[[16384, 8192]]);
        let mut output = [9.0f32; 8];
        surround.fill(&mut output, 4, 48000);
        about(&output[4..], &[0.5, 0.25, 0.0, 0.0]);
    }

    #[test]
    fn drift_is_made_up_for() {
        let keep = (22050.0 * KEEP_QUEUED) as usize;
        let speed = |frames: usize| source(22050, &vec![[0, 0]; frames]).speed();
        assert!((speed(keep) - 1.0).abs() < 1e-3);
        assert!(speed(keep / 2) < 1.0 && speed(2 * keep) > 1.0);
        assert_eq!(
            [speed(0), speed(100 * keep)],
            [1.0 - MOST_CHANGE, 1.0 + MOST_CHANGE]
        );
    }
}
