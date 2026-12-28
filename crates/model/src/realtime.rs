//! OpenAI Realtime. Reuse the connection for one goal, but build each response's context
//! explicitly. A cancelled command or a previous screen never becomes part of the next request.

use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use opendive_core::prompt::{instructions, question};
use opendive_core::{Ask, Model, ModelError, Sound};
use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket, client_tls};

use crate::chat::{camera_url, picture_url};
use crate::config::{Config, Provider};
use crate::spent::{OnSpent, Spent};

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;
const POLL: Duration = Duration::from_millis(100);
const CONNECT: Duration = Duration::from_secs(15);
const IDLE: Duration = Duration::from_secs(30);
const TOTAL: Duration = Duration::from_secs(120);
const AUDIO_RATE: u32 = 24_000;
const AUDIO_CHUNK_SAMPLES: usize = 2_400;
const AUDIO_LIMIT: Duration = Duration::from_secs(30);

fn visual_context(ask: &Ask<'_>, max_width: u32, detail: &str) -> Result<Vec<Value>, ModelError> {
    let mut content = vec![
        json!({"type":"input_text", "text": question(ask.goal, ask.controls, ask.past)}),
        json!({"type":"input_image", "image_url": picture_url(ask.picture)?, "detail": detail}),
    ];
    if let Some(camera) = ask.camera {
        content.push(
            json!({"type":"input_text", "text":"The next image is a live camera still from the user, separate from the desktop screen."}),
        );
        content.push(json!({
            "type":"input_image",
            "image_url": camera_url(camera, max_width)?,
            "detail": detail
        }));
    }
    Ok(content)
}

pub struct RealtimeModel {
    config: Config,
    on_spent: OnSpent,
    ready: Option<Socket>,
}

impl RealtimeModel {
    pub fn over_websocket(config: Config) -> Self {
        Self {
            config,
            on_spent: Box::new(|_| {}),
            ready: None,
        }
    }

    pub fn with_spent(mut self, on_spent: impl Fn(Spent) + Send + 'static) -> Self {
        self.on_spent = Box::new(on_spent);
        self
    }

    fn open(&self, stop: &mut dyn FnMut() -> bool) -> Result<Socket, ModelError> {
        let url = self
            .config
            .realtime_url()
            .ok_or_else(|| ModelError::NotSetUp("Choose an OpenAI Realtime model with image input.".into()))?;
        let key = self
            .config
            .key()
            .ok_or_else(|| ModelError::NotSetUp("Add an OpenAI API key.".into()))?;
        let mut auth = HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| ModelError::NotSetUp("Check the OpenAI API key for invalid characters.".into()))?;
        auth.set_sensitive(true);
        let mut request = url.into_client_request().map_err(unreachable)?;
        request.headers_mut().insert("Authorization", auth);

        // DNS, TCP and TLS can all block. Only the handshake runs here. This thread has
        // neither a screenshot nor a goal to send if the person stops while it connects.
        let (tx, rx) = mpsc::sync_channel(1);
        let deadline = Instant::now() + CONNECT;
        std::thread::Builder::new()
            .name("opendive-realtime".into())
            .spawn(move || {
                let connect = || -> Result<Socket, ModelError> {
                    let addresses = ("api.openai.com", 443).to_socket_addrs().map_err(unreachable)?;
                    let tcp = addresses
                        .take_while(|_| Instant::now() < deadline)
                        .find_map(|address| TcpStream::connect_timeout(&address, Duration::from_secs(5)).ok())
                        .ok_or_else(|| ModelError::Unreachable("Could not connect to OpenAI Realtime.".into()))?;
                    tcp.set_read_timeout(Some(CONNECT)).map_err(unreachable)?;
                    tcp.set_write_timeout(Some(Duration::from_secs(5))).map_err(unreachable)?;
                    tcp.set_nodelay(true).map_err(unreachable)?;
                    // No HTTP redirects: the authorization header belongs solely to this host.
                    let (socket, _) = client_tls(request, tcp).map_err(unreachable)?;
                    let MaybeTlsStream::Rustls(stream) = socket.get_ref() else {
                        return Err(ModelError::Unreachable("Realtime requires a secure connection.".into()));
                    };
                    stream.get_ref().set_read_timeout(Some(POLL)).map_err(unreachable)?;
                    Ok(socket)
                };
                let _ = tx.send(connect());
            })
            .map_err(unreachable)?;
        loop {
            check(stop, deadline)?;
            match rx.recv_timeout(POLL) {
                Ok(result) => {
                    let mut socket = result?;
                    let hello = read(&mut socket, stop, deadline)?;
                    if hello["type"] != "session.created" {
                        return Err(ModelError::Unreadable("Missing Realtime session greeting.".into()));
                    }
                    return Ok(socket);
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(error) => return Err(unreachable(error)),
            }
        }
    }

    fn exchange(&mut self, ask: &Ask<'_>, delta: &mut dyn FnMut(&str), stop: &mut dyn FnMut() -> bool) -> Result<String, ModelError> {
        self.exchange_with_audio(ask, None, delta, stop)
    }

    fn exchange_with_audio(
        &mut self,
        ask: &Ask<'_>,
        audio: Option<&Sound>,
        delta: &mut dyn FnMut(&str),
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<String, ModelError> {
        let deadline = Instant::now() + TOTAL;
        check(stop, deadline)?;
        // Only a socket that finished its previous response may be reused. On interruption
        // or error we drop it, including any bytes that were in flight.
        let mut socket = match self.ready.take() {
            Some(socket) => socket,
            None => self.open(stop)?,
        };
        check(stop, deadline)?;
        let audio_item = if let Some(audio) = audio {
            Some(self.append_audio(&mut socket, audio, stop, deadline)?)
        } else {
            None
        };
        let mut input = Vec::with_capacity(2);
        if let Some(id) = audio_item {
            input.push(json!({"type":"item_reference", "id":id}));
        }
        input.push(json!({
            "type": "message", "role": "user",
            "content": visual_context(ask, self.config.vision_mode.frame_width(), self.config.vision_mode.detail())?
        }));
        let request = json!({
            "type": "response.create",
            "response": {
                "conversation": "none",
                "output_modalities": ["text"],
                "instructions": instructions(ask.picture.size(), self.scale()),
                "input": input
            }
        })
        .to_string();
        check(stop, deadline)?;
        socket.send(Message::Text(request.into())).map_err(unreachable)?;
        let mut active = None;
        let mut streamed = String::new();
        let mut idle = Instant::now() + IDLE;
        loop {
            let event = match read(&mut socket, stop, deadline.min(idle)) {
                Ok(event) => event,
                Err(error) => {
                    if let Some(id) = &active {
                        let cancel = json!({"type":"response.cancel","response_id":id});
                        let _ = socket.send(Message::Text(cancel.to_string().into()));
                    }
                    return Err(error);
                }
            };
            match event["type"].as_str() {
                Some("response.created") if active.is_none() => {
                    let id = event["response"]["id"]
                        .as_str()
                        .ok_or_else(|| ModelError::Unreadable("Missing Realtime response ID.".into()))?;
                    active = Some(id.to_owned());
                }
                Some("response.output_text.delta") if active.is_some() && event["response_id"].as_str() == active.as_deref() => {
                    let part = event["delta"]
                        .as_str()
                        .ok_or_else(|| ModelError::Unreadable("Invalid Realtime text.".into()))?;
                    streamed.push_str(part);
                    delta(part);
                }
                Some("response.done") if active.is_some() && event["response"]["id"].as_str() == active.as_deref() => {
                    let response = &event["response"];
                    if let Some(spent) = Spent::on(response, Provider::OpenAi) {
                        (self.on_spent)(spent);
                    }
                    check(stop, deadline)?;
                    if response["status"] != "completed" {
                        return Err(rejected(&response["status_details"]["error"]));
                    }
                    let text: String = response["output"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|item| item["type"] == "message" && item["role"] == "assistant")
                        .flat_map(|item| item["content"].as_array().into_iter().flatten())
                        .filter(|part| part["type"] == "output_text" || part["type"] == "text")
                        .filter_map(|part| part["text"].as_str())
                        .collect();
                    if text.trim().is_empty() {
                        return Err(ModelError::Blank);
                    }
                    if let Some(rest) = text.strip_prefix(&streamed)
                        && !rest.is_empty()
                    {
                        delta(rest);
                    }
                    self.ready = Some(socket);
                    return Ok(text);
                }
                _ => continue,
            }
            idle = Instant::now() + IDLE;
        }
    }

    fn append_audio(
        &self,
        socket: &mut Socket,
        audio: &Sound,
        stop: &mut dyn FnMut() -> bool,
        deadline: Instant,
    ) -> Result<String, ModelError> {
        if audio.duration() > AUDIO_LIMIT {
            return Err(ModelError::Unreadable("Realtime voice phrases are limited to 30 seconds.".into()));
        }
        let configure = json!({
            "type":"session.update",
            "session": {
                "type":"realtime",
                "audio": {"input": {"format": {"type":"audio/pcm", "rate":AUDIO_RATE}, "turn_detection":null}}
            }
        });
        check(stop, deadline)?;
        socket.send(Message::Text(configure.to_string().into())).map_err(unreachable)?;
        loop {
            let event = read(socket, stop, deadline)?;
            if event["type"] == "session.updated" {
                break;
            }
        }
        append_audio_events(audio, &mut || check(stop, deadline), |event| {
            socket.send(Message::Text(event.into())).map_err(unreachable)
        })?;
        check(stop, deadline)?;
        socket
            .send(Message::Text(json!({"type":"input_audio_buffer.commit"}).to_string().into()))
            .map_err(unreachable)?;
        loop {
            let event = read(socket, stop, deadline)?;
            if event["type"] == "input_audio_buffer.committed" {
                return event["item_id"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| ModelError::Unreadable("Realtime did not confirm the audio item.".into()));
            }
        }
    }
}

impl Model for RealtimeModel {
    fn next(&mut self, ask: &Ask<'_>) -> Result<String, ModelError> {
        self.exchange(ask, &mut |_| {}, &mut || false)
    }

    fn next_stream(&mut self, ask: &Ask<'_>, on_delta: &mut dyn FnMut(&str)) -> Result<String, ModelError> {
        self.exchange(ask, on_delta, &mut || false)
    }

    fn next_stream_until(
        &mut self,
        ask: &Ask<'_>,
        on_delta: &mut dyn FnMut(&str),
        should_stop: &mut dyn FnMut() -> bool,
    ) -> Result<String, ModelError> {
        self.exchange(ask, on_delta, should_stop)
    }

    fn next_audio_stream_until(
        &mut self,
        ask: &Ask<'_>,
        audio: &Sound,
        on_delta: &mut dyn FnMut(&str),
        should_stop: &mut dyn FnMut() -> bool,
    ) -> Result<String, ModelError> {
        self.exchange_with_audio(ask, Some(audio), on_delta, should_stop)
    }

    fn needs_completed_reply(&self) -> bool {
        true
    }

    fn frame_width(&self) -> u32 {
        self.config.vision_mode.frame_width()
    }
}

fn pcm_at_24khz(sound: &Sound) -> Result<Vec<i16>, ModelError> {
    if sound.duration() > AUDIO_LIMIT {
        return Err(ModelError::Unreadable("Realtime voice phrases are limited to 30 seconds.".into()));
    }
    let input = sound.samples();
    if input.is_empty() {
        return Err(ModelError::Blank);
    }
    let rate = u64::from(sound.rate().max(1));
    let output_len = (input.len() as u64 * u64::from(AUDIO_RATE)).div_ceil(rate) as usize;
    let mut output = Vec::with_capacity(output_len);
    for index in 0..output_len {
        let position = index as u64 * rate;
        let left = (position / u64::from(AUDIO_RATE)) as usize;
        let remainder = (position % u64::from(AUDIO_RATE)) as i64;
        let first = i64::from(input[left.min(input.len() - 1)]);
        let second = i64::from(input[(left + 1).min(input.len() - 1)]);
        let sample = first + (second - first) * remainder / i64::from(AUDIO_RATE);
        output.push(sample.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16);
    }
    Ok(output)
}

fn pcm16le(samples: &[i16]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

fn append_audio_events(
    sound: &Sound,
    check: &mut dyn FnMut() -> Result<(), ModelError>,
    mut send: impl FnMut(String) -> Result<(), ModelError>,
) -> Result<(), ModelError> {
    let pcm = pcm_at_24khz(sound)?;
    for chunk in pcm.chunks(AUDIO_CHUNK_SAMPLES) {
        check()?;
        let event = json!({
            "type":"input_audio_buffer.append",
            "audio":base64::engine::general_purpose::STANDARD.encode(pcm16le(chunk))
        });
        send(event.to_string())?;
    }
    Ok(())
}

fn check(stop: &mut dyn FnMut() -> bool, deadline: Instant) -> Result<(), ModelError> {
    if stop() {
        return Err(ModelError::Stopped);
    }
    if Instant::now() >= deadline {
        return Err(ModelError::Unreachable("OpenAI Realtime timed out.".into()));
    }
    Ok(())
}

fn read(socket: &mut Socket, stop: &mut dyn FnMut() -> bool, deadline: Instant) -> Result<Value, ModelError> {
    loop {
        check(stop, deadline)?;
        match socket.read() {
            Ok(Message::Text(text)) => {
                let event: Value = serde_json::from_str(&text).map_err(|error| ModelError::Unreadable(error.to_string()))?;
                if event["type"] == "error" {
                    return Err(rejected(&event["error"]));
                }
                return Ok(event);
            }
            Ok(Message::Close(_)) => return Err(ModelError::Unreachable("OpenAI closed the Realtime connection.".into())),
            Ok(_) => continue,
            Err(tungstenite::Error::Io(error)) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
            Err(error) => return Err(unreachable(error)),
        }
    }
}

fn unreachable(error: impl std::fmt::Display) -> ModelError {
    ModelError::Unreachable(error.to_string())
}

fn rejected(error: &Value) -> ModelError {
    // Don't repeat a server's copy of a request in the panel or logs.
    let code = error["code"]
        .as_str()
        .filter(|s| s.len() <= 80 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or("incomplete_response");
    ModelError::Unreadable(format!("OpenAI Realtime could not complete the response ({code})."))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::{append_audio_events, pcm_at_24khz, visual_context};
    use opendive_core::{Ask, CameraFrame, Display, Frame, ModelError, Point, Size, Sound};
    use serde_json::Value;

    #[test]
    fn pcm_is_resampled_to_realtime_rate() {
        let sound = Sound::new(16_000, vec![0, 1_500]);
        let pcm = pcm_at_24khz(&sound).unwrap();
        assert_eq!(pcm, [0, 1_000, 1_500]);
    }

    #[test]
    fn audio_append_events_are_bounded_to_one_hundred_milliseconds() {
        let sound = Sound::new(16_000, vec![7; 4_000]);
        let mut events = Vec::new();
        append_audio_events(&sound, &mut || Ok(()), |event| {
            events.push(serde_json::from_str::<Value>(&event).unwrap());
            Ok(())
        })
        .unwrap();
        let sizes = events
            .iter()
            .map(|event| {
                assert_eq!(event["type"], "input_audio_buffer.append");
                base64::Engine::decode(&base64::engine::general_purpose::STANDARD, event["audio"].as_str().unwrap())
                    .unwrap()
                    .len()
            })
            .collect::<Vec<_>>();
        assert_eq!(sizes, [4_800, 4_800, 2_400]);
    }

    #[test]
    fn cancelled_audio_upload_stops_before_the_next_chunk() {
        let sound = Sound::new(24_000, vec![1; 24_000]);
        let checks = std::cell::Cell::new(0);
        let sent = std::cell::Cell::new(0);
        let result = append_audio_events(
            &sound,
            &mut || {
                checks.set(checks.get() + 1);
                if checks.get() == 3 { Err(ModelError::Stopped) } else { Ok(()) }
            },
            |_| {
                sent.set(sent.get() + 1);
                Ok(())
            },
        );
        assert_eq!(result, Err(ModelError::Stopped));
        assert_eq!(sent.get(), 2);
    }

    #[test]
    fn audio_over_thirty_seconds_is_rejected_before_upload() {
        let sound = Sound::new(24_000, vec![0; 24_000 * 31]);
        let mut sent = false;
        let result = append_audio_events(&sound, &mut || Ok(()), |_| {
            sent = true;
            Ok(())
        });
        assert!(matches!(result, Err(ModelError::Unreadable(_))));
        assert!(!sent);
    }

    #[test]
    fn explicit_camera_context_is_the_second_image_after_the_screen() {
        let size = Size::new(64, 36);
        let display = Display {
            id: 1,
            origin: Point::new(0, 0),
            size,
            primary: true,
        };
        let screen = Frame::new(display, size, vec![128; 4 * 64 * 36]).unwrap();
        let image = image::RgbImage::from_pixel(32, 18, image::Rgb([84, 120, 156]));
        let mut jpeg = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        let camera = CameraFrame {
            width: 32,
            height: 18,
            jpeg: jpeg.into_inner().into(),
        };

        let content = visual_context(
            &Ask {
                goal: "check the user-facing setup",
                picture: &screen,
                camera: Some(&camera),
                controls: "",
                past: &[],
            },
            768,
            "low",
        )
        .unwrap();

        assert_eq!(content[1]["type"], "input_image");
        assert!(content[2]["text"].as_str().unwrap().contains("live camera still"));
        assert_eq!(content[3]["type"], "input_image");
        assert!(content[3]["image_url"].as_str().unwrap().starts_with("data:image/jpeg;base64,/9j/"));
    }
}
