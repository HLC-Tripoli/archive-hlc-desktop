use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;

use crate::{ScannedPage, ScannerError};

/// Parses pixel `(width, height)` from a JPEG byte stream by scanning SOF markers.
pub fn parse_jpeg_dimensions(bytes: &[u8]) -> Result<(u32, u32), ScannerError> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return Err(ScannerError::InvalidImage(
            "Expected JPEG image starting with SOI marker (FF D8)".to_string(),
        ));
    }

    let mut i = 2;
    while i + 1 < bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        // Skip fill bytes (0xFF)
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;

        // Markers without length payload
        if marker == 0xD8 || marker == 0xD9 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        // Start of Scan: image dimensions must precede SOS
        if marker == 0xDA {
            break;
        }

        if i + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > bytes.len() {
            break;
        }

        // SOF0..SOF3, SOF5..SOF7, SOF9..SOF11, SOF13..SOF15 contain image dimensions
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof {
            if seg_len < 7 {
                return Err(ScannerError::InvalidImage(
                    "Truncated JPEG SOF segment".to_string(),
                ));
            }
            let height = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
            let width = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            if width == 0 || height == 0 {
                return Err(ScannerError::InvalidImage(
                    "JPEG reports zero width or height".to_string(),
                ));
            }
            return Ok((width, height));
        }

        i += seg_len;
    }

    Err(ScannerError::InvalidImage(
        "Could not locate JPEG SOF dimensions header".to_string(),
    ))
}

/// Builds a valid multi-page PDF 1.4 embedding each JPEG stream directly with `/DCTDecode`.
/// Pages are sized to fit nicely within A4 bounds (595.28 x 841.89 pt) while preserving aspect ratio.
pub fn build_pdf_from_jpeg_bytes(jpegs: &[Vec<u8>]) -> Result<Vec<u8>, ScannerError> {
    if jpegs.is_empty() {
        return Err(ScannerError::Pdf("Cannot build PDF from zero pages".to_string()));
    }

    let mut page_dims = Vec::with_capacity(jpegs.len());
    for img in jpegs {
        page_dims.push(parse_jpeg_dimensions(img)?);
    }

    // Object numbering:
    // 1 = Catalog
    // 2 = Pages
    // For page i (0-based):
    //   page_obj    = 3 + i * 3
    //   content_obj = 4 + i * 3
    //   img_obj     = 5 + i * 3
    let total_objects = 2 + jpegs.len() * 3;
    let mut out: Vec<u8> = Vec::with_capacity(jpegs.iter().map(|b| b.len() + 512).sum());
    let mut offsets: Vec<usize> = vec![0; total_objects + 1];

    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let push_obj = |out: &mut Vec<u8>, offsets: &mut [usize], id: usize, body: &[u8]| {
        offsets[id] = out.len();
        out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        if !body.ends_with(b"\n") {
            out.push(b'\n');
        }
        out.extend_from_slice(b"endobj\n");
    };

    // 1: Catalog
    push_obj(&mut out, &mut offsets, 1, b"<< /Type /Catalog /Pages 2 0 R >>");

    // 2: Pages
    let kids: String = (0..jpegs.len())
        .map(|i| format!("{} 0 R", 3 + i * 3))
        .collect::<Vec<_>>()
        .join(" ");
    let pages_body = format!(
        "<< /Type /Pages /Kids [ {kids} ] /Count {} >>",
        jpegs.len()
    );
    push_obj(&mut out, &mut offsets, 2, pages_body.as_bytes());

    // A4 points
    const A4_W: f64 = 595.28;
    const A4_H: f64 = 841.89;

    for (i, (img, (px_w, px_h))) in jpegs.iter().zip(page_dims.iter()).enumerate() {
        let page_id = 3 + i * 3;
        let content_id = 4 + i * 3;
        let img_id = 5 + i * 3;

        // Match orientation to image
        let (page_w, page_h) = if *px_w > *px_h {
            (A4_H, A4_W)
        } else {
            (A4_W, A4_H)
        };
        let scale = (page_w / (*px_w as f64)).min(page_h / (*px_h as f64));
        let draw_w = (*px_w as f64) * scale;
        let draw_h = (*px_h as f64) * scale;
        let off_x = (page_w - draw_w) / 2.0;
        let off_y = (page_h - draw_h) / 2.0;

        let page_body = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {page_w:.2} {page_h:.2}] \
             /Resources << /XObject << /Im{i} {img_id} 0 R >> >> \
             /Contents {content_id} 0 R >>"
        );
        push_obj(&mut out, &mut offsets, page_id, page_body.as_bytes());

        let cmd = format!("q\n{draw_w:.2} 0 0 {draw_h:.2} {off_x:.2} {off_y:.2} cm\n/Im{i} Do\nQ\n");
        let content_body = format!(
            "<< /Length {} >>\nstream\n{cmd}endstream",
            cmd.len()
        );
        push_obj(&mut out, &mut offsets, content_id, content_body.as_bytes());

        let mut img_body = Vec::with_capacity(img.len() + 200);
        img_body.extend_from_slice(
            format!(
                "<< /Type /XObject /Subtype /Image /Width {px_w} /Height {px_h} \
                 /ColorSpace /DeviceRGB /BitsPerComponent 8 \
                 /Filter /DCTDecode /Length {} >>\nstream\n",
                img.len()
            )
            .as_bytes(),
        );
        img_body.extend_from_slice(img);
        img_body.extend_from_slice(b"\nendstream");
        push_obj(&mut out, &mut offsets, img_id, &img_body);
    }

    let xref_pos = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", total_objects + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets.iter().skip(1) {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            total_objects + 1
        )
        .as_bytes(),
    );

    Ok(out)
}

pub fn build_pdf_from_scanned_pages(pages: &[ScannedPage]) -> Result<Vec<u8>, ScannerError> {
    let mut buffers = Vec::with_capacity(pages.len());
    for page in pages {
        let bytes = BASE64
            .decode(page.base64.trim())
            .map_err(|e| ScannerError::InvalidImage(format!("Invalid base64 image: {e}")))?;
        buffers.push(bytes);
    }
    build_pdf_from_jpeg_bytes(&buffers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_jpeg(width: u16, height: u16) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8]; // SOI
        // Minimal SOF0 header: length=11 (1 component)
        v.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 0x08]);
        v.extend_from_slice(&height.to_be_bytes());
        v.extend_from_slice(&width.to_be_bytes());
        v.extend_from_slice(&[0x01, 0x01, 0x11, 0x00]);
        v.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00]);
        v.extend_from_slice(&[0xFF, 0xD9]); // EOI
        v
    }

    #[test]
    fn parses_jpeg_dimensions() {
        let img = minimal_jpeg(1654, 2339);
        assert_eq!(parse_jpeg_dimensions(&img).unwrap(), (1654, 2339));
    }

    #[test]
    fn builds_valid_multipage_pdf() {
        let p1 = minimal_jpeg(1200, 1800);
        let p2 = minimal_jpeg(1800, 1200);
        let pdf = build_pdf_from_jpeg_bytes(&[p1, p2]).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.starts_with("%PDF-1.4"));
        assert!(text.contains("/Count 2"));
        assert!(text.contains("/Filter /DCTDecode"));
        assert!(text.contains("%%EOF"));
    }

    #[test]
    fn rejects_empty_pages() {
        assert!(build_pdf_from_jpeg_bytes(&[]).is_err());
    }
}
