use super::*;

/// A minimal grid-pattern detector to exercise the trait. Real Codex/Gemini
/// detectors (Wave 2) match smoke-captured prompts; this stand-in matches a
/// trailing prompt glyph on the cursor row and rejects a known false-ready
/// auth banner, mirroring the discipline the real impls must follow.
struct PromptGlyphDetector;
impl ReadinessDetector for PromptGlyphDetector {
    fn provider_name(&self) -> &str {
        "test-cli"
    }
    fn is_ready(&self, screen: &ScreenView) -> Result<bool, ReadinessError> {
        if screen.visible_text.contains("Waiting for auth") {
            return Ok(false); // known false-ready (the Gemini trap)
        }
        Ok(screen.visible_text.trim_end().ends_with('\u{276f}')) // matches "❯"
    }
}

fn view(text: &str) -> ScreenView<'_> {
    ScreenView {
        visible_text: text,
        cursor_row: 0,
        cursor_col: 0,
        osc_title: None,
        osc_progress: None,
    }
}

#[test]
fn ready_on_prompt_glyph() {
    let d = PromptGlyphDetector;
    assert_eq!(d.is_ready(&view("project \u{276f}")), Ok(true));
    assert_eq!(d.is_ready(&view("loading...")), Ok(false));
}

#[test]
fn auth_wall_is_not_ready() {
    let d = PromptGlyphDetector;
    // Even with a trailing glyph, the auth banner must report not-ready.
    assert_eq!(d.is_ready(&view("Waiting for auth \u{276f}")), Ok(false));
}

#[test]
fn no_signal_detector_errors_never_guesses() {
    // "goose" is the canonical genuinely-unhosted CLI (opencode graduated
    // to a real detector at).
    let d = NoSignalDetector {
        provider: "goose".to_string(),
    };
    // The detector reports the real provider name (not the literal
    // "unknown") in both provider_name() and the error (cv-789fdba0).
    assert_eq!(d.provider_name(), "goose");
    assert_eq!(
        d.is_ready(&view("anything at all, 9999 bytes of banner")),
        Err(ReadinessError::UnknownReadinessSignal {
            provider: "goose".into()
        })
    );
}
