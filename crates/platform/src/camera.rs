//! Local webcam capture for a session that the application has already approved.
//!
//! Opening the camera may trigger macOS's camera permission prompt. Call [`SystemCamera::open`]
//! only after the application has approved a camera session, and do not call it on the UI thread.
//! Frames are returned in memory only; this module does not log or persist them.

#[cfg(target_os = "macos")]
const MAX_WIDTH: u32 = 640;
#[cfg(target_os = "macos")]
const MAX_HEIGHT: u32 = 480;
#[cfg(target_os = "macos")]
const MAX_SOURCE_WIDTH: u32 = 1920;
#[cfg(target_os = "macos")]
const MAX_SOURCE_HEIGHT: u32 = 1080;
#[cfg(target_os = "macos")]
const MAX_JPEG_BYTES: usize = 512 * 1024;

#[cfg(any(target_os = "macos", test))]
fn wait_for_permission(
    receiver: &std::sync::mpsc::Receiver<bool>,
    timeout: std::time::Duration,
    mut cancelled: impl FnMut() -> bool,
) -> Result<bool, String> {
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Instant;

    let deadline = Instant::now() + timeout;
    loop {
        if cancelled() {
            return Err("Camera startup was cancelled.".to_owned());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("macOS camera permission did not finish in time.".to_owned());
        }
        match receiver.recv_timeout(remaining.min(std::time::Duration::from_millis(100))) {
            Ok(allowed) => return Ok(allowed),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err("The macOS camera permission request ended unexpectedly.".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use super::wait_for_permission;

    #[test]
    fn permission_wait_returns_when_the_session_is_stopped() {
        let (_sender, receiver) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let signal = cancelled.clone();
        let stop = thread::spawn(move || {
            thread::sleep(Duration::from_millis(25));
            signal.store(true, Ordering::Release);
        });

        let result = wait_for_permission(&receiver, Duration::from_secs(1), || cancelled.load(Ordering::Acquire));
        stop.join().unwrap();
        assert_eq!(result.unwrap_err(), "Camera startup was cancelled.");
    }

    #[test]
    fn permission_wait_keeps_its_deadline() {
        let (_sender, receiver) = mpsc::channel();
        let result = wait_for_permission(&receiver, Duration::from_millis(20), || false);
        assert_eq!(result.unwrap_err(), "macOS camera permission did not finish in time.");
    }
}

#[cfg(target_os = "macos")]
pub struct SystemCamera {
    camera: nokhwa::Camera,
}

#[cfg(not(target_os = "macos"))]
pub struct SystemCamera;

#[cfg(target_os = "macos")]
impl SystemCamera {
    /// Opens the first local camera after the caller has approved the session.
    ///
    /// The first call can wait for the macOS camera permission prompt. The caller should run this
    /// method on a worker thread so the app remains responsive while the person answers it.
    pub fn open() -> Result<Self, String> {
        Self::open_with_cancelled(|| false)
    }

    /// Opens the first local camera, returning promptly when the owner stops the session while
    /// macOS's camera permission prompt is still open.
    pub fn open_with_cancelled(cancelled: impl Fn() -> bool) -> Result<Self, String> {
        use std::sync::mpsc;
        use std::time::Duration;

        use nokhwa::pixel_format::RgbFormat;
        use nokhwa::utils::{CameraIndex, RequestedFormat, RequestedFormatType};
        use nokhwa::{Camera, nokhwa_initialize};

        let (sender, receiver) = mpsc::channel();
        nokhwa_initialize(move |allowed| {
            let _ = sender.send(allowed);
        });
        let allowed = wait_for_permission(&receiver, Duration::from_secs(60), || cancelled())?;
        if !allowed {
            return Err("macOS did not allow camera access.".to_owned());
        }
        if cancelled() {
            return Err("Camera startup was cancelled.".to_owned());
        }

        // The camera's supported pixel formats vary by device. `Closest` with MJPEG fails when
        // the built-in camera only exposes NV12 or YUYV, even when both can decode to RGB. Let
        // nokhwa pick the fastest supported format, then downscale each frame to our wire bound.
        let requested = RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestFrameRate);
        let mut camera =
            Camera::new(CameraIndex::Index(0), requested).map_err(|error| format!("The camera could not be opened: {error}"))?;
        if cancelled() {
            let _ = camera.stop_stream();
            return Err("Camera startup was cancelled.".to_owned());
        }
        let resolution = camera.camera_format().resolution();
        if resolution.width() == 0
            || resolution.height() == 0
            || resolution.width() > MAX_SOURCE_WIDTH
            || resolution.height() > MAX_SOURCE_HEIGHT
        {
            return Err("The camera did not provide a supported input frame up to 1920×1080.".to_owned());
        }

        // Camera::new configures the AVFoundation device but does not start its capture session.
        // Without opening the stream, AVFoundation's frame receiver waits forever and the preview
        // can be marked active without ever delivering a frame.
        camera
            .open_stream()
            .map_err(|error| format!("The camera stream could not be started: {error}"))?;
        if cancelled() {
            let _ = camera.stop_stream();
            return Err("Camera startup was cancelled.".to_owned());
        }

        Ok(Self { camera })
    }

    /// Captures one in-memory JPEG, bounded to 640×480 and 512 KiB.
    pub fn capture_jpeg(&mut self) -> Result<(u16, u16, Vec<u8>), String> {
        use image::DynamicImage;
        use image::GenericImageView;
        use nokhwa::pixel_format::RgbFormat;

        let frame = self
            .camera
            .frame()
            .map_err(|error| format!("The camera frame could not be captured: {error}"))?;
        let rgb = frame
            .decode_image::<RgbFormat>()
            .map_err(|error| format!("The camera frame could not be decoded: {error}"))?;
        if rgb.width() == 0 || rgb.height() == 0 {
            return Err("The camera returned an empty frame.".to_owned());
        }
        let bounded = DynamicImage::ImageRgb8(rgb).thumbnail(MAX_WIDTH, MAX_HEIGHT);
        let (mut width, mut height) = bounded.dimensions();
        let mut image = bounded;

        loop {
            for quality in [80, 70, 60, 50, 40, 30, 20, 10] {
                let mut jpeg = Vec::new();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
                    .encode_image(&image)
                    .map_err(|error| format!("The camera frame could not be encoded: {error}"))?;
                if jpeg.len() <= MAX_JPEG_BYTES {
                    return Ok((width as u16, height as u16, jpeg));
                }
            }

            if width <= 160 || height <= 120 {
                return Err("The camera frame could not fit within the 512 KiB JPEG limit.".to_owned());
            }
            width = (width * 3 / 4).max(1);
            height = (height * 3 / 4).max(1);
            image = image.resize(width, height, image::imageops::FilterType::Triangle);
            (width, height) = image.dimensions();
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for SystemCamera {
    fn drop(&mut self) {
        let _ = self.camera.stop_stream();
    }
}

#[cfg(not(target_os = "macos"))]
impl SystemCamera {
    /// Camera capture is currently implemented only for macOS.
    pub fn open() -> Result<Self, String> {
        Err("Camera capture is only supported on macOS.".to_owned())
    }

    /// Camera capture is currently implemented only for macOS.
    pub fn open_with_cancelled(_cancelled: impl Fn() -> bool) -> Result<Self, String> {
        Self::open()
    }

    /// Camera capture is currently implemented only for macOS.
    pub fn capture_jpeg(&mut self) -> Result<(u16, u16, Vec<u8>), String> {
        Err("Camera capture is only supported on macOS.".to_owned())
    }
}
