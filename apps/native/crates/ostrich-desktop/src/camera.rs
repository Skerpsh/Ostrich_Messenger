//! The camera, for video calls: its frames go to the call (libwebrtc's
//! video source) and to the call screen as this side's picture. On Linux
//! through Video4Linux, on Windows through Media Foundation.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;

use libwebrtc::native::yuv_helper;
use libwebrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
use libwebrtc::video_source::native::NativeVideoSource;
use nokhwa::utils::{ApiBackend, CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType, Resolution};

/// A picture for the screen: width, height and RGBA bytes.
pub type Picture = (u32, u32, Vec<u8>);

/// The camera while it is on; off when dropped.
pub struct Capture {
    stop: Arc<AtomicBool>,
    to: Arc<Mutex<Option<NativeVideoSource>>>,
    thread: Option<JoinHandle<()>>,
}

impl Capture {
    /// Turns the first camera on; `preview` gets this side's picture
    /// (mirrored, as in a mirror). An error to show if it can't be used.
    pub fn start(preview: impl Fn(Picture) + Send + 'static) -> Result<Capture, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let to: Arc<Mutex<Option<NativeVideoSource>>> = Arc::default();
        let (ready, started) = mpsc::channel();
        let thread = {
            let (stop, to) = (stop.clone(), to.clone());
            std::thread::Builder::new()
                .name("camera".into())
                .spawn(move || run(&stop, &to, &ready, &preview))
                .map_err(|e| e.to_string())?
        };
        match started.recv() {
            Ok(Ok(())) => Ok(Capture {
                stop,
                to,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err("The camera is busy or not available".into()),
        }
    }

    /// The call the frames go to (none yet while an incoming call rings).
    pub fn send_to(&self, source: NativeVideoSource) {
        *self.to.lock().unwrap() = Some(source);
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// How many cameras there are.
pub fn count() -> usize {
    nokhwa::query(ApiBackend::Auto).map(|c| c.len()).unwrap_or(0)
}

fn run(stop: &AtomicBool, to: &Mutex<Option<NativeVideoSource>>, ready: &mpsc::Sender<Result<(), String>>, preview: &dyn Fn(Picture)) {
    if count() == 0 {
        let _ = ready.send(Err("No camera found".into()));
        return;
    }
    // 720p at 30 frames a second, or what is nearest; the formats read here.
    let formats = [FrameFormat::MJPEG, FrameFormat::YUYV, FrameFormat::NV12, FrameFormat::RAWRGB];
    let wanted = CameraFormat::new(Resolution::new(1280, 720), FrameFormat::MJPEG, 30);
    let requested = RequestedFormat::with_formats(RequestedFormatType::Closest(wanted), &formats);
    let mut camera = match nokhwa::Camera::new(CameraIndex::Index(0), requested).and_then(|mut c| c.open_stream().map(|()| c)) {
        Ok(c) => c,
        Err(_) => {
            let _ = ready.send(Err("The camera is busy or not available".into()));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    let mut shown = std::time::Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let Ok(frame) = camera.frame() else { break };
        let res = frame.resolution();
        let Some(rgba) = to_rgba(frame.source_frame_format(), frame.buffer(), res.width(), res.height()) else {
            continue;
        };
        let (w, h) = (res.width(), res.height());
        if let Some(source) = to.lock().unwrap().as_ref() {
            source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, to_i420(&rgba, w, h)));
        }
        // The screen's picture, up to 15 a second.
        if shown.elapsed().as_millis() >= 66 {
            shown = std::time::Instant::now();
            preview((w, h, mirrored(&rgba, w, h)));
        }
    }
    let _ = camera.stop_stream();
}

/// A camera frame as RGBA; `None` if it can't be read.
pub fn to_rgba(format: FrameFormat, data: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    let (wu, hu) = (w as usize, h as usize);
    match format {
        FrameFormat::MJPEG => {
            let img = image::load_from_memory_with_format(data, image::ImageFormat::Jpeg).ok()?;
            (img.width() == w && img.height() == h).then(|| img.into_rgba8().into_raw())
        }
        FrameFormat::YUYV => {
            if data.len() < wu * hu * 2 {
                return None;
            }
            let mut out = vec![255u8; wu * hu * 4];
            for (pair, px) in data
                .as_chunks::<4>()
                .0
                .iter()
                .zip(out.as_chunks_mut::<8>().0.iter_mut())
                .take(wu * hu / 2)
            {
                let (u, v) = (pair[1], pair[3]);
                px[0..3].copy_from_slice(&yuv_to_rgb(pair[0], u, v));
                px[4..7].copy_from_slice(&yuv_to_rgb(pair[2], u, v));
            }
            Some(out)
        }
        FrameFormat::NV12 => {
            let (y, uv) = (wu * hu, wu * hu.div_ceil(2));
            if data.len() < y + uv {
                return None;
            }
            let mut out = vec![0u8; wu * hu * 4];
            yuv_helper::nv12_to_abgr(&data[..y], w, &data[y..y + uv], w, &mut out, w * 4, w as i32, h as i32);
            Some(out)
        }
        FrameFormat::RAWRGB => {
            if data.len() < wu * hu * 3 {
                return None;
            }
            Some(
                data.as_chunks::<3>()
                    .0
                    .iter()
                    .take(wu * hu)
                    .flat_map(|p| [p[0], p[1], p[2], 255])
                    .collect(),
            )
        }
        _ => None,
    }
}

/// BT.601, the cameras' limited range.
fn yuv_to_rgb(y: u8, u: u8, v: u8) -> [u8; 3] {
    let c = (i32::from(y) - 16) * 298;
    let (d, e) = (i32::from(u) - 128, i32::from(v) - 128);
    let clamp = |x: i32| ((x + 128) >> 8).clamp(0, 255) as u8;
    [clamp(c + 409 * e), clamp(c - 100 * d - 208 * e), clamp(c + 516 * d)]
}

/// RGBA (libyuv's "ABGR") to what the encoder takes.
pub fn to_i420(rgba: &[u8], w: u32, h: u32) -> I420Buffer {
    let mut buffer = I420Buffer::new(w, h);
    let (sy, su, sv) = buffer.strides();
    let (y, u, v) = buffer.data_mut();
    yuv_helper::abgr_to_i420(rgba, w * 4, y, sy, u, su, v, sv, w as i32, h as i32);
    buffer
}

pub fn mirrored(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    let row = w as usize * 4;
    let mut out = Vec::with_capacity(rgba.len());
    for line in rgba.chunks_exact(row).take(h as usize) {
        for px in line.as_chunks::<4>().0.iter().rev() {
            out.extend_from_slice(px);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yuyv_reads_as_colours() {
        // Two pixels of white, two of a pure red.
        let data = [235, 128, 235, 128, 81, 90, 81, 240];
        let rgba = to_rgba(FrameFormat::YUYV, &data, 4, 1).unwrap();
        assert!(rgba[0..3].iter().all(|&c| c >= 250));
        assert!(rgba[8] > 240 && rgba[9] < 15 && rgba[10] < 15);
        assert_eq!(rgba[11], 255);
    }

    #[test]
    fn mirror_flips_rows() {
        let rgba: Vec<u8> = (0..16).collect();
        assert_eq!(mirrored(&rgba, 2, 2), [4, 5, 6, 7, 0, 1, 2, 3, 12, 13, 14, 15, 8, 9, 10, 11]);
    }
}
