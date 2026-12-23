use crate::platform::Image;
use crate::{Error, ErrorKind, Result};

pub fn png(image: &Image) -> Result<Vec<u8>> {
    let failed = |e: &dyn std::fmt::Display| Error::new(ErrorKind::Failed, format!("The picture could not be made: {e}."));
    if image.width == 0 || image.height == 0 || image.bgrx.len() != image.width as usize * image.height as usize * 4 {
        return Err(failed(&"the screen gave no usable picture"));
    }
    let mut rgb = vec![0; image.bgrx.len() / 4 * 3];
    for (to, [blue, green, red, _]) in rgb.as_chunks_mut::<3>().0.iter_mut().zip(image.bgrx.as_chunks::<4>().0) {
        *to = [*red, *green, *blue];
    }
    let mut file = Vec::with_capacity(rgb.len() / 8);
    let mut encoder = png::Encoder::new(&mut file, image.width, image.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(|e| failed(&e))?;
    writer.write_image_data(&rgb).map_err(|e| failed(&e))?;
    writer.finish().map_err(|e| failed(&e))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_and_size_survive() {
        let file = png(&Image { width: 2, height: 1, bgrx: vec![1, 2, 3, 0, 4, 5, 6, 0] }).unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(file)).read_info().unwrap();
        let mut rgb = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut rgb).unwrap();
        assert_eq!((info.width, info.height), (2, 1));
        assert_eq!(rgb, [3, 2, 1, 6, 5, 4]);
    }

    #[test]
    fn a_picture_of_the_wrong_size_is_an_error() {
        assert!(png(&Image { width: 2, height: 2, bgrx: vec![0; 4] }).is_err());
        assert!(png(&Image { width: 0, height: 0, bgrx: Vec::new() }).is_err());
    }
}
