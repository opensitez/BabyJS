mod data;

use icu_properties::{EmojiSetData, props::BasicEmoji};

#[derive(Clone, Copy)]
pub(super) enum EmojiProperty {
    Basic,
    Keycap,
    Flag,
    Modifier,
    Tag,
    Zwj,
    Rgi,
}

impl EmojiProperty {
    pub(super) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "Basic_Emoji" => Self::Basic,
            "Emoji_Keycap_Sequence" => Self::Keycap,
            "RGI_Emoji_Flag_Sequence" => Self::Flag,
            "RGI_Emoji_Modifier_Sequence" => Self::Modifier,
            "RGI_Emoji_Tag_Sequence" => Self::Tag,
            "RGI_Emoji_ZWJ_Sequence" => Self::Zwj,
            "RGI_Emoji" => Self::Rgi,
            _ => return None,
        })
    }

    pub(super) fn widths(self) -> &'static [usize] {
        match self {
            Self::Basic => &[1, 2],
            Self::Keycap => &[3],
            Self::Flag | Self::Modifier => &[2],
            Self::Tag => &[7],
            Self::Zwj => &[3, 4, 5, 6, 7, 8, 10],
            Self::Rgi => &[1, 2, 3, 4, 5, 6, 7, 8, 10],
        }
    }

    pub(super) fn contains<C: Copy + Into<u32>>(self, candidate: &[C]) -> bool {
        match self {
            Self::Basic => basic(candidate),
            Self::Keycap => keycap(candidate),
            Self::Flag => contains(data::FLAG_2, candidate),
            Self::Modifier => contains(data::MODIFIER_2, candidate),
            Self::Tag => contains(data::TAG_7, candidate),
            Self::Zwj => zwj(candidate),
            Self::Rgi => match candidate.len() {
                1 => basic(candidate),
                2 => {
                    basic(candidate)
                        || contains(data::FLAG_2, candidate)
                        || contains(data::MODIFIER_2, candidate)
                }
                3 => keycap(candidate) || zwj(candidate),
                7 => contains(data::TAG_7, candidate) || zwj(candidate),
                _ => zwj(candidate),
            },
        }
    }
}

fn contains<C: Copy + Into<u32>, const WIDTH: usize>(
    rows: &[[u32; WIDTH]],
    candidate: &[C],
) -> bool {
    candidate.len() == WIDTH
        && rows
            .binary_search_by(|entry| {
                entry
                    .iter()
                    .copied()
                    .cmp(candidate.iter().copied().map(Into::into))
            })
            .is_ok()
}

fn zwj<C: Copy + Into<u32>>(candidate: &[C]) -> bool {
    match candidate.len() {
        3 => contains(data::ZWJ_3, candidate),
        4 => contains(data::ZWJ_4, candidate),
        5 => contains(data::ZWJ_5, candidate),
        6 => contains(data::ZWJ_6, candidate),
        7 => contains(data::ZWJ_7, candidate),
        8 => contains(data::ZWJ_8, candidate),
        10 => contains(data::ZWJ_10, candidate),
        _ => false,
    }
}

fn basic<C: Copy + Into<u32>>(candidate: &[C]) -> bool {
    let data = EmojiSetData::new::<BasicEmoji>();
    match candidate {
        [point] => data.contains32((*point).into()),
        [first, second] => {
            let Some(first) = char::from_u32((*first).into()) else {
                return false;
            };
            let Some(second) = char::from_u32((*second).into()) else {
                return false;
            };
            let mut bytes = [0; 8];
            let first_size = first.encode_utf8(&mut bytes).len();
            let second_size = second.encode_utf8(&mut bytes[first_size..]).len();
            data.contains_utf8(&bytes[..first_size + second_size])
        }
        _ => false,
    }
}

fn keycap<C: Copy + Into<u32>>(candidate: &[C]) -> bool {
    matches!(candidate, [first, selector, mark]
        if matches!((*first).into(), 0x23 | 0x2a | 0x30..=0x39)
            && (*selector).into() == 0xfe0f
            && (*mark).into() == 0x20e3)
}
