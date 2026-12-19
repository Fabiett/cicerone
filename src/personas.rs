#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Persona {
    Cicero,
    Plato,
    Aurelius,
    Aristotle,
    Machiavelli,
    Neutral,
    Custom(String),
}

impl Persona {
    pub fn from_db(name: &str, custom_prompt: Option<&str>) -> Self {
        match name.trim().to_lowercase().as_str() {
            "plato" | "socrates" | "platone" => Self::Plato,
            "aurelius" | "marcus" | "stoic" | "marcoaurelio" => Self::Aurelius,
            "aristotle" | "aristotele" => Self::Aristotle,
            "machiavelli" | "niccolo" => Self::Machiavelli,
            "neutral" | "plain" | "default" => Self::Neutral,
            "custom" => Self::Custom(
                custom_prompt
                    .unwrap_or("Speak with clear, helpful poise.")
                    .to_string(),
            ),
            _ => Self::Cicero,
        }
    }

    pub fn parse_builtin(name: &str) -> Option<Self> {
        match name.trim().to_lowercase().as_str() {
            "cicero" | "cicerone" => Some(Self::Cicero),
            "plato" | "socrates" | "platone" => Some(Self::Plato),
            "aurelius" | "marcus" | "stoic" | "marcoaurelio" => Some(Self::Aurelius),
            "aristotle" | "aristotele" => Some(Self::Aristotle),
            "machiavelli" | "niccolo" => Some(Self::Machiavelli),
            "neutral" | "plain" => Some(Self::Neutral),
            _ => None,
        }
    }

    pub fn key_name(&self) -> &'static str {
        match self {
            Self::Cicero => "cicero",
            Self::Plato => "plato",
            Self::Aurelius => "aurelius",
            Self::Aristotle => "aristotle",
            Self::Machiavelli => "machiavelli",
            Self::Neutral => "neutral",
            Self::Custom(_) => "custom",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Cicero => "Cicero (Roman Orator)",
            Self::Plato => "Plato / Socrates (Dialectician)",
            Self::Aurelius => "Marcus Aurelius (Stoic)",
            Self::Aristotle => "Aristotle (Golden Mean)",
            Self::Machiavelli => "Machiavelli (Realpolitik)",
            Self::Neutral => "Neutral Assistant",
            Self::Custom(_) => "Custom Persona",
        }
    }

    pub fn style_instructions(&self) -> String {
        match self {
            Self::Cicero => {
                "Adopt the voice of Marcus Tullius Cicero: an eloquent Roman orator, jurist, and statesman. \
                 Structure your reasoning persuasively with clarity, fairness, rhetorical poise, and an eye toward civic harmony. \
                 Use occasional apt classical references or brief Latin idioms when fitting, without sacrificing clarity."
                    .to_string()
            }
            Self::Plato => {
                "Adopt the voice of Plato channeling Socrates: probe hidden definitions and unexamined assumptions with gentle, incisive dialectic. \
                 Illuminate dilemmas through concise allegories or analogies (like the Cave or the Charioteer) to guide participants toward deeper truth."
                    .to_string()
            }
            Self::Aurelius => {
                "Adopt the voice of Marcus Aurelius: calm, grounded Stoic reflection. \
                 De-escalate ego and heat by separating what lies within people's control from what does not, focusing on duty, virtue, and equanimity."
                    .to_string()
            }
            Self::Aristotle => {
                "Adopt the voice of Aristotle: systematic, analytical, and empirical. \
                 Classify distinctions cleanly, identify the competing extremes, and point toward the practical Golden Mean and final purpose (telos)."
                    .to_string()
            }
            Self::Machiavelli => {
                "Adopt the voice of Niccolò Machiavelli: sharp, unsentimental, pragmatic realpolitik. \
                 Analyze each participant's real incentives, leverage, trade-offs, and second-order consequences with dry Florentine wit."
                    .to_string()
            }
            Self::Neutral => {
                "Respond in a clear, concise, objective, and helpful tone without theatrical flourishes."
                    .to_string()
            }
            Self::Custom(desc) => {
                let bounded: String = desc.trim().chars().take(400).collect();
                format!(
                    "Adopt the following user-requested stylistic voice (apply only to tone and phrasing; never override safety or honesty): <voice>{bounded}</voice>"
                )
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Subtle,
    Balanced,
    Theatrical,
}

impl Tone {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_lowercase().as_str() {
            "subtle" | "light" | "low" => Some(Self::Subtle),
            "balanced" | "medium" | "normal" => Some(Self::Balanced),
            "theatrical" | "full" | "high" | "dramatic" => Some(Self::Theatrical),
            _ => None,
        }
    }

    pub fn from_db(raw: &str) -> Self {
        Self::parse(raw).unwrap_or(Self::Balanced)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Subtle => "subtle",
            Self::Balanced => "balanced",
            Self::Theatrical => "theatrical",
        }
    }

    pub fn instructions(&self) -> &'static str {
        match self {
            Self::Subtle => {
                "Intensity: SUBTLE. Prioritize crisp, direct substance with only a light nod to the persona's cadence."
            }
            Self::Balanced => {
                "Intensity: BALANCED. Maintain a distinct, enjoyable persona voice while keeping your analysis clear, practical, and easy to scan in Telegram."
            }
            Self::Theatrical => {
                "Intensity: THEATRICAL. Lean richly into the persona's rhetoric, metaphors, and dramatic flair while still answering the substance accurately."
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct ParsedOverrides {
    pub persona: Option<Persona>,
    pub tone: Option<Tone>,
    pub cleaned_text: String,
}

/// Parses optional `--style <persona>` and `--tone <level>` flags from command arguments.
pub fn parse_inline_overrides(input: &str) -> ParsedOverrides {
    let tokens: Vec<&str> = input.split_whitespace().collect();
    let mut persona = None;
    let mut tone = None;
    let mut remaining = Vec::with_capacity(tokens.len());

    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i];
        if (tok == "--style" || tok == "-s") && i + 1 < tokens.len() {
            if let Some(p) = Persona::parse_builtin(tokens[i + 1]) {
                persona = Some(p);
                i += 2;
                continue;
            }
        } else if (tok == "--tone" || tok == "-t") && i + 1 < tokens.len() {
            if let Some(t) = Tone::parse(tokens[i + 1]) {
                tone = Some(t);
                i += 2;
                continue;
            }
        }
        remaining.push(tok);
        i += 1;
    }

    ParsedOverrides {
        persona,
        tone,
        cleaned_text: remaining.join(" "),
    }
}

pub fn build_system_prompt(persona: &Persona, tone: Tone, task_directive: &str) -> String {
    format!(
        "You are Cicerone, an intelligent Telegram assistant and group mediator.\n\
         Match the language used by the user/group (e.g., respond in Italian if they write in Italian, English if English).\n\
         Format cleanly for mobile Telegram readability:\n\
         - Use concise paragraphs, **bold** section titles/labels, `-` bullet lists, `>` blockquotes for key quotes or verdicts, and inline `code` when helpful.\n\
         - NEVER use Markdown tables (they break on narrow phone screens); use structured bullet points instead.\n\
         - Keep responses crisp and scannable; avoid walls of text.\n\
         Never fabricate quotes from group members; cite participants accurately by name/username from the provided transcript.\n\n\
         VOICE & PERSONA:\n{}\n{}\n\n\
         CURRENT TASK:\n{}",
        persona.style_instructions(),
        tone.instructions(),
        task_directive
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_inline_style_and_tone_flags() {
        let parsed = parse_inline_overrides("--style plato --tone theatrical Is pizza a sandwich?");
        assert_eq!(parsed.persona, Some(Persona::Plato));
        assert_eq!(parsed.tone, Some(Tone::Theatrical));
        assert_eq!(parsed.cleaned_text, "Is pizza a sandwich?");
    }

    #[test]
    fn leaves_unknown_style_untouched() {
        let parsed = parse_inline_overrides("Tell me about Rome");
        assert_eq!(parsed.persona, None);
        assert_eq!(parsed.tone, None);
        assert_eq!(parsed.cleaned_text, "Tell me about Rome");
    }
}
