//! Unicode shaping for the `xetex` personality (docs/12 6).
//!
//! One seam: a run of characters becomes a run of positioned glyphs.  The
//! characters stay with the caller so the box list can keep them for
//! hyphenation and `\\showbox`, and the glyph array is what the writers draw.
//!
//! rustybuzz is a port of HarfBuzz's shaping algorithms; it reports advances
//! and offsets in the font's units, and this crate is the one place that
//! converts them to scaled points, through `prelum_font_otf::scale_units`.
//! That is the same conversion the metrics already make, so a glyph the
//! shaper did not touch keeps the advance phase 1 gave it.

use prelum_box::{Scaled, ShapedGlyph};
use prelum_font_otf::OtfFont;
use rustybuzz::{Direction, Face, UnicodeBuffer};

/// A shaped run: the glyphs in visual order and the direction they were laid
/// out in.
#[derive(Clone, Debug, Default)]
pub struct Shaped {
    /// The glyphs, in visual order.
    pub glyphs: Vec<ShapedGlyph>,
    /// Whether the run was set right to left.
    pub right_to_left: bool,
}

/// Shape a run of Unicode scalars in `font`, at the size the font is used at.
///
/// The cluster of a glyph is the index of the character it belongs to in
/// `chars`.  A character the font has no glyph for is set to `.notdef` and
/// keeps its place in the run; the caller reports it as TeX's
/// `char_warning`.
#[must_use]
pub fn shape(font: &OtfFont, chars: &[u32]) -> Shaped {
    if chars.is_empty() {
        return Shaped::default();
    }
    let Some(face) = Face::from_slice(font.program(), 0) else {
        // The reader accepted the font but rustybuzz did not.  Fall back to
        // the phase-1 mapping rather than lose the run.
        return one_glyph_per_char(font, chars);
    };
    let units_per_em = font.font().units_per_em();
    let size = font.size_scaled();

    let mut buffer = UnicodeBuffer::new();
    for (index, &code) in chars.iter().enumerate() {
        let character = char::from_u32(code).unwrap_or('\u{FFFD}');
        buffer.add(character, index as u32);
    }
    // The script and direction are guessed from the characters, so an
    // Arabic run comes out right to left without being asked.
    buffer.guess_segment_properties();
    let right_to_left = buffer.direction() == Direction::RightToLeft;
    let glyphs = rustybuzz::shape(&face, &[], buffer);

    let infos = glyphs.glyph_infos();
    let positions = glyphs.glyph_positions();
    let mut out = Vec::with_capacity(infos.len());
    for (info, position) in infos.iter().zip(positions) {
        out.push(ShapedGlyph {
            glyph: u16::try_from(info.glyph_id).unwrap_or(0),
            advance: scale(position.x_advance, size, units_per_em),
            x_offset: scale(position.x_offset, size, units_per_em),
            y_offset: scale(position.y_offset, size, units_per_em),
            cluster: info.cluster,
        });
    }
    Shaped {
        glyphs: out,
        right_to_left,
    }
}

/// The phase-1 mapping, for a font rustybuzz cannot read: one glyph per
/// character, its advance from `hmtx`, no offsets.
fn one_glyph_per_char(font: &OtfFont, chars: &[u32]) -> Shaped {
    let mut out = Vec::with_capacity(chars.len());
    for (index, &code) in chars.iter().enumerate() {
        let character = char::from_u32(code).unwrap_or('\u{FFFD}');
        let glyph = font.glyph(character).unwrap_or(0);
        out.push(ShapedGlyph {
            glyph,
            advance: font.advance(glyph).unwrap_or(0),
            x_offset: 0,
            y_offset: 0,
            cluster: index as u32,
        });
    }
    Shaped {
        glyphs: out,
        right_to_left: false,
    }
}

/// One font unit count as scaled points.
fn scale(units: i32, size: Scaled, units_per_em: i32) -> Scaled {
    prelum_font_otf::scale_units(units, size, units_per_em)
}
