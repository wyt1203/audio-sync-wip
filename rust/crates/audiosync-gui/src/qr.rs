//! QR matrix generation for the pairing QR (qrcode crate, no image feature).

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    pub width: usize,
    /// Row-major, width * width; true = dark module.
    pub modules: Vec<bool>,
}

impl QrMatrix {
    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        if x >= self.width || y >= self.width {
            return false;
        }
        self.modules
            .get(y * self.width + x)
            .copied()
            .unwrap_or(false)
    }
}

pub fn qr_matrix(data: &str) -> Result<QrMatrix, String> {
    if data.is_empty() {
        return Err("QR data is empty".to_string());
    }
    let code =
        qrcode::QrCode::new(data.as_bytes()).map_err(|err| format!("QR encode error: {err:?}"))?;
    let width = code.width();
    let colors = code.to_colors();
    if colors.len() != width * width {
        return Err("QR module count mismatch".to_string());
    }
    let modules = colors
        .into_iter()
        .map(|color| color == qrcode::Color::Dark)
        .collect();
    Ok(QrMatrix { width, modules })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_matrix_for_pairing_uri() {
        let uri = "audiosync://pair?host=127.0.0.1&port=29161&id=abc&t=token&exp=999";
        let matrix = qr_matrix(uri).expect("QR should encode");
        assert!(matrix.width >= 21);
        assert_eq!(matrix.modules.len(), matrix.width * matrix.width);
        assert!(matrix.modules.iter().any(|dark| *dark));
        assert!(matrix.modules.iter().any(|dark| !*dark));
        assert!(!matrix.is_dark(usize::MAX, 0));
    }

    #[test]
    fn handles_long_uri_without_panic() {
        let uri = format!(
            "audiosync://pair?host=127.0.0.1&port=29161&id={}&t={}&exp=999",
            "d".repeat(120),
            "t".repeat(200)
        );
        let matrix = qr_matrix(&uri).expect("long URI should encode");
        assert!(matrix.width >= 21);
        assert_eq!(matrix.modules.len(), matrix.width * matrix.width);
    }

    #[test]
    fn rejects_empty_payload() {
        assert!(qr_matrix("").is_err());
    }
}
