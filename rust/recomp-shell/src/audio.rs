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
    fn next(&mut self, device_rate: u32) -> [f32; 2] {
        self.between += f64::from(self.rate) / f64::from(device_rate);
        while self.between >= 1.0 {
            self.between -= 1.0;
            self.before = self.after;
            let frame = self.queue.pop_front().unwrap_or_default();
            self.after = frame.map(|sample| f32::from(sample) / 32768.0);
        }
        let t = self.between as f32;
        [0, 1].map(|side| self.before[side] + (self.after[side] - self.before[side]) * t)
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

/// Queues interleaved left and right samples. Dropped if there is no sound card, as nothing
/// would ever take them.
pub fn queue(samples: &[i16]) {
    if lock(&STREAM).is_some() {
        lock(&SOURCE).queue.extend(samples.as_chunks().0);
    }
}

/// How many frames the sound card has yet to take.
pub fn queued_frames() -> usize {
    lock(&SOURCE).queue.len()
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(
            output,
            [0.0, 0.0, 0.5, -0.5, 0.25, 0.0, 0.0, 0.25, 0.0, 0.0]
        );
    }

    #[test]
    fn slower_sound_is_interpolated() {
        let mut source = source(24000, &[[16384, 0], [0, 0]]);
        let left: Vec<f32> = (0..5).map(|_| source.next(48000)[0]).collect();
        assert_eq!(left, [0.0, 0.0, 0.25, 0.5, 0.25]);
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
    fn other_channel_counts() {
        let mut mono = source(48000, &[[16384, 0]]);
        let mut output = [0.0f32; 2];
        mono.fill(&mut output, 1, 48000);
        assert_eq!(output, [0.0, 0.25]);

        let mut surround = source(48000, &[[16384, 8192]]);
        let mut output = [9.0f32; 8];
        surround.fill(&mut output, 4, 48000);
        assert_eq!(output[4..], [0.5, 0.25, 0.0, 0.0]);
    }
}
