//! Keeps the resolution of JPEG files whose metadata is stripped.
//!
//! TeX derives the natural size of an image from its resolution, which a JPEG can state in
//! its JFIF header and in its EXIF block. If a file has both, the engines disagree: pdfTeX
//! uses whichever comes first, LuaTeX the last complete one, and XeTeX the JFIF header (all
//! measured). exiftool always writes the JFIF header first and adds missing resolution tags,
//! both of which change the size. The stripped file therefore gets a minimal EXIF block with
//! exactly the original resolution tags, at the original position.

use anyhow::{Result, bail, ensure};

const EXIF_HEADER: &[u8] = b"Exif\0\0";
const APP0: u8 = 0xE0;
const APP1: u8 = 0xE1;

/// `XResolution`, `YResolution` and `ResolutionUnit`
const RESOLUTION_TAGS: [u16; 3] = [0x011A, 0x011B, 0x0128];
/// TIFF type of a fraction of two 32 bit integers
const RATIONAL: u16 = 5;

/// An EXIF block that contains nothing but the resolution of the original one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolutionExif {
    /// The complete APP1 segment, including its marker.
    segment: Vec<u8>,
    /// Whether the EXIF block precedes the JFIF header.
    before_jfif: bool,
}

/// The JFIF and EXIF segments of a JPEG file, as byte ranges including their markers.
#[derive(Debug, Default)]
struct Segments {
    jfif: Option<std::ops::Range<usize>>,
    exif: Option<std::ops::Range<usize>>,
}

fn find_segments(jpeg: &[u8]) -> Result<Segments> {
    ensure!(jpeg.starts_with(&[0xFF, 0xD8]), "Not a JPEG file");

    let mut segments = Segments::default();
    let mut pos = 2;
    while pos + 4 <= jpeg.len() {
        ensure!(jpeg[pos] == 0xFF, "Invalid JPEG marker at byte {pos}");
        let marker = jpeg[pos + 1];
        match marker {
            // Fill byte
            0xFF => {
                pos += 1;
                continue;
            }
            // Markers without a segment
            0x01 | 0xD0..=0xD8 => {
                pos += 2;
                continue;
            }
            // Start of scan or end of image: all headers were read
            0xD9 | 0xDA => return Ok(segments),
            _ => {}
        }

        let length = u16::from_be_bytes([jpeg[pos + 2], jpeg[pos + 3]]) as usize;
        let end = pos + 2 + length;
        if length < 2 || end > jpeg.len() {
            bail!("Truncated JPEG segment at byte {pos}");
        }
        let content = &jpeg[pos + 4..end];
        if marker == APP0 && segments.jfif.is_none() && content.starts_with(b"JFIF\0") {
            segments.jfif = Some(pos..end);
        } else if marker == APP1 && segments.exif.is_none() && content.starts_with(EXIF_HEADER) {
            segments.exif = Some(pos..end);
        }
        pos = end;
    }
    bail!("JPEG file without image data")
}

impl ResolutionExif {
    /// Reads the resolution from the EXIF block of `jpeg`. Returns `None` if there is no
    /// block or if it does not influence the size of the image.
    pub fn read(jpeg: &[u8]) -> Result<Option<Self>> {
        let segments = find_segments(jpeg)?;
        let Some(exif) = segments.exif else {
            return Ok(None);
        };
        let before_jfif = segments.jfif.is_some_and(|jfif| exif.start < jfif.start);

        let tiff = &jpeg[exif.start + 4 + EXIF_HEADER.len()..exif.end];
        let Some((minimal, entries)) = minimal_tiff(tiff) else {
            bail!("Invalid EXIF block");
        };
        // Even an empty block in front of the JFIF header makes pdfTeX ignore the latter
        if entries == 0 && !before_jfif {
            return Ok(None);
        }

        let length = 2 + EXIF_HEADER.len() + minimal.len();
        let mut segment = vec![0xFF, APP1];
        segment.extend((length as u16).to_be_bytes());
        segment.extend(EXIF_HEADER);
        segment.extend(minimal);
        Ok(Some(Self {
            segment,
            before_jfif,
        }))
    }

    /// Inserts the block into the stripped file. Returns `None` if that still has an EXIF
    /// block, which is not replaced.
    pub fn insert_into(&self, stripped: &[u8]) -> Result<Option<Vec<u8>>> {
        let segments = find_segments(stripped)?;
        if segments.exif.is_some() {
            return Ok(None);
        }
        let position = match segments.jfif {
            Some(jfif) if !self.before_jfif => jfif.end,
            _ => 2,
        };

        let mut output = Vec::with_capacity(stripped.len() + self.segment.len());
        output.extend(&stripped[..position]);
        output.extend(&self.segment);
        output.extend(&stripped[position..]);
        Ok(Some(output))
    }
}

/// Reduces a TIFF structure to the resolution tags of its first directory, which are copied
/// unchanged. Also returns their number. Returns `None` if the structure is invalid.
fn minimal_tiff(tiff: &[u8]) -> Option<(Vec<u8>, u16)> {
    let little_endian = match tiff.get(..4)? {
        b"II\x2a\0" => true,
        b"MM\0\x2a" => false,
        _ => return None,
    };
    let u16_at = |pos: usize| -> Option<u16> {
        let bytes = tiff.get(pos..pos.checked_add(2)?)?.try_into().ok()?;
        Some(if little_endian {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };
    let u32_at = |pos: usize| -> Option<u32> {
        let bytes = tiff.get(pos..pos.checked_add(4)?)?.try_into().ok()?;
        Some(if little_endian {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    };
    let u16_bytes = |v: u16| {
        if little_endian {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    };
    let u32_bytes = |v: u32| {
        if little_endian {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    };

    // The entries (without their value) and their values: 4 bytes inline or a rational
    let mut entries: Vec<(&[u8], &[u8])> = Vec::new();
    let directory = u32_at(4)? as usize;
    for index in 0..u16_at(directory)? as usize {
        let entry = directory + 2 + 12 * index;
        if !RESOLUTION_TAGS.contains(&u16_at(entry)?) {
            continue;
        }
        let value = match (u16_at(entry + 2)?, u32_at(entry + 4)?) {
            (RATIONAL, 1) => {
                let offset = u32_at(entry + 8)? as usize;
                tiff.get(offset..offset.checked_add(8)?)?
            }
            // A single byte, short or long
            (1 | 3 | 4, 1) => tiff.get(entry + 8..entry + 12)?,
            _ => return None,
        };
        entries.push((tiff.get(entry..entry + 8)?, value));
    }

    let count = u16::try_from(entries.len()).ok()?;
    let mut output = tiff[..4].to_vec();
    output.extend(u32_bytes(8));
    output.extend(u16_bytes(count));
    let mut data: Vec<u8> = Vec::new();
    let data_offset = 8 + 2 + 12 * entries.len() + 4;
    for (header, value) in entries {
        output.extend(header);
        if value.len() == 4 {
            output.extend(value);
        } else {
            output.extend(u32_bytes((data_offset + data.len()) as u32));
            data.extend(value);
        }
    }
    // No further directory
    output.extend(u32_bytes(0));
    output.extend(data);
    Some((output, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    const JFIF: &[u8] = b"\xFF\xE0\0\x10JFIF\0\x01\x02\x01\0\xf0\0\x78\0\0";
    const SCAN: &[u8] = b"\xFF\xDA\0\x02image data\xFF\xD9";

    const X: u16 = 0x011A;
    const Y: u16 = 0x011B;

    /// An EXIF segment with the given resolution tags, optionally with an orientation and
    /// an artist.
    fn exif(resolution: &[(u16, u32)], unit: Option<u16>, private: bool, little: bool) -> Vec<u8> {
        let b16 = |v: u16| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let b32 = |v: u32| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let count = resolution.len() + usize::from(unit.is_some()) + 2 * usize::from(private);
        let offset = 8 + 2 + 12 * count + 4;

        let mut tiff = if little { b"II\x2a\0" } else { b"MM\0\x2a" }.to_vec();
        let mut data = Vec::new();
        tiff.extend(b32(8));
        tiff.extend(b16(count as u16));
        let mut entry = |tag: u16, typ: u16, count: u32, value: [u8; 4]| {
            tiff.extend(b16(tag));
            tiff.extend(b16(typ));
            tiff.extend(b32(count));
            tiff.extend(value);
        };
        let short = |v: u16| {
            let [a, b] = b16(v);
            [a, b, 0, 0]
        };
        if private {
            entry(0x0112, 3, 1, short(6));
        }
        for (tag, value) in resolution {
            entry(*tag, RATIONAL, 1, b32((offset + data.len()) as u32));
            data.extend(b32(*value));
            data.extend(b32(1));
        }
        if let Some(unit) = unit {
            entry(0x0128, 3, 1, short(unit));
        }
        if private {
            entry(0x013B, 2, 9, b32((offset + data.len()) as u32));
            data.extend(b"Jane Doe\0");
        }
        tiff.extend(b32(0));
        tiff.extend(data);

        let mut segment = vec![0xFF, APP1];
        segment.extend(((2 + EXIF_HEADER.len() + tiff.len()) as u16).to_be_bytes());
        segment.extend(EXIF_HEADER);
        segment.extend(tiff);
        segment
    }

    fn jpeg(segments: &[&[u8]]) -> Vec<u8> {
        [&[&b"\xFF\xD8"[..]], segments, &[SCAN]].concat().concat()
    }

    /// Strips the file like exiftool (which writes the JFIF header first) and restores
    /// the resolution.
    fn strip(original: &[u8], jfif: &[u8]) -> Vec<u8> {
        let stripped = jpeg(&[jfif]);
        match ResolutionExif::read(original).unwrap() {
            Some(exif) => exif.insert_into(&stripped).unwrap().unwrap(),
            None => stripped,
        }
    }

    #[test]
    fn keeps_exactly_the_resolution_tags_at_their_position() {
        let resolutions: [(&[(u16, u32)], Option<u16>); 5] = [
            (&[(X, 300), (Y, 150)], Some(2)),
            (&[(X, 94), (Y, 47)], Some(3)),
            (&[(X, 300)], Some(2)),
            (&[(Y, 150)], None),
            (&[], Some(2)),
        ];
        for (resolution, unit) in resolutions {
            for little in [false, true] {
                let original = exif(resolution, unit, true, little);
                let minimal = exif(resolution, unit, false, little);
                let name = format!("{resolution:?} {unit:?} {little}");

                let output = strip(&jpeg(&[&original, JFIF]), JFIF);
                assert_eq!(output, jpeg(&[&minimal, JFIF]), "EXIF first: {name}");
                let output = strip(&jpeg(&[JFIF, &original]), JFIF);
                assert_eq!(output, jpeg(&[JFIF, &minimal]), "JFIF first: {name}");
                let output = strip(&jpeg(&[&original]), b"");
                assert_eq!(output, jpeg(&[&minimal]), "no JFIF: {name}");
            }
        }
    }

    #[test]
    fn block_without_resolution_is_only_kept_before_jfif() {
        let original = exif(&[], None, true, false);
        let minimal = exif(&[], None, false, false);

        assert_eq!(
            strip(&jpeg(&[&original, JFIF]), JFIF),
            jpeg(&[&minimal, JFIF])
        );
        assert_eq!(strip(&jpeg(&[JFIF, &original]), JFIF), jpeg(&[JFIF]));
        assert_eq!(strip(&jpeg(&[&original]), b""), jpeg(&[]));
        assert_eq!(strip(&jpeg(&[JFIF]), JFIF), jpeg(&[JFIF]));
    }

    #[test]
    fn existing_exif_block_is_not_replaced() {
        let block = exif(&[(X, 300), (Y, 150)], Some(2), true, false);
        let file = jpeg(&[JFIF, &block]);
        let resolution = ResolutionExif::read(&file).unwrap().unwrap();

        assert_eq!(resolution.insert_into(&file).unwrap(), None);
    }

    #[test]
    fn invalid_files_are_errors() {
        assert!(ResolutionExif::read(b"not a jpeg").is_err());
        // Truncated after the first bytes of the EXIF segment
        let file = jpeg(&[&exif(&[(X, 300)], None, true, false)]);
        assert!(ResolutionExif::read(&file[..30]).is_err());

        // A value outside of the block
        let mut block = exif(&[(X, 300)], None, false, false);
        let length = block.len();
        block[length - 16..length - 12].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(ResolutionExif::read(&jpeg(&[&block])).is_err());
    }
}
