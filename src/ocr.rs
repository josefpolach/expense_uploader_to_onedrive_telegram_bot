/// Result of an OCR or text-extraction pass.
pub struct OcrResult {
    /// Extracted text. May be empty if extraction produced nothing.
    pub text: String,
    /// `true` when text was pulled from a PDF text layer (digital-born).
    /// `false` when Tesseract was used (scanned/image document or photo).
    pub is_digital: bool,
}

/// Minimum characters (after trimming) that must be present in a PDF text
/// extraction result to treat the document as digital-born. Below this
/// threshold the document is considered scanned and Tesseract is used.
#[cfg(feature = "ocr")]
const DIGITAL_THRESHOLD: usize = 50;

/// Extract text from `data`. `mime_type` is used to distinguish PDFs from
/// images; `file_name` is used as a fallback when the MIME type is absent.
///
/// When the `ocr` Cargo feature is **disabled** this always returns an empty
/// `OcrResult` instantly — no system libraries are needed.
///
/// When the `ocr` feature is **enabled** the function runs CPU-intensive work
/// inside `tokio::task::spawn_blocking` so it never stalls the async executor.
pub async fn extract_text(data: Vec<u8>, mime_type: Option<&str>, file_name: &str) -> OcrResult {
    #[cfg(feature = "ocr")]
    {
        let is_pdf = mime_type.map(|m| m == "application/pdf").unwrap_or(false)
            || file_name.to_lowercase().ends_with(".pdf");

        if is_pdf {
            let pdf_data = data.clone();
            let pdf_text = tokio::task::spawn_blocking(move || try_pdf_text(&pdf_data))
                .await
                .unwrap_or_default();

            if pdf_text.trim().len() >= DIGITAL_THRESHOLD {
                tracing::info!(chars = pdf_text.trim().len(), "Digital PDF — text layer extracted");
                return OcrResult {
                    text: pdf_text,
                    is_digital: true,
                };
            }

            tracing::info!(
                chars = pdf_text.trim().len(),
                threshold = DIGITAL_THRESHOLD,
                "PDF text layer below threshold — falling back to Tesseract"
            );
        }

        let ocr_text = tokio::task::spawn_blocking(move || run_tesseract(data))
            .await
            .unwrap_or_default();

        tracing::info!(chars = ocr_text.trim().len(), "Tesseract OCR completed");

        OcrResult {
            text: ocr_text,
            is_digital: false,
        }
    }

    #[cfg(not(feature = "ocr"))]
    {
        let _ = (data, mime_type, file_name); // suppress unused warnings
        OcrResult {
            text: String::new(),
            is_digital: false,
        }
    }
}

#[cfg(feature = "ocr")]
fn try_pdf_text(data: &[u8]) -> String {
    match pdf_extract::extract_text_from_mem(data) {
        Ok(text) => text,
        Err(e) => {
            tracing::warn!(error = %e, "PDF text extraction failed");
            String::new()
        }
    }
}

#[cfg(feature = "ocr")]
fn run_tesseract(data: Vec<u8>) -> String {
    // Language string: English + Czech + Slovak + German
    let mut api = match leptess::LepTess::new(None, "eng+ces+slk+deu") {
        Ok(api) => api,
        Err(e) => {
            tracing::error!(error = %e, "Tesseract initialisation failed");
            return String::new();
        }
    };

    if let Err(e) = api.set_image_from_mem(&data) {
        tracing::warn!(error = %e, "Tesseract could not load image");
        return String::new();
    }

    api.get_utf8_text().unwrap_or_default()
}
