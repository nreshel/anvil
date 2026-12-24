//! The microphone. Its sound collects in `Heard`, for `listening` to take.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};

/// What the microphone picked up and nobody took yet, as one channel.
#[derive(Debug, Default)]
pub struct Heard {
    /// Samples per second; 0 until it's open.
    pub rate: u32,
    pub samples: Vec<f32>,
    /// Something else than perfect silence. A Mac gives an app that may not
    /// listen that, not an error.
    pub anything: bool,
    /// Why there's no more to come.
    pub failed: Option<String>,
}

pub type Shared = Arc<Mutex<Heard>>;

pub fn lock(heard: &Shared) -> MutexGuard<'_, Heard> {
    heard.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What to do when the system keeps the microphone from Anvil.
pub fn not_allowed() -> String {
    let place = if cfg!(target_os = "macos") {
        "System Settings → Privacy & Security → Microphone"
    } else {
        "Settings → Privacy & security → Microphone (for desktop apps)"
    };
    format!("Anvil can't use the microphone. Allow it in {place}, then try again.")
}

/// An open microphone. Dropping it switches it off.
pub struct Microphone {
    _off: mpsc::Sender<()>,
}

impl Microphone {
    /// Opens the one the system uses. Doesn't wait for it: what goes wrong is
    /// in `heard`.
    pub fn open(heard: Shared) -> Self {
        let (off, wait) = mpsc::channel::<()>();
        // The sound's own thread: opening may take a while, and on some
        // systems a stream has to stay on the thread that opened it.
        std::thread::spawn(move || match device::open(&heard) {
            Ok(stream) => {
                // Until the sender is gone.
                let _ = wait.recv();
                drop(stream);
            }
            Err(problem) => lock(&heard).failed = Some(problem),
        });
        Self { _off: off }
    }
}

/// Adds `data` to `heard`, its channels mixed into one.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn take(heard: &Shared, data: impl ExactSizeIterator<Item = f32>, channels: usize) {
    let channels = channels.max(1);
    let mut heard = lock(heard);
    let mut sum = 0.0;
    let mut anything = false;
    for (index, sample) in data.enumerate() {
        anything |= sample != 0.0;
        sum += sample;
        if (index + 1) % channels == 0 {
            heard.samples.push(sum / channels as f32);
            sum = 0.0;
        }
    }
    heard.anything |= anything;
}

#[cfg(any(windows, target_os = "macos"))]
mod device {
    use super::{Shared, lock, not_allowed, take};
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{ErrorKind, FromSample, Sample, SampleFormat, SizedSample};

    fn said(error: &cpal::Error) -> String {
        match error.kind() {
            ErrorKind::PermissionDenied => not_allowed(),
            ErrorKind::DeviceBusy => "Another app is using the microphone.".into(),
            ErrorKind::DeviceNotAvailable => "The microphone was disconnected.".into(),
            _ => format!("The microphone doesn't work: {error}"),
        }
    }

    pub fn open(heard: &Shared) -> Result<cpal::Stream, String> {
        let device = cpal::default_host()
            .default_input_device()
            .ok_or("There's no microphone to listen with.")?;
        let config = device.default_input_config().map_err(|e| said(&e))?;
        let format = config.sample_format();
        let config: cpal::StreamConfig = config.into();
        lock(heard).rate = config.sample_rate;
        let stream = match format {
            SampleFormat::F32 => stream::<f32>(&device, config, heard),
            SampleFormat::I16 => stream::<i16>(&device, config, heard),
            SampleFormat::I32 => stream::<i32>(&device, config, heard),
            SampleFormat::U8 => stream::<u8>(&device, config, heard),
            other => return Err(format!("The microphone's sound ({other}) can't be read.")),
        }
        .map_err(|e| said(&e))?;
        stream.play().map_err(|e| said(&e))?;
        Ok(stream)
    }

    fn stream<T: SizedSample>(
        device: &cpal::Device,
        config: cpal::StreamConfig,
        heard: &Shared,
    ) -> Result<cpal::Stream, cpal::Error>
    where
        f32: FromSample<T>,
    {
        let channels = usize::from(config.channels);
        let (sound, problem) = (heard.clone(), heard.clone());
        device.build_input_stream(
            config,
            move |data: &[T], _: &_| {
                take(&sound, data.iter().map(|s| f32::from_sample(*s)), channels);
            },
            move |error: cpal::Error| match error.kind() {
                // It goes on after these.
                ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied => {
                    tracing::debug!(%error, "microphone");
                }
                _ => lock(&problem).failed = Some(said(&error)),
            },
            None,
        )
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod device {
    /// There's never one.
    pub struct Stream;

    pub fn open(_: &super::Shared) -> Result<Stream, String> {
        Err("Anvil can listen on Windows and macOS.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_become_one() {
        let heard = Shared::default();
        take(&heard, [0.0; 4].into_iter(), 2);
        assert!(!lock(&heard).anything);
        take(&heard, [0.5, 0.1, 0.2, 0.4].into_iter(), 2);
        let heard = lock(&heard);
        assert!(heard.anything);
        assert_eq!(heard.samples.len(), 4);
        assert!((heard.samples[2] - 0.3).abs() < 1e-6);
    }
}
