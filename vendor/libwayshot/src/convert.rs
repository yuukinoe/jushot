use image::ColorType;
use wayland_client::protocol::wl_shm;

pub trait Convert {
    /// Convert raw image data into output type, return said type
    fn convert_inplace(&self, data: &mut [u8]) -> ColorType;
}

#[derive(Default)]
struct ConvertBGR10 {}

struct ConvertNone {
    force_opaque: bool,
}

struct ConvertRGB8 {
    force_opaque: bool,
}

#[derive(Default)]
struct ConvertBGR888 {}

const SHIFT10BITS_1: u32 = 20;
const SHIFT10BITS_2: u32 = 10;

/// Creates format converter based of input format, return None if conversion
/// isn't possible. Conversion is happening inplace.
pub fn create_converter(format: wl_shm::Format) -> Option<Box<dyn Convert>> {
    match format {
        wl_shm::Format::Xbgr8888 => Some(Box::new(ConvertNone { force_opaque: true })),
        wl_shm::Format::Abgr8888 => Some(Box::new(ConvertNone {
            force_opaque: false,
        })),
        wl_shm::Format::Xrgb8888 => Some(Box::new(ConvertRGB8 { force_opaque: true })),
        wl_shm::Format::Argb8888 => Some(Box::new(ConvertRGB8 {
            force_opaque: false,
        })),
        wl_shm::Format::Xbgr2101010 | wl_shm::Format::Abgr2101010 => {
            Some(Box::<ConvertBGR10>::default())
        }
        wl_shm::Format::Bgr888 => Some(Box::<ConvertBGR888>::default()),
        _ => None,
    }
}

impl Convert for ConvertNone {
    fn convert_inplace(&self, data: &mut [u8]) -> ColorType {
        if self.force_opaque {
            for chunk in data.chunks_exact_mut(4) {
                chunk[3] = 255;
            }
        }
        ColorType::Rgba8
    }
}

impl Convert for ConvertRGB8 {
    fn convert_inplace(&self, data: &mut [u8]) -> ColorType {
        for chunk in data.chunks_exact_mut(4) {
            chunk.swap(0, 2);
            if self.force_opaque {
                chunk[3] = 255;
            }
        }
        ColorType::Rgba8
    }
}

/// Simple conversion from 10 to 8 bits for one channel
fn convert10_to_8(color: u32) -> u8 {
    ((color >> 2) & 255) as u8
}

impl Convert for ConvertBGR10 {
    fn convert_inplace(&self, data: &mut [u8]) -> ColorType {
        for chunk in data.chunks_exact_mut(4) {
            let pixel = ((chunk[3] as u32) << 24)
                | ((chunk[2] as u32) << 16)
                | ((chunk[1] as u32) << 8)
                | chunk[0] as u32;
            let r = convert10_to_8(pixel >> SHIFT10BITS_1);
            let g = convert10_to_8(pixel >> SHIFT10BITS_2);
            let b = convert10_to_8(pixel);
            chunk[0] = b;
            chunk[1] = g;
            chunk[2] = r;
            chunk[3] = 255;
        }
        ColorType::Rgba8
    }
}

impl Convert for ConvertBGR888 {
    fn convert_inplace(&self, _data: &mut [u8]) -> ColorType {
        ColorType::Rgb8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xrgb_is_converted_to_opaque_rgba() {
        let converter = create_converter(wl_shm::Format::Xrgb8888).unwrap();
        let mut pixels = [30, 20, 10, 0, 60, 50, 40, 127];

        assert_eq!(converter.convert_inplace(&mut pixels), ColorType::Rgba8);
        assert_eq!(pixels, [10, 20, 30, 255, 40, 50, 60, 255]);
    }

    #[test]
    fn xbgr_is_made_opaque_without_swapping_channels() {
        let converter = create_converter(wl_shm::Format::Xbgr8888).unwrap();
        let mut pixels = [10, 20, 30, 0, 40, 50, 60, 127];

        assert_eq!(converter.convert_inplace(&mut pixels), ColorType::Rgba8);
        assert_eq!(pixels, [10, 20, 30, 255, 40, 50, 60, 255]);
    }

    #[test]
    fn argb_preserves_real_alpha() {
        let converter = create_converter(wl_shm::Format::Argb8888).unwrap();
        let mut pixel = [30, 20, 10, 127];

        converter.convert_inplace(&mut pixel);
        assert_eq!(pixel, [10, 20, 30, 127]);
    }
}
