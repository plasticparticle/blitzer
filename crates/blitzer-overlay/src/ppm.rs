//! Binary PPM (P6) reader for the frozen frame written by `grim -t ppm`.

use anyhow::{anyhow, bail, Context, Result};
use std::path::Path;

pub struct Image {
    pub width: u32,
    pub height: u32,
    /// Packed RGB, `width * height * 3` bytes.
    pub rgb: Vec<u8>,
}

/// Reads a P6 image. The header is `P6 <w> <h> <maxval>` with arbitrary
/// whitespace and optional `#` comments between tokens, followed by exactly
/// one whitespace byte and then the raster.
pub fn read_p6(path: &Path) -> Result<Image> {
    let data = std::fs::read(path).with_context(|| path.display().to_string())?;
    let mut pos = 0usize;

    let mut token = |data: &[u8]| -> Result<String> {
        // skip whitespace and comments
        loop {
            while pos < data.len() && data[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if pos < data.len() && data[pos] == b'#' {
                while pos < data.len() && data[pos] != b'\n' {
                    pos += 1;
                }
                continue;
            }
            break;
        }
        let start = pos;
        while pos < data.len() && !data[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if start == pos {
            bail!("truncated ppm header");
        }
        // Exactly one whitespace byte terminates the token (matters for maxval).
        if pos < data.len() {
            pos += 1;
        }
        Ok(String::from_utf8_lossy(&data[start..pos - 1]).into_owned())
    };

    let magic = token(&data)?;
    if magic != "P6" {
        bail!("not a binary P6 ppm (magic `{magic}`)");
    }
    let width: u32 = token(&data)?.parse().map_err(|_| anyhow!("bad ppm width"))?;
    let height: u32 = token(&data)?.parse().map_err(|_| anyhow!("bad ppm height"))?;
    let maxval: u32 = token(&data)?.parse().map_err(|_| anyhow!("bad ppm maxval"))?;
    if maxval != 255 {
        bail!("unsupported ppm maxval {maxval} (expected 255)");
    }
    let need = (width as usize).checked_mul(height as usize).and_then(|n| n.checked_mul(3)).ok_or_else(|| anyhow!("ppm too large"))?;
    let raster = data.get(pos..pos + need).ok_or_else(|| anyhow!("ppm raster truncated ({} bytes, need {need})", data.len().saturating_sub(pos)))?;
    Ok(Image { width, height, rgb: raster.to_vec() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_header_variants() {
        let dir = std::env::temp_dir().join(format!("blitzer-overlay-ppm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.ppm");
        let mut bytes = b"P6\n# comment\n2 1\n255\n".to_vec();
        bytes.extend_from_slice(&[1, 2, 3, 4, 5, 6]);
        std::fs::write(&p, &bytes).unwrap();
        let img = read_p6(&p).unwrap();
        assert_eq!((img.width, img.height), (2, 1));
        assert_eq!(img.rgb, vec![1, 2, 3, 4, 5, 6]);
        let mut bytes = b"P6 2 1 255 ".to_vec();
        bytes.extend_from_slice(&[9; 6]);
        std::fs::write(&p, &bytes).unwrap();
        assert_eq!(read_p6(&p).unwrap().rgb, vec![9; 6]);
        std::fs::write(&p, b"P6 2 1 255 \x00").unwrap();
        assert!(read_p6(&p).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
