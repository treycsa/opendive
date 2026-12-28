use std::io::Cursor;

use opendive_core::CameraFrame;

pub fn camera_frame() -> CameraFrame {
    let image = image::RgbImage::from_pixel(32, 18, image::Rgb([84, 120, 156]));
    let mut jpeg = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
    CameraFrame {
        width: 32,
        height: 18,
        jpeg: jpeg.into_inner().into(),
    }
}
