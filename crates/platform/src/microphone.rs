//! The microphone, with `cpal`: Windows, macOS and Linux behind one call.

use std::str::FromStr;
use std::sync::{Arc, Mutex, PoisonError};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, DeviceId, ErrorKind, FromSample, Sample, SampleFormat, SizedSample, Stream, SupportedStreamConfig};
use opendive_core::{DesktopError, Sound};

/// The most that is kept, in seconds. Listening that nobody ended stops growing here.
const LONGEST_SECS: usize = 120;

/// What was heard so far: for each moment one sample per channel, from -1 to 1.
type Heard = Arc<Mutex<Vec<f32>>>;

/// An input device's stable CPAL identifier and display name. The name is checked again when
/// opening it so an identifier that is unexpectedly reused cannot silently select another device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDevice {
    pub id: String,
    pub name: String,
}

/// The microphone, listening. It listens from when it starts until it is finished or dropped,
/// and at no other time.
pub struct Listening {
    /// The open microphone. Dropping it closes the microphone.
    stream: Stream,
    heard: Heard,
    rate: u32,
    channels: u16,
}

impl Listening {
    /// Opens the microphone the system has chosen and starts keeping what it hears.
    pub fn start() -> Result<Self, DesktopError> {
        Self::start_with_device(None)
    }

    /// Opens the named input device, or the system's chosen one when `name` is absent.
    pub fn start_with_device(selected: Option<&InputDevice>) -> Result<Self, DesktopError> {
        let host = cpal::default_host();
        let device = match selected {
            Some(selected) => {
                let id = DeviceId::from_str(&selected.id).map_err(failed)?;
                host.device_by_id(&id)
                    .filter(|device| device.description().is_ok_and(|description| description.name() == selected.name))
                    .ok_or_else(|| {
                        DesktopError::Microphone(format!(
                            "the selected input device {:?} is unavailable",
                            selected.name
                        ))
                    })?
            }
            None => host.default_input_device().ok_or(DesktopError::NoMicrophone)?,
        };
        let config = device.default_input_config().map_err(failed)?;
        let (rate, channels) = (config.sample_rate(), config.channels());
        let most = rate as usize * usize::from(channels) * LONGEST_SECS;
        let heard = Heard::default();
        let stream = match config.sample_format() {
            SampleFormat::F32 => open::<f32>(&device, config, heard.clone(), most),
            SampleFormat::I32 => open::<i32>(&device, config, heard.clone(), most),
            SampleFormat::I16 => open::<i16>(&device, config, heard.clone(), most),
            SampleFormat::I8 => open::<i8>(&device, config, heard.clone(), most),
            other => Err(DesktopError::Microphone(format!(
                "it gives sound as {other}, which is not read yet"
            ))),
        }?;
        stream.play().map_err(failed)?;
        Ok(Self {
            stream,
            heard,
            rate,
            channels,
        })
    }

    /// Gives what it heard since it started, or since it was last asked, and goes on listening.
    /// Asked often, it never reaches the most that is kept.
    pub fn take(&self) -> Sound {
        let heard = std::mem::take(&mut *self.heard.lock().unwrap_or_else(PoisonError::into_inner));
        Sound::from_microphone(self.rate, self.channels, &heard)
    }

    /// Closes the microphone and gives what it heard.
    pub fn finish(self) -> Sound {
        drop(self.stream);
        let heard = self.heard.lock().unwrap_or_else(PoisonError::into_inner);
        Sound::from_microphone(self.rate, self.channels, &heard)
    }
}

/// The names of the available input devices.
pub fn input_devices() -> Result<Vec<InputDevice>, DesktopError> {
    cpal::default_host()
        .input_devices()
        .map_err(|error| DesktopError::Microphone(error.to_string()))
        .map(|devices| {
            devices
                .filter_map(|device| {
                    let id = device.id().ok()?.to_string();
                    let name = device.description().ok()?.name().to_owned();
                    Some(InputDevice { id, name })
                })
                .collect()
        })
}

/// Opens the microphone for samples of the kind `T`, each kept as a number from -1 to 1.
fn open<T>(device: &Device, config: SupportedStreamConfig, heard: Heard, most: usize) -> Result<Stream, DesktopError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device
        .build_input_stream(
            config.into(),
            move |samples: &[T], _: &_| {
                let mut heard = heard.lock().unwrap_or_else(PoisonError::into_inner);
                let room = most.saturating_sub(heard.len());
                heard.extend(samples.iter().take(room).map(|&sample| f32::from_sample(sample)));
            },
            // A microphone pulled out in the middle of a word leaves what was heard until then.
            |_| {},
            None,
        )
        .map_err(failed)
}

fn failed(error: cpal::Error) -> DesktopError {
    match error.kind() {
        ErrorKind::DeviceNotAvailable => DesktopError::NoMicrophone,
        ErrorKind::PermissionDenied => {
            DesktopError::Microphone("opendive does not have permission. Allow it in the system's privacy settings.".into())
        }
        _ => DesktopError::Microphone(error.to_string()),
    }
}
