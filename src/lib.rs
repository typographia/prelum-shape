//! Unicode shaping for the `xetex` personality (docs/12 6).
//!
//! One seam: a run of characters becomes a run of positioned glyphs.  The
//! characters stay with the caller so the box list can keep them for
//! hyphenation and `\\showbox`, and the glyph array is what the writers draw.
//!
//! rustybuzz is a port of HarfBuzz's shaping algorithms; it reports advances
//! and offsets in the font's units, and this crate converts them to scaled
//! points through `OtfFont`'s XeTeX `unitsToPoints`/`D2Fix` conversion.  That
//! is the same conversion the metrics already make, so a glyph the shaper did
//! not touch keeps the advance phase 1 gave it.
//!
//! The shaping plan and shaped words are kept on the font instance, so a
//! repeated word (and a repeated script) does not rebuild rustybuzz's plan.
//! `rustybuzz::Face` borrows its font bytes and cannot be stored beside them
//! without unsafe, so the face is still constructed per uncached word; the
//! plan and the shaped result are what the cache keeps.

use std::collections::BTreeMap;

use prelum_box::{Dimensions, Scaled, ShapedGlyph};
use prelum_font_otf::OtfFont;
use rustybuzz::ttf_parser::{opentype_layout::LayoutTable, Tag};
use rustybuzz::{Direction, Face, Feature, Language, Script, ShapePlan, UnicodeBuffer};

/// How many shaped words one font keeps before it stops adding new ones.
const MAX_SHAPED_WORDS: usize = 1_024;

/// How many shaping plans one font keeps before the oldest is retired.
const MAX_SHAPE_PLANS: usize = 64;

/// A run's writing direction.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum ShapeDirection {
    /// Left to right.
    LeftToRight,
    /// Right to left.
    RightToLeft,
    /// Top to bottom.
    TopToBottom,
    /// Bottom to top.
    BottomToTop,
}

impl From<ShapeDirection> for Direction {
    fn from(direction: ShapeDirection) -> Direction {
        match direction {
            ShapeDirection::LeftToRight => Direction::LeftToRight,
            ShapeDirection::RightToLeft => Direction::RightToLeft,
            ShapeDirection::TopToBottom => Direction::TopToBottom,
            ShapeDirection::BottomToTop => Direction::BottomToTop,
        }
    }
}

fn shape_direction(direction: Direction) -> ShapeDirection {
    match direction {
        Direction::RightToLeft => ShapeDirection::RightToLeft,
        Direction::TopToBottom => ShapeDirection::TopToBottom,
        Direction::BottomToTop => ShapeDirection::BottomToTop,
        Direction::LeftToRight | Direction::Invalid => ShapeDirection::LeftToRight,
    }
}

/// One OpenType feature setting for a run.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct FeatureSetting {
    /// The four-byte OpenType feature tag, such as `liga` or `kern`.
    pub tag: [u8; 4],
    /// The feature value; zero disables the feature.
    pub value: u32,
}

/// Properties applied to a run before the shaper fills in what is unset.
///
/// The defaults are all `None`: the script, direction and language are then
/// guessed from the characters, as XeTeX does when no explicit script or
/// language was requested.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShapeOptions {
    /// An explicit writing direction.
    pub direction: Option<ShapeDirection>,
    /// An ISO 15924 script tag, such as `b"Arab"`.
    pub script: Option<[u8; 4]>,
    /// A BCP 47 language tag, such as `"tr"`.
    pub language: Option<String>,
    /// OpenType feature settings, applied in order.
    pub features: Vec<FeatureSetting>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct WordSettings {
    direction: Option<ShapeDirection>,
    script: Option<[u8; 4]>,
    language: Option<String>,
    features: Vec<([u8; 4], u32)>,
}

impl WordSettings {
    fn of(options: &ShapeOptions) -> WordSettings {
        WordSettings {
            direction: options.direction,
            script: options.script,
            language: options
                .language
                .as_ref()
                .filter(|language| !language.is_empty())
                .map(|language| language.to_ascii_lowercase()),
            features: options
                .features
                .iter()
                .map(|feature| (feature.tag, feature.value))
                .collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PlanKey {
    direction: ShapeDirection,
    script: Option<[u8; 4]>,
    language: Option<String>,
    features: Vec<([u8; 4], u32)>,
}

/// A shaped run: the glyphs in visual order and the direction they were laid
/// out in.
#[derive(Clone, Debug, Default)]
pub struct Shaped {
    /// The glyphs, in visual order.
    pub glyphs: Vec<ShapedGlyph>,
    /// Whether the run was set right to left.
    pub right_to_left: bool,
    /// The word's dimensions, as XeTeX's `measure_native_node` computes
    /// them (XeTeX_ext.c:2030-2190).
    pub dims: Dimensions,
}

/// Per-font shaping state, held in the font's cache slot.
#[derive(Default)]
struct ShapeCache {
    /// Plans keyed by the resolved segment properties they were built for.
    plans: Vec<(PlanKey, ShapePlan)>,
    /// Shaped words by size, input character run and requested settings.
    words: BTreeMap<Scaled, BTreeMap<Vec<u32>, BTreeMap<WordSettings, Shaped>>>,
    word_count: usize,
    /// One reusable input buffer; `GlyphBuffer::clear` returns it with its
    /// allocations intact.
    buffer: Option<UnicodeBuffer>,
    /// Whether rustybuzz accepted the font, once we have tried.
    face_supported: Option<bool>,
}

impl ShapeCache {
    /// Shape `chars` in `font`, answering from the cache when possible.
    fn shaped(&mut self, font: &OtfFont, chars: &[u32], options: &ShapeOptions) -> Shaped {
        let size = font.size_scaled();
        let settings = WordSettings::of(options);
        if let Some(shaped) = self
            .words
            .get(&size)
            .and_then(|words| words.get(chars))
            .and_then(|settings_map| settings_map.get(&settings))
        {
            return shaped.clone();
        }
        let shaped = self.shape_uncached(font, chars, options, &settings);
        self.remember(size, chars, &settings, &shaped);
        shaped
    }

    fn shape_uncached(
        &mut self,
        font: &OtfFont,
        chars: &[u32],
        options: &ShapeOptions,
        settings: &WordSettings,
    ) -> Shaped {
        let face = if self.face_supported == Some(false) {
            None
        } else {
            let face = Face::from_slice(font.program(), 0);
            self.face_supported = Some(face.is_some());
            face
        };
        let Some(face) = face else {
            // The reader accepted the font but rustybuzz did not.  Fall back
            // to the phase-1 mapping rather than lose the run.
            return one_glyph_per_char(font, chars);
        };
        let mut buffer = self.buffer.take().unwrap_or_default();
        buffer.clear();
        for (index, &code) in chars.iter().enumerate() {
            let character = char::from_u32(code).unwrap_or('\u{FFFD}');
            buffer.add(character, index as u32);
        }
        // Explicit properties go first; `guess_segment_properties` only fills
        // in the fields that are still unset.
        if let Some(direction) = options.direction {
            buffer.set_direction(direction.into());
        }
        if let Some(tag) = options.script {
            if let Some(script) = Script::from_iso15924_tag(Tag::from_bytes(&tag)) {
                buffer.set_script(script);
            }
        }
        if let Some(language) = &settings.language {
            if let Ok(language) = language.parse::<Language>() {
                buffer.set_language(language);
            }
        }
        // The script and direction are guessed from the characters, so an
        // Arabic run comes out right to left without being asked.
        buffer.guess_segment_properties();
        let direction = buffer.direction();
        let script = buffer.script();
        let script = (script != rustybuzz::script::UNKNOWN).then_some(script);
        let language = buffer.language();
        let features: Vec<Feature> = settings
            .features
            .iter()
            .map(|&(tag, value)| Feature::new(Tag::from_bytes(&tag), value, ..))
            .collect();
        let key = PlanKey {
            direction: shape_direction(direction),
            script: script.map(|script| script.tag().to_bytes()),
            language: language
                .as_ref()
                .map(|language| language.as_str().to_owned()),
            features: settings.features.clone(),
        };
        let plan = match self.plans.iter().position(|(existing, _)| *existing == key) {
            Some(at) => at,
            None => {
                let plan = ShapePlan::new(&face, direction, script, language.as_ref(), &features);
                if self.plans.len() >= MAX_SHAPE_PLANS {
                    self.plans.remove(0);
                }
                self.plans.push((key, plan));
                self.plans.len() - 1
            }
        };
        let right_to_left = direction == Direction::RightToLeft;
        let glyphs = rustybuzz::shape_with_plan(&face, &self.plans[plan].1, buffer);

        let infos = glyphs.glyph_infos();
        let positions = glyphs.glyph_positions();
        let mut out = Vec::with_capacity(infos.len());
        let mut x = 0.0f32;
        let mut y = 0.0f32;
        let mut pen_scaled: Scaled = 0;
        let mut y_min = 65_536.0f32;
        let mut y_max = -65_536.0f32;
        let lua_scaling = font.is_lua_scaling();
        let mut lua_top: Option<Scaled> = None;
        let mut lua_bottom: Option<Scaled> = None;
        for (info, position) in infos.iter().zip(positions) {
            let gid = u16::try_from(info.glyph_id).unwrap_or(0);
            let advance = font.fix_units(position.x_advance as f32);
            // XeTeX computes each glyph's absolute location from the running
            // pen in font units and then `D2Fix`es it (XeTeXLayoutInterface.cpp
            // getGlyphPositions, XeTeX_ext.c measure_native_node).  Deriving
            // the offset after that quantization keeps writer pen + offset
            // equal to the native location; quantizing the offset alone would
            // drift because D2Fix truncates toward zero.
            let loc_x = font.fix_units(x + position.x_offset as f32);
            let loc_y = if lua_scaling {
                font.units_to_scaled(-(y + position.y_offset as f32))
            } else {
                OtfFont::d2fix(-f64::from(
                    font.units_to_points(y + position.y_offset as f32),
                ))
            };
            out.push(ShapedGlyph {
                glyph: gid,
                advance,
                x_offset: loc_x.saturating_sub(pen_scaled),
                y_offset: loc_y.saturating_neg(),
                cluster: info.cluster,
            });
            pen_scaled = pen_scaled.saturating_add(advance);
            if lua_scaling {
                let y_scaled = loc_y.saturating_neg();
                let (ht, dp) = match font.font().bounds(gid) {
                    Some((_, glyph_y_min, _, glyph_y_max)) => (
                        font.scale_units(glyph_y_max),
                        -font.scale_units(glyph_y_min),
                    ),
                    None => (0, 0),
                };
                let top = y_scaled + ht;
                let bottom = y_scaled - dp;
                lua_top = Some(lua_top.map_or(top, |old| old.max(top)));
                lua_bottom = Some(lua_bottom.map_or(bottom, |old| old.min(bottom)));
            } else {
                // `measure_native_node` reads glyph boxes through the quantized
                // locations (`D2Fix`, then `Fix2D`); positions accumulate in
                // `float` font units (XeTeX_ext.c:2120-2185).
                let y_loc = -(f64::from(loc_y) / 65_536.0) as f32;
                if let Some((_, glyph_y_min, _, glyph_y_max)) = font.font().bounds(gid) {
                    let ht = font.units_to_points(glyph_y_max as f32);
                    let dp = -font.units_to_points(glyph_y_min as f32);
                    if y_loc + ht > y_max {
                        y_max = y_loc + ht;
                    }
                    if y_loc - dp < y_min {
                        y_min = y_loc - dp;
                    }
                } else {
                    if y_loc > y_max {
                        y_max = y_loc;
                    }
                    if y_loc < y_min {
                        y_min = y_loc;
                    }
                }
            }
            x += position.x_advance as f32;
            y += position.y_advance as f32;
        }
        let width = font.fix_units(x);
        let (height, depth) = if lua_scaling {
            (
                lua_top.unwrap_or(0),
                -lua_bottom.unwrap_or(0),
            )
        } else {
            (
                OtfFont::d2fix(f64::from(y_max)),
                -OtfFont::d2fix(f64::from(y_min)),
            )
        };
        self.buffer = Some(glyphs.clear());
        Shaped {
            glyphs: out,
            right_to_left,
            dims: Dimensions::new(width, height, depth),
        }
    }

    /// Keep one shaped word if the cache still has room.
    fn remember(&mut self, size: Scaled, chars: &[u32], settings: &WordSettings, shaped: &Shaped) {
        if self.word_count >= MAX_SHAPED_WORDS {
            return;
        }
        let inserted = {
            let words = self.words.entry(size).or_default();
            let by_settings = words.entry(chars.to_vec()).or_default();
            if by_settings.contains_key(settings) {
                false
            } else {
                by_settings.insert(settings.clone(), shaped.clone());
                true
            }
        };
        if inserted {
            self.word_count += 1;
        }
    }
}

/// Shape a run of Unicode scalars in `font`, at the size the font is used at.
///
/// The cluster of a glyph is the index of the character it belongs to in
/// `chars`.  A character the font has no glyph for is set to `.notdef` and
/// keeps its place in the run; the caller reports it as TeX's
/// `char_warning`.
#[must_use]
pub fn shape(font: &OtfFont, chars: &[u32]) -> Shaped {
    shape_with(font, chars, &ShapeOptions::default())
}

/// Shape a run with explicit script, direction, language or OpenType
/// feature settings.
///
/// Fields left `None` are guessed from the characters, exactly as [`shape`]
/// does.
#[must_use]
pub fn shape_with(font: &OtfFont, chars: &[u32], options: &ShapeOptions) -> Shaped {
    if chars.is_empty() {
        return Shaped::default();
    }
    font.with_cache(ShapeCache::default, |cache| {
        cache.shaped(font, chars, options)
    })
}

/// The OpenType layout script tags a font supports, in the font's table order.
///
/// The tags are four-byte OpenType script tags, such as `*b"latn"`.  As in
/// XeTeX's `\XeTeXOTcountscripts`/`\XeTeXOTscripttag`, the answer is the
/// longer of the GSUB and GPOS script lists; when they match, the GPOS list is
/// used.  A font without layout tables has no script tags.
#[must_use]
pub fn script_tags(font: &OtfFont) -> Vec<[u8; 4]> {
    let Some(face) = Face::from_slice(font.program(), 0) else {
        return Vec::new();
    };
    let tables = face.tables();
    let gsub = tables.gsub.as_ref().map(layout_scripts).unwrap_or_default();
    let gpos = tables.gpos.as_ref().map(layout_scripts).unwrap_or_default();
    if gsub.len() > gpos.len() {
        gsub
    } else {
        gpos
    }
}

fn layout_scripts(table: &LayoutTable<'_>) -> Vec<[u8; 4]> {
    table
        .scripts
        .into_iter()
        .map(|script| script.tag.to_bytes())
        .collect()
}

/// The OpenType language system tags a script has, GSUB first and then GPOS.
///
/// The tags are four-byte OpenType language tags, such as `*b"TRK "`.  The
/// default language system is implicit and not listed, matching XeTeX's
/// `\XeTeXOTcountlanguages`/`\XeTeXOTlanguagetag`.  Both layout tables
/// contribute, so a language defined in both appears once for each table, in
/// the order XeTeX counts it.
#[must_use]
pub fn language_tags(font: &OtfFont, script: [u8; 4]) -> Vec<[u8; 4]> {
    let Some(face) = Face::from_slice(font.program(), 0) else {
        return Vec::new();
    };
    let tables = face.tables();
    let tag = Tag::from_bytes(&script);
    let mut tags = Vec::new();
    for table in [tables.gsub.as_ref(), tables.gpos.as_ref()]
        .into_iter()
        .flatten()
    {
        if let Some(record) = table.scripts.find(tag) {
            tags.extend(
                record
                    .languages
                    .into_iter()
                    .map(|language| language.tag.to_bytes()),
            );
        }
    }
    tags
}

/// The OpenType feature tags a script and language system select, GSUB first
/// and then GPOS.
///
/// `language` is a four-byte language-system tag such as `*b"TRK "`; `None`
/// or an all-zero tag selects the script's default language system.  A
/// language the script does not define selects no features from that table,
/// as in HarfBuzz and XeTeX's `\XeTeXOTcountfeatures`/`\XeTeXOTfeaturetag`.
/// Tags keep the order the font lists them and can repeat when both layout
/// tables contribute the feature.
#[must_use]
pub fn feature_tags(font: &OtfFont, script: [u8; 4], language: Option<[u8; 4]>) -> Vec<[u8; 4]> {
    let Some(face) = Face::from_slice(font.program(), 0) else {
        return Vec::new();
    };
    let tables = face.tables();
    let script_tag = Tag::from_bytes(&script);
    let language_tag = match language {
        Some(tag) if tag != [0; 4] => Some(Tag::from_bytes(&tag)),
        _ => None,
    };
    let mut tags = Vec::new();
    for table in [tables.gsub.as_ref(), tables.gpos.as_ref()]
        .into_iter()
        .flatten()
    {
        let Some(record) = table.scripts.find(script_tag) else {
            continue;
        };
        let system = match language_tag {
            None => record.default_language,
            Some(tag) => match record.languages.find(tag) {
                Some(system) => Some(system),
                None => continue,
            },
        };
        let Some(system) = system else {
            continue;
        };
        for index in system.feature_indices {
            if let Some(feature) = table.features.get(index) {
                tags.push(feature.tag.to_bytes());
            }
        }
    }
    tags
}

/// The phase-1 mapping, for a font rustybuzz cannot read: one glyph per
/// character, its advance from `hmtx`, no offsets.
fn one_glyph_per_char(font: &OtfFont, chars: &[u32]) -> Shaped {
    let mut out = Vec::with_capacity(chars.len());
    let mut x = 0.0f32;
    let mut y_min = 65_536.0f32;
    let mut y_max = -65_536.0f32;
    for (index, &code) in chars.iter().enumerate() {
        let character = char::from_u32(code).unwrap_or('\u{FFFD}');
        let glyph = font.glyph(character).unwrap_or(0);
        let advance_units = font.font().advance(glyph).unwrap_or(0);
        out.push(ShapedGlyph {
            glyph,
            advance: font.fix_units(advance_units as f32),
            x_offset: 0,
            y_offset: 0,
            cluster: index as u32,
        });
        if let Some((_, glyph_y_min, _, glyph_y_max)) = font.font().bounds(glyph) {
            let ht = font.units_to_points(glyph_y_max as f32);
            let dp = -font.units_to_points(glyph_y_min as f32);
            if ht > y_max {
                y_max = ht;
            }
            if -dp < y_min {
                y_min = -dp;
            }
        }
        x += advance_units as f32;
    }
    Shaped {
        glyphs: out,
        right_to_left: false,
        dims: Dimensions::new(
            font.fix_units(x),
            OtfFont::d2fix(f64::from(y_max)),
            -OtfFont::d2fix(f64::from(y_min)),
        ),
    }
}

#[cfg(test)]
mod tests {
    use prelum_box::{Dimensions, ShapedGlyph};
    use prelum_font::DESIGN_SIZE;
    use prelum_font_otf::OtfFont;

    use super::{
        shape_with, ShapeCache, ShapeOptions, Shaped, WordSettings, MAX_SHAPED_WORDS,
        MAX_SHAPE_PLANS,
    };

    #[test]
    fn the_plan_cache_is_reused_and_bounded() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../refs/engines/tectonic/tests/assets/LinLibertine_R_G.ttf");
        let Ok(bytes) = std::fs::read(path) else {
            eprintln!("skipping: refs/ is not checked out");
            return;
        };
        let expected_font = OtfFont::parse(&bytes, DESIGN_SIZE).expect("a valid OpenType font");
        let default = ShapeOptions::default();
        let fi = ['f' as u32, 'i' as u32];
        let expected = shape_with(&expected_font, &fi, &default);

        let font = OtfFont::parse(&bytes, DESIGN_SIZE).expect("a valid OpenType font");
        font.with_cache(ShapeCache::default, |cache| {
            cache.shaped(&font, &['a' as u32], &default);
            assert_eq!(cache.plans.len(), 1);
            cache.shaped(&font, &['b' as u32], &default);
            assert_eq!(
                cache.plans.len(),
                1,
                "another word with the same settings reuses the plan"
            );

            for index in 0..(MAX_SHAPE_PLANS * 2) {
                let options = ShapeOptions {
                    language: Some(format!("l{index}")),
                    ..default.clone()
                };
                cache.shaped(&font, &['a' as u32], &options);
            }
            assert_eq!(cache.plans.len(), MAX_SHAPE_PLANS);
            assert!(
                cache.plans.iter().all(|(key, _)| key.language.is_some()),
                "the oldest plan was retired before the newest ones"
            );

            let after = cache.shaped(&font, &fi, &default);
            assert_eq!(after.glyphs, expected.glyphs);
            assert_eq!(after.right_to_left, expected.right_to_left);
        });
    }

    #[test]
    fn a_shaped_word_is_reused_and_the_cache_is_bounded() {
        let mut cache = ShapeCache::default();
        let word = Shaped {
            glyphs: vec![ShapedGlyph {
                glyph: 7,
                advance: 100,
                x_offset: 0,
                y_offset: 0,
                cluster: 0,
            }],
            right_to_left: false,
            dims: Dimensions::default(),
        };
        let settings = WordSettings::default();
        cache.remember(65_536, &[65], &settings, &word);
        let hit = cache
            .words
            .get(&65_536)
            .and_then(|words| words.get(&[65][..]))
            .and_then(|settings_map| settings_map.get(&settings))
            .expect("the word is cached");
        assert_eq!(hit.glyphs, word.glyphs);
        assert_eq!(hit.right_to_left, word.right_to_left);
        assert_eq!(cache.word_count, 1);

        cache.remember(65_536, &[65], &settings, &word);
        assert_eq!(cache.word_count, 1, "a repeated word is not counted twice");

        let other = WordSettings {
            language: Some("en".to_owned()),
            ..settings.clone()
        };
        cache.remember(65_536, &[65], &other, &word);
        assert_eq!(cache.word_count, 2, "settings are part of the key");

        for code in 1..=u32::try_from(MAX_SHAPED_WORDS).unwrap() {
            cache.remember(65_536, &[code], &settings, &word);
        }
        assert_eq!(cache.word_count, MAX_SHAPED_WORDS);
        let total: usize = cache
            .words
            .get(&65_536)
            .unwrap()
            .values()
            .map(|settings_map| settings_map.len())
            .sum();
        assert_eq!(total, MAX_SHAPED_WORDS);
    }
}
