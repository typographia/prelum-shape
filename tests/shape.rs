//! The shaper's exit check (docs/12 section 8, phase 2): `fi` ligates, a
//! kerning pair and a GPOS mark placement match the font's own tables.
//!
//! The values below were read from the font with fontTools, not from
//! rustybuzz, so the test is not comparing the shaper with itself: the GSUB
//! ligature, the GPOS class pair and the GPOS mark anchors are the font's
//! answer, and `f_i`, `A` and `V` are looked up by name through `post` to
//! check that the glyph id is the named one.  `hb-shape` is not installed on
//! this machine, so each case is also compared with a direct `rustybuzz::shape`
//! call on the same input.

use std::path::Path;

use prelum_font::DESIGN_SIZE;
use prelum_font_otf::OtfFont;
use prelum_shape::shape;
use rustybuzz::{Face, UnicodeBuffer};

const FONT: &str = "LinLibertine_R_G.ttf";

fn font() -> Option<OtfFont> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../refs/engines/tectonic/tests/assets")
        .join(FONT);
    let bytes = std::fs::read(path).ok()?;
    Some(OtfFont::parse(&bytes, DESIGN_SIZE).expect("a valid OpenType font"))
}

fn lmroman_font() -> Option<OtfFont> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../refs/engines/tectonic/tests/assets/lmroman12-regular.otf");
    let bytes = std::fs::read(path).ok()?;
    Some(OtfFont::parse(&bytes, DESIGN_SIZE).expect("a valid OpenType font"))
}

/// One em is 2048 units and the size is 10pt, so one unit is exactly 320
/// scaled points and every expected value below is exact.
fn units(value: i32) -> i32 {
    value * 320
}

#[test]
fn fi_becomes_the_gsub_ligature_glyph() {
    let Some(font) = font() else {
        eprintln!("skipping: refs/ is not checked out");
        return;
    };
    let ligature = font.font().glyph_id(b"f_i").expect("post names f_i");
    assert_ne!(ligature, font.glyph('f').unwrap());
    assert_ne!(ligature, font.glyph('i').unwrap());

    let shaped = shape(&font, &['f' as u32, 'i' as u32]);
    assert_eq!(shaped.glyphs.len(), 1, "two characters became one glyph");
    assert_eq!(shaped.glyphs[0].glyph, ligature);
    assert_eq!(shaped.glyphs[0].cluster, 0, "the cluster is the first f");
    let advance = font.font().advance(ligature).expect("hmtx has f_i");
    assert_eq!(shaped.glyphs[0].advance, units(advance));

    // The same input through rustybuzz directly: the glyph and advance are
    // the shaper's, not this crate's conversion.
    let face = Face::from_slice(font.program(), 0).expect("rustybuzz reads it");
    let mut buffer = UnicodeBuffer::new();
    buffer.add('f', 0);
    buffer.add('i', 1);
    let direct = rustybuzz::shape(&face, &[], buffer);
    assert_eq!(direct.glyph_infos()[0].glyph_id, u32::from(ligature));
    assert_eq!(direct.glyph_positions()[0].x_advance, advance);
}

#[test]
fn a_kerning_pair_matches_the_gpos_class_pair() {
    let Some(font) = font() else {
        eprintln!("skipping: refs/ is not checked out");
        return;
    };
    let a = font.glyph('A').expect("cmap has A");
    let v = font.glyph('V').expect("cmap has V");
    // LinLibertine's kerning lookup is class-based: A is class 14, V class 3,
    // and the pair adjustment is Value1.XAdvance = -229 units.
    let kern = -229;
    let raw_a = font.font().advance(a).expect("hmtx has A");
    let raw_v = font.font().advance(v).expect("hmtx has V");

    let shaped = shape(&font, &['A' as u32, 'V' as u32]);
    assert_eq!(shaped.glyphs.len(), 2);
    assert_eq!(shaped.glyphs[0].glyph, a);
    assert_eq!(shaped.glyphs[1].glyph, v);
    assert_eq!(shaped.glyphs[0].advance, units(raw_a + kern));
    assert_eq!(shaped.glyphs[1].advance, units(raw_v));
    assert_eq!(
        i64::from(shaped.glyphs[0].advance) + i64::from(shaped.glyphs[1].advance),
        i64::from(units(raw_a + raw_v + kern)),
        "the pair is 229 units narrower than the advances alone"
    );

    let face = Face::from_slice(font.program(), 0).expect("rustybuzz reads it");
    let mut buffer = UnicodeBuffer::new();
    buffer.add('A', 0);
    buffer.add('V', 1);
    let direct = rustybuzz::shape(&face, &[], buffer);
    assert_eq!(direct.glyph_positions()[0].x_advance, raw_a + kern);
    assert_eq!(direct.glyph_positions()[1].x_advance, raw_v);
}

#[test]
fn a_gpos_mark_gets_the_anchor_offset() {
    let Some(font) = font() else {
        eprintln!("skipping: refs/ is not checked out");
        return;
    };
    // 'x' has no precomposed form with U+0301, so the shaper does not
    // compose the pair and the GPOS mark lookup runs.
    let x = font.glyph('x').expect("cmap has x");
    let acute = font
        .glyph('\u{0301}')
        .expect("cmap has the combining acute");
    // The mark-to-base lookup puts U+0301 on an 'x' at
    // (915, -74) font units: base anchor minus mark anchor, from GPOS.  The
    // mark's own pen has already advanced by 'x' (1003 units), so the offset
    // the shaper reports is 915 - 1003 = -88.
    let advance_x = font.font().advance(x).expect("hmtx has x");
    let expected_x = 915 - advance_x;
    let expected_y = -74;

    let shaped = shape(&font, &['x' as u32, 0x0301]);
    assert_eq!(shaped.glyphs.len(), 2);
    assert_eq!(shaped.glyphs[0].glyph, x);
    assert_eq!(shaped.glyphs[1].glyph, acute);
    // The mark belongs to the base's cluster, as HarfBuzz groups a base and
    // its marks into one grapheme.
    assert_eq!(shaped.glyphs[0].cluster, 0);
    assert_eq!(shaped.glyphs[1].cluster, 0);
    assert_eq!(shaped.glyphs[1].advance, 0, "a mark takes no advance");
    assert_eq!(shaped.glyphs[1].x_offset, units(expected_x));
    assert_eq!(shaped.glyphs[1].y_offset, units(expected_y));
    // The offset is relative to the quantized pen: adding the base advance
    // gives XeTeX's absolute mark location, D2Fix(915 units at 10pt).
    assert_eq!(
        shaped.glyphs[0].advance + shaped.glyphs[1].x_offset,
        units(advance_x + expected_x)
    );

    let face = Face::from_slice(font.program(), 0).expect("rustybuzz reads it");
    let mut buffer = UnicodeBuffer::new();
    buffer.add('x', 0);
    buffer.add('\u{0301}', 1);
    let direct = rustybuzz::shape(&face, &[], buffer);
    assert_eq!(direct.glyph_positions()[1].x_offset, expected_x);
    assert_eq!(direct.glyph_positions()[1].y_offset, expected_y);
    assert_eq!(direct.glyph_positions()[1].x_advance, 0);
}

#[test]
fn an_arabic_run_is_right_to_left_and_shaped() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../../../refs/engines/texlive-source/texk/web2c/luatexdir/luaharfbuzz/fonts/amiri-regular.ttf",
    );
    let Ok(bytes) = std::fs::read(path) else {
        eprintln!("skipping: refs/ is not checked out");
        return;
    };
    let font = OtfFont::parse(&bytes, DESIGN_SIZE).expect("a valid OpenType font");
    let chars: Vec<u32> = "سلام".chars().map(u32::from).collect();
    let shaped = shape(&font, &chars);
    assert!(shaped.right_to_left, "Arabic is set right to left");
    assert!(!shaped.glyphs.is_empty());
    assert!(
        shaped.glyphs.iter().all(|g| g.cluster < chars.len() as u32),
        "every glyph belongs to a character"
    );
    // The joining forms are the font's, not the scalars': the glyph ids are
    // not the cmap's answers for the characters.
    assert!(shaped
        .glyphs
        .iter()
        .any(|g| Some(g.glyph) != font.glyph(char::from_u32(chars[g.cluster as usize]).unwrap())));

    let face = Face::from_slice(font.program(), 0).expect("rustybuzz reads it");
    let mut buffer = UnicodeBuffer::new();
    for (i, &c) in chars.iter().enumerate() {
        buffer.add(char::from_u32(c).unwrap(), i as u32);
    }
    buffer.guess_segment_properties();
    let direct = rustybuzz::shape(&face, &[], buffer);
    let ids: Vec<u32> = shaped.glyphs.iter().map(|g| u32::from(g.glyph)).collect();
    let expected: Vec<u32> = direct.glyph_infos().iter().map(|g| g.glyph_id).collect();
    assert_eq!(ids, expected);
}

#[test]
fn a_word_with_no_glyphs_keeps_its_characters() {
    let Some(font) = font() else {
        eprintln!("skipping: refs/ is not checked out");
        return;
    };
    // U+10FFFD is a private-use scalar the font does not map: it is set to
    // .notdef and keeps its place, which is what XeTeX does.
    let shaped = shape(&font, &['a' as u32, 0x10FFFD]);
    assert_eq!(shaped.glyphs.len(), 2);
    assert_eq!(shaped.glyphs[0].glyph, font.glyph('a').unwrap());
    assert_eq!(shaped.glyphs[1].glyph, 0);
    assert_eq!(shaped.glyphs[1].cluster, 1);
}

#[test]
fn repeated_words_shape_the_same_way_across_clones() {
    let Some(font) = font() else {
        eprintln!("skipping: refs/ is not checked out");
        return;
    };
    let word = ['A' as u32, 'V' as u32, 'f' as u32, 'i' as u32];
    let first = shape(&font, &word);
    let second = shape(&font, &word);
    assert_eq!(second.glyphs, first.glyphs);
    assert_eq!(second.right_to_left, first.right_to_left);

    let clone = font.clone();
    let third = shape(&clone, &word);
    assert_eq!(third.glyphs, first.glyphs);
    assert_eq!(third.right_to_left, first.right_to_left);

    assert!(shape(&font, &[]).glyphs.is_empty());
}

#[test]
fn a_feature_setting_disables_the_fi_ligature() {
    use prelum_shape::{shape_with, FeatureSetting, ShapeOptions};

    let Some(font) = font() else {
        eprintln!("skipping: refs/ is not checked out");
        return;
    };
    let f = font.glyph('f').expect("cmap has f");
    let i = font.glyph('i').expect("cmap has i");
    let plain = shape(&font, &['f' as u32, 'i' as u32]);
    assert_eq!(plain.glyphs.len(), 1, "liga is on by default");

    let no_liga = ShapeOptions {
        features: vec![FeatureSetting {
            tag: *b"liga",
            value: 0,
        }],
        ..ShapeOptions::default()
    };
    let shaped = shape_with(&font, &['f' as u32, 'i' as u32], &no_liga);
    assert_eq!(shaped.glyphs.len(), 2);
    assert_eq!(shaped.glyphs[0].glyph, f);
    assert_eq!(shaped.glyphs[1].glyph, i);

    let plain_again = shape(&font, &['f' as u32, 'i' as u32]);
    assert_eq!(
        plain_again.glyphs, plain.glyphs,
        "a differently shaped word must not pollute the default cache entry"
    );
}

#[test]
fn a_feature_setting_disables_kerning() {
    use prelum_shape::{shape_with, FeatureSetting, ShapeOptions};

    let Some(font) = font() else {
        eprintln!("skipping: refs/ is not checked out");
        return;
    };
    let a = font.glyph('A').expect("cmap has A");
    let v = font.glyph('V').expect("cmap has V");
    let raw_a = font.font().advance(a).expect("hmtx has A");
    let raw_v = font.font().advance(v).expect("hmtx has V");

    let no_kern = ShapeOptions {
        features: vec![FeatureSetting {
            tag: *b"kern",
            value: 0,
        }],
        ..ShapeOptions::default()
    };
    let shaped = shape_with(&font, &['A' as u32, 'V' as u32], &no_kern);
    assert_eq!(shaped.glyphs.len(), 2);
    assert_eq!(shaped.glyphs[0].advance, units(raw_a));
    assert_eq!(shaped.glyphs[1].advance, units(raw_v));
}

#[test]
fn layout_tables_report_scripts_languages_and_features() {
    use prelum_shape::{feature_tags, language_tags, script_tags};

    let Some(font) = font() else {
        eprintln!("skipping: refs/ is not checked out");
        return;
    };
    // Expected tags read from LinLibertine_R_G.ttf with fontTools.
    assert_eq!(
        script_tags(&font),
        vec![*b"DFLT", *b"cyrl", *b"grek", *b"hebr", *b"latn", *b"math"]
    );
    assert_eq!(
        language_tags(&font, *b"cyrl"),
        vec![*b"SRB ", *b"SRB "],
        "the language list has one entry for each layout table"
    );
    let latn_languages = language_tags(&font, *b"latn");
    assert_eq!(latn_languages.len(), 12);
    assert_eq!(latn_languages[0], *b"AZE ");
    assert_eq!(latn_languages[6], *b"AZE ");

    assert_eq!(
        feature_tags(&font, *b"cyrl", Some(*b"SRB ")),
        vec![*b"locl", *b"lfbd", *b"rtbd"]
    );
    let default = feature_tags(&font, *b"latn", None);
    assert_eq!(default.len(), 31);
    assert_eq!(default.first().copied(), Some(*b"aalt"));
    assert_eq!(default.last().copied(), Some(*b"rtbd"));
    assert!(default.contains(b"liga"));
    assert!(default.contains(b"kern"));
    assert_eq!(
        feature_tags(&font, *b"latn", Some([0; 4])),
        default,
        "a zero language tag selects the default language system"
    );
    assert!(feature_tags(&font, *b"latn", Some(*b"ZZZ ")).is_empty());
    assert!(feature_tags(&font, *b"zzzz", None).is_empty());
    assert!(language_tags(&font, *b"zzzz").is_empty());

    let Some(font) = lmroman_font() else {
        eprintln!("skipping: refs/ is not checked out");
        return;
    };
    assert_eq!(script_tags(&font), vec![*b"DFLT", *b"cyrl", *b"latn"]);
    let latn_languages = language_tags(&font, *b"latn");
    assert_eq!(latn_languages.len(), 14);
    assert_eq!(latn_languages[0], *b"AZE ");
    assert_eq!(latn_languages[6], *b"TRK ");
    assert_eq!(latn_languages[7], *b"AZE ");
    assert_eq!(latn_languages[13], *b"TRK ");

    let default = feature_tags(&font, *b"latn", None);
    assert_eq!(
        default,
        vec![
            *b"aalt", *b"dlig", *b"frac", *b"liga", *b"lnum", *b"onum", *b"pnum", *b"tnum",
            *b"zero", *b"cpsp", *b"kern", *b"size",
        ]
    );
    let mol = feature_tags(&font, *b"latn", Some(*b"MOL "));
    assert_eq!(mol.len(), 13, "MOL adds the locl feature");
    assert!(mol.contains(b"locl"));
    assert_eq!(
        feature_tags(&font, *b"latn", Some(*b"TRK ")),
        default,
        "TRK selects the same features as the default language system"
    );
}

#[test]
fn an_explicit_feature_setting_enables_a_font_feature() {
    use prelum_shape::{shape_with, FeatureSetting, ShapeOptions};

    let Some(font) = font() else {
        eprintln!("skipping: refs/ is not checked out");
        return;
    };
    let chars: Vec<u32> = "abc".chars().map(u32::from).collect();
    let plain = shape(&font, &chars);
    let small_caps = shape_with(
        &font,
        &chars,
        &ShapeOptions {
            features: vec![FeatureSetting {
                tag: *b"smcp",
                value: 1,
            }],
            ..ShapeOptions::default()
        },
    );
    assert_eq!(plain.glyphs.len(), small_caps.glyphs.len());
    let plain_ids: Vec<u16> = plain.glyphs.iter().map(|glyph| glyph.glyph).collect();
    let small_caps_ids: Vec<u16> = small_caps.glyphs.iter().map(|glyph| glyph.glyph).collect();
    assert_ne!(small_caps_ids, plain_ids, "smcp substitutes small caps");
    assert_eq!(
        shape(&font, &chars).glyphs,
        plain.glyphs,
        "the optional feature setting stays in its own cache slot"
    );
}

#[test]
fn explicit_direction_and_script_override_the_guessed_properties() {
    use prelum_shape::{shape_with, ShapeDirection, ShapeOptions};

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../../../refs/engines/texlive-source/texk/web2c/luatexdir/luaharfbuzz/fonts/amiri-regular.ttf",
    );
    let Ok(bytes) = std::fs::read(path) else {
        eprintln!("skipping: refs/ is not checked out");
        return;
    };
    let font = OtfFont::parse(&bytes, DESIGN_SIZE).expect("a valid OpenType font");
    let chars: Vec<u32> = "سلام".chars().map(u32::from).collect();

    let rtl = shape(&font, &chars);
    assert!(rtl.right_to_left);

    let explicit = ShapeOptions {
        direction: None,
        script: Some(*b"Arab"),
        language: Some("ar".to_owned()),
        features: Vec::new(),
    };
    let shaped_rtl = shape_with(&font, &chars, &explicit);
    assert!(shaped_rtl.right_to_left);
    assert_eq!(shaped_rtl.glyphs.len(), rtl.glyphs.len());

    let ltr = ShapeOptions {
        direction: Some(ShapeDirection::LeftToRight),
        ..ShapeOptions::default()
    };
    let shaped_ltr = shape_with(&font, &chars, &ltr);
    assert!(!shaped_ltr.right_to_left);
    assert_ne!(
        shaped_ltr.glyphs, rtl.glyphs,
        "the explicit direction shapes the run differently"
    );
    assert_eq!(
        shape(&font, &chars).glyphs,
        rtl.glyphs,
        "the explicit LTR result stays in its own cache slot"
    );
}
