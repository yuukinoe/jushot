use crate::state::Monitor;
use anyhow::{bail, Context, Result};
use image::RgbaImage;
use libwayshot::output::OutputInfo;
use libwayshot::WayshotConnection;
use memmap2::Mmap;
use std::os::fd::AsFd;
use wayland_client::protocol::{
    wl_buffer::WlBuffer,
    wl_output::Transform,
    wl_shm::{self, WlShm},
    wl_shm_pool::WlShmPool,
};
use wayland_client::{delegate_noop, Dispatch, QueueHandle, WEnum};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

pub type Connection = WayshotConnection;

#[derive(Clone, Copy, Debug)]
struct FrameFormat {
    format: wl_shm::Format,
    width: u32,
    height: u32,
    stride: u32,
}

#[derive(Default)]
struct CaptureState {
    format: Option<FrameFormat>,
    buffer_done: bool,
    ready: bool,
    failed: bool,
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for CaptureState {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _data: &(),
        _connection: &wayland_client::Connection,
        _queue_handle: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format: WEnum::Value(format),
                width,
                height,
                stride,
            } => {
                state.format = Some(FrameFormat {
                    format,
                    width,
                    height,
                    stride,
                });
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => state.buffer_done = true,
            zwlr_screencopy_frame_v1::Event::Ready { .. } => state.ready = true,
            zwlr_screencopy_frame_v1::Event::Failed => state.failed = true,
            _ => {}
        }
    }
}

delegate_noop!(CaptureState: ignore WlShm);
delegate_noop!(CaptureState: ignore WlShmPool);
delegate_noop!(CaptureState: ignore WlBuffer);
delegate_noop!(CaptureState: ignore ZwlrScreencopyManagerV1);

pub fn connect() -> Result<Connection> {
    WayshotConnection::new().context("cannot connect to Wayland")
}

pub fn monitors(connection: &Connection) -> Result<Vec<Monitor>> {
    Ok(connection
        .get_all_outputs()
        .iter()
        .map(|output| {
            let physical = output.physical_size();
            let logical = output.logical_size();
            let position = output.logical_position();
            let transform = transform_number(output.transform);
            let rotated = matches!(transform, 1 | 3 | 5 | 7);
            let scale = if rotated {
                physical.width as f64 / logical.height.max(1) as f64
            } else {
                physical.width as f64 / logical.width.max(1) as f64
            };

            Monitor {
                name: output.name.clone(),
                x: position.x,
                y: position.y,
                width: physical.width as i32,
                height: physical.height as i32,
                scale,
                transform,
            }
        })
        .collect())
}

fn transform_number(transform: Transform) -> i32 {
    match transform {
        Transform::Normal => 0,
        Transform::_90 => 1,
        Transform::_180 => 2,
        Transform::_270 => 3,
        Transform::Flipped => 4,
        Transform::Flipped90 => 5,
        Transform::Flipped180 => 6,
        Transform::Flipped270 => 7,
        _ => 0,
    }
}

pub fn capture_outputs(connection: &Connection) -> Result<Vec<(String, RgbaImage)>> {
    std::thread::scope(|scope| {
        let jobs = connection
            .get_all_outputs()
            .iter()
            .map(|output| {
                scope.spawn(move || {
                    capture_output(connection, output)
                        .map(|image| {
                            (
                                output.name.clone(),
                                transform_image(image, output.transform),
                            )
                        })
                        .with_context(|| format!("failed to capture output {}", output.name))
                })
            })
            .collect::<Vec<_>>();

        jobs.into_iter()
            .map(|job| {
                job.join()
                    .map_err(|_| anyhow::anyhow!("screencopy worker panicked"))?
            })
            .collect()
    })
}

fn capture_output(connection: &WayshotConnection, output: &OutputInfo) -> Result<RgbaImage> {
    let mut event_queue = connection.conn.new_event_queue::<CaptureState>();
    let queue_handle = event_queue.handle();
    let manager = connection
        .globals
        .bind::<ZwlrScreencopyManagerV1, _, _>(&queue_handle, 3..=3, ())
        .context("compositor does not expose wlr-screencopy v3")?;
    let shm = connection
        .globals
        .bind::<WlShm, _, _>(&queue_handle, 1..=1, ())
        .context("compositor does not expose wl_shm")?;

    let frame = manager.capture_output(0, &output.wl_output, &queue_handle, ());
    let mut state = CaptureState::default();
    while !state.buffer_done && !state.failed {
        event_queue
            .blocking_dispatch(&mut state)
            .context("failed while waiting for screencopy buffer format")?;
    }
    if state.failed {
        bail!("compositor rejected the screencopy request");
    }

    let format = state
        .format
        .context("compositor did not advertise a SHM buffer format")?;
    ensure_supported_format(format.format)?;
    let byte_len = (format.stride as usize)
        .checked_mul(format.height as usize)
        .context("screencopy buffer size overflow")?;
    let file = tempfile::tempfile().context("failed to create screencopy SHM file")?;
    file.set_len(byte_len as u64)
        .context("failed to size screencopy SHM file")?;

    let pool = shm.create_pool(
        file.as_fd(),
        i32::try_from(byte_len).context("screencopy buffer is too large")?,
        &queue_handle,
        (),
    );
    let buffer = pool.create_buffer(
        0,
        format.width as i32,
        format.height as i32,
        format.stride as i32,
        format.format,
        &queue_handle,
        (),
    );
    frame.copy(&buffer);

    while !state.ready && !state.failed {
        event_queue
            .blocking_dispatch(&mut state)
            .context("failed while copying the compositor frame")?;
    }
    if state.failed {
        bail!("compositor failed to copy the frame");
    }

    let mmap = unsafe { Mmap::map(&file) }.context("failed to map screencopy SHM buffer")?;
    let image = rgba_from_shm(&mmap, format)?;
    drop(mmap);

    // Wayland proxy Drop does not send protocol destructor requests. Without
    // these, every screenshot leaves frame/buffer/pool objects alive in the
    // compositor for the lifetime of the resident connection.
    frame.destroy();
    buffer.destroy();
    pool.destroy();
    manager.destroy();

    Ok(image)
}

fn ensure_supported_format(format: wl_shm::Format) -> Result<()> {
    match format {
        wl_shm::Format::Xrgb8888
        | wl_shm::Format::Argb8888
        | wl_shm::Format::Xbgr8888
        | wl_shm::Format::Abgr8888 => Ok(()),
        other => bail!("unsupported screencopy SHM format: {other:?}"),
    }
}

fn rgba_from_shm(bytes: &[u8], format: FrameFormat) -> Result<RgbaImage> {
    if format.width == 0 || format.height == 0 {
        bail!("compositor returned an empty screencopy buffer");
    }
    let row_bytes = format.width as usize * 4;
    if (format.stride as usize) < row_bytes
        || bytes.len() < format.stride as usize * format.height as usize
    {
        bail!("invalid screencopy stride or buffer length");
    }

    // Process scanlines directly in the output buffer. ImageBuffer::put_pixel
    // does bounds/index arithmetic per pixel and is expensive for 4K captures.
    // The protocol's stride can include row padding; never copy that padding
    // into the packed RGBA image.
    let mut pixels = vec![0u8; row_bytes * format.height as usize];
    for (y, target) in pixels.chunks_exact_mut(row_bytes).enumerate() {
        let start = y * format.stride as usize;
        let source = &bytes[start..start + row_bytes];
        match format.format {
            wl_shm::Format::Xrgb8888 | wl_shm::Format::Argb8888 => {
                let opaque = format.format == wl_shm::Format::Xrgb8888;
                for (out, input) in target.chunks_exact_mut(4).zip(source.chunks_exact(4)) {
                    out[0] = input[2];
                    out[1] = input[1];
                    out[2] = input[0];
                    out[3] = if opaque { 255 } else { input[3] };
                }
            }
            wl_shm::Format::Xbgr8888 | wl_shm::Format::Abgr8888 => {
                let opaque = format.format == wl_shm::Format::Xbgr8888;
                target.copy_from_slice(source);
                if opaque {
                    for out in target.chunks_exact_mut(4) {
                        out[3] = 255;
                    }
                }
            }
            _ => unreachable!("format validated before conversion"),
        }
    }
    RgbaImage::from_raw(format.width, format.height, pixels)
        .context("failed to construct RGBA capture image")
}

fn transform_image(image: RgbaImage, transform: Transform) -> RgbaImage {
    match transform {
        Transform::_90 => image::imageops::rotate90(&image),
        Transform::_180 => image::imageops::rotate180(&image),
        Transform::_270 => image::imageops::rotate270(&image),
        Transform::Flipped => image::imageops::flip_horizontal(&image),
        Transform::Flipped90 => {
            image::imageops::rotate90(&image::imageops::flip_horizontal(&image))
        }
        Transform::Flipped180 => {
            image::imageops::rotate180(&image::imageops::flip_horizontal(&image))
        }
        Transform::Flipped270 => {
            image::imageops::rotate270(&image::imageops::flip_horizontal(&image))
        }
        _ => image,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argb_and_abgr_conversion_preserves_alpha_and_channel_order() {
        let argb = FrameFormat {
            format: wl_shm::Format::Argb8888,
            width: 1, height: 1, stride: 4,
        };
        assert_eq!(rgba_from_shm(&[30, 20, 10, 80], argb).unwrap().get_pixel(0, 0).0,
            [10, 20, 30, 80]);
        let abgr = FrameFormat { format: wl_shm::Format::Abgr8888, ..argb };
        assert_eq!(rgba_from_shm(&[10, 20, 30, 80], abgr).unwrap().get_pixel(0, 0).0,
            [10, 20, 30, 80]);
        let xbgr = FrameFormat { format: wl_shm::Format::Xbgr8888, ..argb };
        assert_eq!(rgba_from_shm(&[10, 20, 30, 0], xbgr).unwrap().get_pixel(0, 0).0,
            [10, 20, 30, 255]);
    }

    #[test]
    fn xrgb_conversion_honors_stride_and_forces_opaque_alpha() {
        let format = FrameFormat {
            format: wl_shm::Format::Xrgb8888,
            width: 2,
            height: 2,
            stride: 12,
        };
        let bytes = [
            30, 20, 10, 0, 60, 50, 40, 127, 9, 9, 9, 9, 90, 80, 70, 1, 120, 110, 100, 2, 8, 8, 8, 8,
        ];

        let image = rgba_from_shm(&bytes, format).unwrap();
        assert_eq!(image.get_pixel(0, 0).0, [10, 20, 30, 255]);
        assert_eq!(image.get_pixel(1, 0).0, [40, 50, 60, 255]);
        assert_eq!(image.get_pixel(0, 1).0, [70, 80, 90, 255]);
        assert_eq!(image.get_pixel(1, 1).0, [100, 110, 120, 255]);
    }
}
