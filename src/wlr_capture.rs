use anyhow::{bail, Context, Result};
use image::{Rgba, RgbaImage};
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

pub fn capture_outputs(connection: &WayshotConnection) -> Result<Vec<(String, RgbaImage)>> {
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
    let row_bytes = format.width as usize * 4;
    if (format.stride as usize) < row_bytes
        || bytes.len() < format.stride as usize * format.height as usize
    {
        bail!("invalid screencopy stride or buffer length");
    }

    let mut image = RgbaImage::new(format.width, format.height);
    for y in 0..format.height as usize {
        let source = &bytes[y * format.stride as usize..y * format.stride as usize + row_bytes];
        for (x, pixel) in source.chunks_exact(4).enumerate() {
            let rgba = match format.format {
                wl_shm::Format::Xrgb8888 => [pixel[2], pixel[1], pixel[0], 255],
                wl_shm::Format::Argb8888 => [pixel[2], pixel[1], pixel[0], pixel[3]],
                wl_shm::Format::Xbgr8888 => [pixel[0], pixel[1], pixel[2], 255],
                wl_shm::Format::Abgr8888 => [pixel[0], pixel[1], pixel[2], pixel[3]],
                _ => unreachable!("format validated before conversion"),
            };
            image.put_pixel(x as u32, y as u32, Rgba(rgba));
        }
    }
    Ok(image)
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
