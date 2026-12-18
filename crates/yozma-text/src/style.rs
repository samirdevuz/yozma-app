//! How a text is dressed for where it is going, by rule. "Official" and "Own" are rewrites by a
//! model, so here they are the same as Formal, which is also what is left if the model cannot be
//! reached.

use crate::map_sentence_starts;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextStyle {
    #[default]
    Formal,
    Casual,
    VeryCasual,
    Official,
    /// The person's own description of how the text should read, applied by a model. Plus and Pro.
    Own,
}

impl TextStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            TextStyle::Formal => "formal",
            TextStyle::Casual => "casual",
            TextStyle::VeryCasual => "very_casual",
            TextStyle::Official => "official",
            TextStyle::Own => "own",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [TextStyle::Formal, TextStyle::Casual, TextStyle::VeryCasual, TextStyle::Official, TextStyle::Own]
            .into_iter()
            .find(|style| style.as_str() == value)
    }
}

fn without_final_period(text: &str) -> &str {
    // An ellipsis was said on purpose, and an abbreviation's dot is not on the last word alone.
    match text.strip_suffix('.') {
        Some(rest) if !rest.ends_with('.') => rest,
        _ => text,
    }
}

pub fn apply_style(text: &str, style: TextStyle) -> String {
    match style {
        TextStyle::Formal | TextStyle::Official | TextStyle::Own => text.to_string(),
        TextStyle::Casual => without_final_period(text).to_string(),
        // Only the capital a sentence start gave it. Every other capital is someone's name.
        TextStyle::VeryCasual => map_sentence_starts(without_final_period(text), |ch, out| out.extend(ch.to_lowercase())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAID: &str = "Salom, ertaga kelasizmi? Soat 12 da boʻlsa, menga qulay.";

    #[test]
    fn formal_leaves_the_text_as_it_is() {
        assert_eq!(apply_style(SAID, TextStyle::Formal), SAID);
    }

    #[test]
    fn casual_drops_only_the_last_period() {
        assert_eq!(apply_style(SAID, TextStyle::Casual), "Salom, ertaga kelasizmi? Soat 12 da boʻlsa, menga qulay");
        assert_eq!(apply_style("Haqiqatan ham...", TextStyle::Casual), "Haqiqatan ham...", "an ellipsis was said on purpose");
        assert_eq!(apply_style("Rostmi?", TextStyle::Casual), "Rostmi?");
    }

    #[test]
    fn very_casual_also_takes_the_capitals_off_sentences_and_only_those() {
        assert_eq!(apply_style(SAID, TextStyle::VeryCasual), "salom, ertaga kelasizmi? soat 12 da boʻlsa, menga qulay");
        assert_eq!(apply_style("Salom, Aziz.", TextStyle::VeryCasual), "salom, Aziz");
        assert_eq!(apply_style("Ўзбекистон гўзал.", TextStyle::VeryCasual), "ўзбекистон гўзал");
        assert_eq!(apply_style("USB kerak.", TextStyle::VeryCasual), "USB kerak");
        assert_eq!(apply_style("Bu my.gov.uz sayti", TextStyle::VeryCasual), "bu my.gov.uz sayti");
    }

    #[test]
    fn official_falls_back_to_formal_by_rule() {
        assert_eq!(apply_style(SAID, TextStyle::Official), SAID);
    }

    #[test]
    fn styles_survive_being_written_down() {
        for style in [TextStyle::Formal, TextStyle::Casual, TextStyle::VeryCasual, TextStyle::Official, TextStyle::Own] {
            assert_eq!(TextStyle::parse(style.as_str()), Some(style));
        }
        assert_eq!(TextStyle::parse("loud"), None);
    }
}
