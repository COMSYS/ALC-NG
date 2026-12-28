//! Removes private metadata from the comments of EPS files, which exiftool keeps.

/// Comments that can contain names, local paths or dates.
const PRIVATE_COMMENTS: [&[u8]; 4] = [b"%%Creator:", b"%%Title:", b"%%For:", b"%%CreationDate:"];

/// Overwrites the values of private comments in the header and the trailer with spaces. The
/// length of the file does not change, so the offsets in EPS files with a binary preview
/// stay valid. Returns whether anything was changed.
pub fn blank_private_comments(eps: &mut [u8]) -> bool {
    let Some(range) = postscript_range(eps) else {
        return false;
    };
    let postscript = &mut eps[range];

    // The header ends at the first line that is not a comment
    let changed = blank_lines(postscript, true);
    // Values can be deferred to the trailer with "(atend)"
    let trailer = b"%%Trailer";
    match postscript
        .windows(trailer.len())
        .rposition(|window| window == trailer)
    {
        Some(start) => blank_lines(&mut postscript[start..], false) || changed,
        None => changed,
    }
}

/// The PostScript code of the file, which is preceded by a binary header if the file has a
/// preview image.
fn postscript_range(eps: &[u8]) -> Option<std::ops::Range<usize>> {
    let range = if eps.starts_with(&[0xC5, 0xD0, 0xD3, 0xC6]) {
        let u32_at = |pos: usize| -> Option<usize> {
            let bytes = eps.get(pos..pos + 4)?.try_into().ok()?;
            usize::try_from(u32::from_le_bytes(bytes)).ok()
        };
        let start = u32_at(4)?;
        start..start.checked_add(u32_at(8)?)?
    } else {
        0..eps.len()
    };
    eps.get(range.clone())?.starts_with(b"%!").then_some(range)
}

fn blank_lines(postscript: &mut [u8], header: bool) -> bool {
    let mut changed = false;
    // Whether the previous comment is private, so its continuation lines ("%%+") are too
    let mut private = false;

    for line in postscript.split_mut(|byte| matches!(byte, b'\n' | b'\r')) {
        // Between "\r" and "\n"
        if line.is_empty() {
            continue;
        }
        if header && (!line.starts_with(b"%") || line.starts_with(b"%%EndComments")) {
            break;
        }

        let key = if private && line.starts_with(b"%%+") {
            3
        } else if let Some(key) = PRIVATE_COMMENTS.iter().find(|key| line.starts_with(key)) {
            private = true;
            key.len()
        } else {
            private = false;
            continue;
        };
        let value = &mut line[key..];
        if value.trim_ascii() != b"(atend)" && value.iter().any(|byte| *byte != b' ') {
            value.fill(b' ');
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: &str = "%!PS-Adobe-3.0 EPSF-3.0
%%Creator: Jane's tool
%%Title: /home/jane/fig.eps
%%+ second line
%%BoundingBox: 10 20 130 80
%%For: (atend)
%%CreationDate: today
%%EndComments
%%Title: not a header comment
(%%For: text) show
%%Trailer
%%For: Jane
%%EOF
";

    fn blanked(text: &str) -> String {
        [
            "Jane's tool",
            "/home/jane/fig.eps",
            "second line",
            "today",
            "Jane\n",
            "Jane\r",
        ]
        .iter()
        .fold(text.to_string(), |text, value| {
            let blank: String = value
                .chars()
                .map(|c| if c.is_ascii_control() { c } else { ' ' })
                .collect();
            text.replace(value, &blank)
        })
    }

    #[test]
    fn blanks_private_comments_of_header_and_trailer() {
        for newline in ["\n", "\r\n", "\r"] {
            let eps = EPS.replace('\n', newline);
            let mut data = eps.clone().into_bytes();

            assert!(blank_private_comments(&mut data));
            let output = String::from_utf8(data.clone()).unwrap();
            assert_eq!(output, blanked(&eps));
            assert!(!output.contains("jane") && !output.contains("Jane"));
            assert!(output.contains("%%Title: not a header comment"));

            assert!(!blank_private_comments(&mut data), "nothing left to do");
        }
    }

    #[test]
    fn binary_preview_is_kept() {
        let mut data = vec![0xC5, 0xD0, 0xD3, 0xC6];
        data.extend(30u32.to_le_bytes());
        data.extend((EPS.len() as u32).to_le_bytes());
        data.resize(30, 0);
        data.extend(EPS.as_bytes());
        data.extend(b"\n%%Title: preview");
        let original = data.clone();

        assert!(blank_private_comments(&mut data));
        assert_eq!(data[..30], original[..30]);
        assert_eq!(data[30..30 + EPS.len()], *blanked(EPS).as_bytes());
        assert_eq!(data[30 + EPS.len()..], original[30 + EPS.len()..]);
    }

    #[test]
    fn other_files_are_not_changed() {
        let mut invalid_offset = vec![0xC5, 0xD0, 0xD3, 0xC6];
        invalid_offset.extend([0xFF; 26]);
        for data in [b"%%Title: no PostScript".to_vec(), invalid_offset, vec![]] {
            let mut output = data.clone();
            assert!(!blank_private_comments(&mut output));
            assert_eq!(output, data);
        }
    }
}
