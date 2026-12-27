//! Pure SVG icon tag and attribute allowlist predicates extracted to Lean 4
//! via Hax and called directly by
//! `crates/semantics/src/compiler/semantics/icons.rs`.

fn byte_at_eq(rhs: &[u8], idx: usize, expected: u8) -> bool {
    match rhs.get(idx) {
        Some(&b) => expected == b,
        None => false,
    }
}

/// Exact byte-slice equality helper extracted cleanly by Hax.
fn bytes_eq(lhs: &[u8], rhs: &[u8]) -> bool {
    let mut eq = lhs.len() == rhs.len();
    let mut idx: usize = 0;
    while let Some(&a) = lhs.get(idx) {
        eq &= byte_at_eq(rhs, idx, a);
        idx = idx.saturating_add(1);
    }
    eq
}

fn is_allowed_svg_tag_4(bytes: &[u8]) -> bool {
    bytes_eq(bytes, b"path") | bytes_eq(bytes, b"rect") | bytes_eq(bytes, b"line")
}

fn is_allowed_svg_tag_7(bytes: &[u8]) -> bool {
    bytes_eq(bytes, b"ellipse") | bytes_eq(bytes, b"polygon")
}

/// Whether `bytes` is one of the 9 SVG element names allowed inside a
/// decorative icon: `svg`, `g`, `path`, `rect`, `circle`, `ellipse`, `line`,
/// `polyline`, `polygon`.
#[inline]
pub fn is_allowed_svg_tag(bytes: &[u8]) -> bool {
    match bytes.len() {
        1 => bytes_eq(bytes, b"g"),
        3 => bytes_eq(bytes, b"svg"),
        4 => is_allowed_svg_tag_4(bytes),
        6 => bytes_eq(bytes, b"circle"),
        7 => is_allowed_svg_tag_7(bytes),
        8 => bytes_eq(bytes, b"polyline"),
        _ => false,
    }
}

fn is_allowed_svg_attr_1(bytes: &[u8]) -> bool {
    bytes_eq(bytes, b"d") | bytes_eq(bytes, b"x") | bytes_eq(bytes, b"y") | bytes_eq(bytes, b"r")
}

fn is_allowed_svg_attr_2(bytes: &[u8]) -> bool {
    let a = bytes_eq(bytes, b"x1")
        | bytes_eq(bytes, b"y1")
        | bytes_eq(bytes, b"x2")
        | bytes_eq(bytes, b"y2");
    let b = bytes_eq(bytes, b"cx")
        | bytes_eq(bytes, b"cy")
        | bytes_eq(bytes, b"rx")
        | bytes_eq(bytes, b"ry");
    a | b
}

fn is_allowed_svg_attr_5(bytes: &[u8]) -> bool {
    bytes_eq(bytes, b"xmlns") | bytes_eq(bytes, b"width")
}

fn is_allowed_svg_attr_6(bytes: &[u8]) -> bool {
    bytes_eq(bytes, b"height") | bytes_eq(bytes, b"stroke") | bytes_eq(bytes, b"points")
}

fn is_allowed_svg_attr_7(bytes: &[u8]) -> bool {
    bytes_eq(bytes, b"viewBox") | bytes_eq(bytes, b"opacity")
}

fn is_allowed_svg_attr_12(bytes: &[u8]) -> bool {
    bytes_eq(bytes, b"stroke-width") | bytes_eq(bytes, b"fill-opacity")
}

fn is_allowed_svg_attr_14(bytes: &[u8]) -> bool {
    bytes_eq(bytes, b"stroke-linecap") | bytes_eq(bytes, b"stroke-opacity")
}

/// Whether `bytes` is one of the 26 SVG attribute names allowed inside a
/// decorative icon.
#[inline]
pub fn is_allowed_svg_attr(bytes: &[u8]) -> bool {
    match bytes.len() {
        1 => is_allowed_svg_attr_1(bytes),
        2 => is_allowed_svg_attr_2(bytes),
        4 => bytes_eq(bytes, b"fill"),
        5 => is_allowed_svg_attr_5(bytes),
        6 => is_allowed_svg_attr_6(bytes),
        7 => is_allowed_svg_attr_7(bytes),
        9 => bytes_eq(bytes, b"transform"),
        12 => is_allowed_svg_attr_12(bytes),
        14 => is_allowed_svg_attr_14(bytes),
        15 => bytes_eq(bytes, b"stroke-linejoin"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowed_svg_tags_accepts_only_the_9_shapes() {
        for tag in [
            "svg", "g", "path", "rect", "circle", "ellipse", "line", "polyline", "polygon",
        ] {
            assert!(is_allowed_svg_tag(tag.as_bytes()), "expected {tag} allowed");
        }
        for bad in [
            "script",
            "foreignObject",
            "iframe",
            "use",
            "a",
            "image",
            "style",
            "SVG",
            "",
        ] {
            assert!(
                !is_allowed_svg_tag(bad.as_bytes()),
                "expected {bad} rejected"
            );
        }
    }

    #[test]
    fn allowed_svg_attrs_accepts_only_the_26_drawing_attrs() {
        for attr in [
            "xmlns",
            "viewBox",
            "width",
            "height",
            "fill",
            "stroke",
            "stroke-width",
            "stroke-linecap",
            "stroke-linejoin",
            "opacity",
            "fill-opacity",
            "stroke-opacity",
            "transform",
            "d",
            "points",
            "x",
            "y",
            "x1",
            "y1",
            "x2",
            "y2",
            "cx",
            "cy",
            "r",
            "rx",
            "ry",
        ] {
            assert!(
                is_allowed_svg_attr(attr.as_bytes()),
                "expected {attr} allowed"
            );
        }
        for bad in [
            "onload",
            "onclick",
            "href",
            "xlink:href",
            "style",
            "onerror",
            "viewbox",
            "",
        ] {
            assert!(
                !is_allowed_svg_attr(bad.as_bytes()),
                "expected {bad} rejected"
            );
        }
    }
}
