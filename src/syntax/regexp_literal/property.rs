use icu_properties::{
    CodePointMapData, CodePointSetData, CodePointSetDataBorrowed, PropertyParser,
    props::{self, GeneralCategory, GeneralCategoryGroup, Script},
    script::ScriptWithExtensions,
};

pub(super) fn contains_strings(property: &str) -> Result<bool, &'static str> {
    if let Some((name, value)) = property.split_once('=') {
        let valid = property_value(value)
            && match name {
                "General_Category" | "gc" => general_category(value),
                "Script" | "sc" | "Script_Extensions" | "scx" => {
                    PropertyParser::<Script>::new().get_strict(value).is_some()
                }
                _ => false,
            };
        return valid
            .then_some(false)
            .ok_or("unknown regular expression Unicode property or value");
    }
    if STRING_PROPERTIES.contains(&property) {
        return Ok(true);
    }
    if property_value(property)
        && (binary_property(property).is_some() || general_category(property))
    {
        return Ok(false);
    }
    Err("unknown regular expression Unicode property")
}

fn property_value(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
}

fn general_category(value: &str) -> bool {
    PropertyParser::<GeneralCategoryGroup>::new()
        .get_strict(value)
        .is_some()
}

#[derive(Clone, Copy)]
pub(crate) enum RuntimeUnicodeProperty {
    Category(GeneralCategoryGroup),
    Script(Script),
    ScriptExtensions(Script),
    Set(CodePointSetDataBorrowed<'static>),
    Ascii,
    Any,
    Assigned,
}

impl RuntimeUnicodeProperty {
    pub(crate) fn contains(self, point: u32) -> bool {
        match self {
            Self::Category(category) => {
                category.contains(CodePointMapData::<GeneralCategory>::new().get32(point))
            }
            Self::Script(script) => CodePointMapData::<Script>::new().get32(point) == script,
            Self::ScriptExtensions(script) => {
                ScriptWithExtensions::new().has_script32(point, script)
            }
            Self::Set(set) => set.contains32(point),
            Self::Ascii => point < 0x80,
            Self::Any => point <= 0x10_ffff,
            Self::Assigned => {
                CodePointMapData::<GeneralCategory>::new().get32(point)
                    != GeneralCategory::Unassigned
            }
        }
    }
}

pub(crate) fn runtime_unicode_property(property: &str) -> Option<RuntimeUnicodeProperty> {
    use RuntimeUnicodeProperty as Unicode;
    if let Some((name, value)) = property.split_once('=') {
        return match name {
            "General_Category" | "gc" => PropertyParser::<GeneralCategoryGroup>::new()
                .get_strict(value)
                .map(Unicode::Category),
            "Script" | "sc" => PropertyParser::<Script>::new()
                .get_strict(value)
                .map(Unicode::Script),
            "Script_Extensions" | "scx" => PropertyParser::<Script>::new()
                .get_strict(value)
                .map(Unicode::ScriptExtensions),
            _ => None,
        };
    }
    binary_property(property).or_else(|| {
        PropertyParser::<GeneralCategoryGroup>::new()
            .get_strict(property)
            .map(Unicode::Category)
    })
}

fn binary_property(property: &str) -> Option<RuntimeUnicodeProperty> {
    let index = BINARY_PROPERTIES
        .binary_search_by_key(&property, |(name, _)| *name)
        .ok()?;
    Some(BINARY_PROPERTIES[index].1)
}

const fn set<P: props::BinaryProperty>() -> RuntimeUnicodeProperty {
    RuntimeUnicodeProperty::Set(CodePointSetData::new::<P>())
}

// ECMA-262 binary Unicode property names and aliases.
use RuntimeUnicodeProperty as Unicode;

const BINARY_PROPERTIES: &[(&str, RuntimeUnicodeProperty)] = &[
    ("AHex", set::<props::AsciiHexDigit>()),
    ("ASCII", Unicode::Ascii),
    ("ASCII_Hex_Digit", set::<props::AsciiHexDigit>()),
    ("Alpha", set::<props::Alphabetic>()),
    ("Alphabetic", set::<props::Alphabetic>()),
    ("Any", Unicode::Any),
    ("Assigned", Unicode::Assigned),
    ("Bidi_C", set::<props::BidiControl>()),
    ("Bidi_Control", set::<props::BidiControl>()),
    ("Bidi_M", set::<props::BidiMirrored>()),
    ("Bidi_Mirrored", set::<props::BidiMirrored>()),
    ("CI", set::<props::CaseIgnorable>()),
    ("CWCF", set::<props::ChangesWhenCasefolded>()),
    ("CWCM", set::<props::ChangesWhenCasemapped>()),
    ("CWKCF", set::<props::ChangesWhenNfkcCasefolded>()),
    ("CWL", set::<props::ChangesWhenLowercased>()),
    ("CWT", set::<props::ChangesWhenTitlecased>()),
    ("CWU", set::<props::ChangesWhenUppercased>()),
    ("Case_Ignorable", set::<props::CaseIgnorable>()),
    ("Cased", set::<props::Cased>()),
    (
        "Changes_When_Casefolded",
        set::<props::ChangesWhenCasefolded>(),
    ),
    (
        "Changes_When_Casemapped",
        set::<props::ChangesWhenCasemapped>(),
    ),
    (
        "Changes_When_Lowercased",
        set::<props::ChangesWhenLowercased>(),
    ),
    (
        "Changes_When_NFKC_Casefolded",
        set::<props::ChangesWhenNfkcCasefolded>(),
    ),
    (
        "Changes_When_Titlecased",
        set::<props::ChangesWhenTitlecased>(),
    ),
    (
        "Changes_When_Uppercased",
        set::<props::ChangesWhenUppercased>(),
    ),
    ("DI", set::<props::DefaultIgnorableCodePoint>()),
    ("Dash", set::<props::Dash>()),
    (
        "Default_Ignorable_Code_Point",
        set::<props::DefaultIgnorableCodePoint>(),
    ),
    ("Dep", set::<props::Deprecated>()),
    ("Deprecated", set::<props::Deprecated>()),
    ("Dia", set::<props::Diacritic>()),
    ("Diacritic", set::<props::Diacritic>()),
    ("EBase", set::<props::EmojiModifierBase>()),
    ("EComp", set::<props::EmojiComponent>()),
    ("EMod", set::<props::EmojiModifier>()),
    ("EPres", set::<props::EmojiPresentation>()),
    ("Emoji", set::<props::Emoji>()),
    ("Emoji_Component", set::<props::EmojiComponent>()),
    ("Emoji_Modifier", set::<props::EmojiModifier>()),
    ("Emoji_Modifier_Base", set::<props::EmojiModifierBase>()),
    ("Emoji_Presentation", set::<props::EmojiPresentation>()),
    ("Ext", set::<props::Extender>()),
    ("ExtPict", set::<props::ExtendedPictographic>()),
    (
        "Extended_Pictographic",
        set::<props::ExtendedPictographic>(),
    ),
    ("Extender", set::<props::Extender>()),
    ("Gr_Base", set::<props::GraphemeBase>()),
    ("Gr_Ext", set::<props::GraphemeExtend>()),
    ("Grapheme_Base", set::<props::GraphemeBase>()),
    ("Grapheme_Extend", set::<props::GraphemeExtend>()),
    ("Hex", set::<props::HexDigit>()),
    ("Hex_Digit", set::<props::HexDigit>()),
    ("IDC", set::<props::IdContinue>()),
    ("IDS", set::<props::IdStart>()),
    ("IDSB", set::<props::IdsBinaryOperator>()),
    ("IDST", set::<props::IdsTrinaryOperator>()),
    ("IDS_Binary_Operator", set::<props::IdsBinaryOperator>()),
    ("IDS_Trinary_Operator", set::<props::IdsTrinaryOperator>()),
    ("ID_Continue", set::<props::IdContinue>()),
    ("ID_Start", set::<props::IdStart>()),
    ("Ideo", set::<props::Ideographic>()),
    ("Ideographic", set::<props::Ideographic>()),
    ("Join_C", set::<props::JoinControl>()),
    ("Join_Control", set::<props::JoinControl>()),
    ("LOE", set::<props::LogicalOrderException>()),
    (
        "Logical_Order_Exception",
        set::<props::LogicalOrderException>(),
    ),
    ("Lower", set::<props::Lowercase>()),
    ("Lowercase", set::<props::Lowercase>()),
    ("Math", set::<props::Math>()),
    ("NChar", set::<props::NoncharacterCodePoint>()),
    (
        "Noncharacter_Code_Point",
        set::<props::NoncharacterCodePoint>(),
    ),
    ("Pat_Syn", set::<props::PatternSyntax>()),
    ("Pat_WS", set::<props::PatternWhiteSpace>()),
    ("Pattern_Syntax", set::<props::PatternSyntax>()),
    ("Pattern_White_Space", set::<props::PatternWhiteSpace>()),
    ("QMark", set::<props::QuotationMark>()),
    ("Quotation_Mark", set::<props::QuotationMark>()),
    ("RI", set::<props::RegionalIndicator>()),
    ("Radical", set::<props::Radical>()),
    ("Regional_Indicator", set::<props::RegionalIndicator>()),
    ("SD", set::<props::SoftDotted>()),
    ("STerm", set::<props::SentenceTerminal>()),
    ("Sentence_Terminal", set::<props::SentenceTerminal>()),
    ("Soft_Dotted", set::<props::SoftDotted>()),
    ("Term", set::<props::TerminalPunctuation>()),
    ("Terminal_Punctuation", set::<props::TerminalPunctuation>()),
    ("UIdeo", set::<props::UnifiedIdeograph>()),
    ("Unified_Ideograph", set::<props::UnifiedIdeograph>()),
    ("Upper", set::<props::Uppercase>()),
    ("Uppercase", set::<props::Uppercase>()),
    ("VS", set::<props::VariationSelector>()),
    ("Variation_Selector", set::<props::VariationSelector>()),
    ("White_Space", set::<props::WhiteSpace>()),
    ("XIDC", set::<props::XidContinue>()),
    ("XIDS", set::<props::XidStart>()),
    ("XID_Continue", set::<props::XidContinue>()),
    ("XID_Start", set::<props::XidStart>()),
    ("space", set::<props::WhiteSpace>()),
];

const STRING_PROPERTIES: &[&str] = &[
    "Basic_Emoji",
    "Emoji_Keycap_Sequence",
    "RGI_Emoji",
    "RGI_Emoji_Flag_Sequence",
    "RGI_Emoji_Modifier_Sequence",
    "RGI_Emoji_Tag_Sequence",
    "RGI_Emoji_ZWJ_Sequence",
];
