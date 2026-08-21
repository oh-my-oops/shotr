//! `file://` URIs, which two Linux paths both have to unwrap.
//!
//! `gsettings` hands the wallpaper back as one, and the desktop portal hands
//! the screenshot back as one. Both arrive percent-encoded, so a home directory
//! with a space in it — or any Vietnamese filename, where every tone mark is two
//! encoded bytes — comes through as `%20` and `%E1%BB%87` and names no file at
//! all until it is decoded.
//!
//! Linux-only because both callers are.

use std::path::PathBuf;

/// Undo `%XX` escapes. Anything malformed is left exactly as it was: a stray
/// `%` in a filename is far likelier than a truncated escape, and mangling it
/// would turn a readable path into a missing one.
pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The local path a `file://` URI names, or `None` if it names something else.
///
/// A URI pointing at another host is not an error to report, it is simply not
/// ours to open — and `file://host/path` is legal, so the check cannot just
/// strip a fixed prefix and hope.
pub fn local_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // `file:///tmp/x` leaves `/tmp/x`; `file://localhost/tmp/x` leaves
    // `localhost/tmp/x`, which is the same file by a longer name.
    let path = match rest.strip_prefix("localhost/") {
        Some(p) => format!("/{p}"),
        None if rest.starts_with('/') => rest.to_owned(),
        None => return None,
    };
    Some(PathBuf::from(percent_decode(&path)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ordinary_path_survives_untouched() {
        assert_eq!(
            local_path("file:///home/a/Pictures/shot.png"),
            Some(PathBuf::from("/home/a/Pictures/shot.png"))
        );
    }

    /// The case this exists for: without decoding, the portal's answer names a
    /// file that is not there and the capture looks like it silently failed.
    #[test]
    fn escapes_are_decoded() {
        assert_eq!(
            local_path("file:///tmp/Ch%E1%BB%A5p%20m%C3%A0n%20h%C3%ACnh.png"),
            Some(PathBuf::from("/tmp/Chụp màn hình.png")),
            "a Vietnamese or spaced filename must come back readable"
        );
    }

    #[test]
    fn localhost_is_this_machine() {
        assert_eq!(
            local_path("file://localhost/tmp/x.png"),
            Some(PathBuf::from("/tmp/x.png"))
        );
    }

    /// Not ours to open. Returning a path here would have the caller read some
    /// unrelated local file, or none.
    #[test]
    fn a_remote_uri_is_refused() {
        assert_eq!(local_path("file://otherbox/tmp/x.png"), None);
        assert_eq!(local_path("https://example.invalid/x.png"), None);
    }

    /// A lone `%` is a filename, not a broken escape.
    #[test]
    fn a_stray_percent_is_left_alone() {
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("a%zz"), "a%zz");
    }
}
