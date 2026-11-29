//! Fully in-process OCR. The RTen models are embedded into Jushot at compile time.
//! No Tesseract installation, shared-library loading, network service, OCR binary
//! or model/data files are required on the target machine.
use crate::state::AppState;
use anyhow::{Context, Result};
use gtk::glib;
use image::RgbaImage;
use ocrs::{ImageSource, OcrEngine, OcrEngineParams};
use rten::Model;
use std::cell::RefCell;
use std::rc::Rc;

// Verified model weights are provisioned by build.rs. They are embedded in the
// executable, rather than downloaded or read from disk by the running app.
const DETECTION_MODEL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/text-detection.rten"));
const RECOGNITION_MODEL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/text-recognition.rten"));

fn recognize(image: RgbaImage) -> Result<String> {
    let (width, height) = image.dimensions();
    // Process rendered pixels, not the original image, so permanent redactions
    // remain redacted when OCR is invoked after editing.
    let rgb = image::DynamicImage::ImageRgba8(image).into_rgb8();
    let source = ImageSource::from_bytes(rgb.as_raw(), (width, height))
        .context("Unable to prepare OCR image")?;
    let detection = Model::load_static_slice(DETECTION_MODEL)
        .context("Unable to load built-in OCR detection model")?;
    let recognition = Model::load_static_slice(RECOGNITION_MODEL)
        .context("Unable to load built-in OCR recognition model")?;
    let engine = OcrEngine::new(OcrEngineParams {
        detection_model: Some(detection),
        recognition_model: Some(recognition),
        ..Default::default()
    }).context("Unable to initialize built-in OCR")?;
    let input = engine.prepare_input(source).context("Unable to prepare OCR input")?;
    Ok(engine.get_text(&input).context("Text recognition failed")?.trim().to_owned())
}

pub fn recognize_selection(state: &Rc<RefCell<AppState>>) {
    let crop = {
        let st = state.borrow();
        crate::export::render_selection(&st)
    };
    let Some(crop) = crop else {
        crate::export::notify("Select an area to extract text");
        return;
    };
    crate::finish_session(state);
    // Model inference is CPU-intensive. Never block GTK's UI thread.
    std::thread::spawn(move || {
        let result = recognize(crop);
        glib::idle_add_once(move || match result {
            Ok(text) if !text.is_empty() => crate::export::copy_text(&text),
            Ok(_) => crate::export::notify("No text detected in this region"),
            Err(error) => {
                eprintln!("jushot OCR: {error:#}");
                crate::export::notify(&format!("OCR failed: {error}"));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn models_are_embedded() {
        assert!(!super::DETECTION_MODEL.is_empty());
        assert!(!super::RECOGNITION_MODEL.is_empty());
    }

    #[test]
    fn embedded_models_load_and_run_on_a_blank_image() {
        super::recognize(image::RgbaImage::from_pixel(64, 32, image::Rgba([255, 255, 255, 255])))
            .expect("built-in OCR models load and run");
    }
}
