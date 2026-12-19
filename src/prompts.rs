use crate::db::BufferedMessage;
use anyhow::{anyhow, Result};
use chrono::DateTime;
use regex::Regex;
use serde::Deserialize;
use std::sync::OnceLock;

/// Formats buffered group messages into an attributed chronological transcript.
pub fn format_transcript(messages: &[BufferedMessage]) -> String {
    if messages.is_empty() {
        return "(No recent group messages buffered.)".to_string();
    }

    let mut lines = Vec::with_capacity(messages.len());
    for m in messages {
        let hhmm = DateTime::parse_from_rfc3339(&m.created_at)
            .map(|dt| dt.format("%H:%M").to_string())
            .unwrap_or_else(|_| "??:??".to_string());

        let author = match &m.author_username {
            Some(u) if !u.is_empty() => format!("{} (@{})", m.author_display, u),
            _ => m.author_display.clone(),
        };

        let reply_tag = match m.reply_to_message_id {
            Some(rid) => format!(" -> reply to #{rid}"),
            None => String::new(),
        };

        let content: String = m.content.trim().chars().take(600).collect();
        lines.push(format!(
            "[{hhmm}] {author} [#{}{reply_tag}]: {content}",
            m.telegram_message_id
        ));
    }

    lines.join("\n")
}

pub const DIRECTIVE_ASK_GROUP: &str =
    "Answer the user's single question directly, cleanly, and completely in one shot. Use the provided recent group transcript only if relevant to the question.";

pub const DIRECTIVE_ASK_DM: &str =
    "Answer the user's single question directly, cleanly, and completely in one shot.";

pub const DIRECTIVE_CHAT_CONTINUOUS: &str =
    "You are in an active, ongoing conversation with the user/group. Respond naturally with awareness of the recent conversational turns while staying concise and well-formatted for Telegram.";

pub const DIRECTIVE_MEDIATE: &str = "\
You are mediating a conflict or heated discussion in a Telegram group. Based on the transcript:
1. Map each active participant's core position fairly and accurately (naming them).
2. Identify shared goals, common ground, and where people may be talking past each other.
3. Propose a concrete, fair path forward or compromise.
Remain strictly impartial and respectful toward every member.";

pub const DIRECTIVE_VERDICT: &str = "\
The group has asked you to weigh in on an open dilemma or argument and issue a reasoned verdict.
1. Briefly summarize the competing positions attributed to their advocates.
2. Evaluate the strongest arguments and trade-offs on each side.
3. Deliver a clear, principled verdict (or conditional recommendation if it depends on a single key criterion).";

pub const DIRECTIVE_RECAP: &str = "\
Summarize the recent group conversation so someone catching up gets the full picture quickly:
- Main topics discussed
- Who took which position (attributed clearly)
- Decisions reached (if any)
- Open questions or unresolved dilemmas";

pub const DIRECTIVE_DEBATE: &str = "\
Perform a structured dialectical analysis of the topic (drawing from the group discussion if available):
- Thesis (strongest case FOR)
- Antithesis (strongest case AGAINST / Devil's Advocate)
- Synthesis (higher-order integration or practical decision framework)";

pub const DIRECTIVE_STEELMAN: &str = "\
Restate the target participant's or target message's argument in its absolute strongest, clearest, and most charitable form — removing any heat or ambiguity so the rest of the group engages with the best version of their point. Do not mock or caricature it.";

pub const DIRECTIVE_FALLACY: &str = "\
Inspect the recent exchange (or highlighted message) for logical fallacies (e.g., strawman, ad hominem, false dilemma, moving goalposts, slippery slope, appeal to authority, whataboutism).
- Quote or reference the exact claim and speaker fairly.
- Explain the reasoning flaw clearly with lighthearted classical wit (never mean-spirited or preachy).
- Suggest how the point could be argued more rigorously.
If no real fallacies appear, say so honestly!";

pub const DIRECTIVE_POLL: &str = "\
Distill the open dilemma or competing choices from the group transcript (or topic) into a clear Telegram poll.
You MUST output ONLY valid JSON matching this exact schema (no markdown fences, no commentary):
{
  \"question\": \"Clear concise poll question (max 250 chars)\",
  \"options\": [\"Option 1 (max 90 chars)\", \"Option 2\", \"Option 3\"],
  \"allows_multiple\": false
}
Provide between 2 and 6 distinct, balanced options reflecting what the group is deciding between.";

#[derive(Debug, Clone, Deserialize)]
pub struct PollSpec {
    pub question: String,
    pub options: Vec<String>,
    #[serde(default)]
    pub allows_multiple: bool,
}

impl PollSpec {
    pub fn parse_from_llm(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        // Strip optional ```json ... ``` wrappers if a provider ignored json_mode
        let cleaned = if trimmed.starts_with("```") {
            let without_start = trimmed
                .trim_start_matches("```json")
                .trim_start_matches("```JSON")
                .trim_start_matches("```")
                .trim();
            without_start.trim_end_matches("```").trim()
        } else {
            trimmed
        };

        // Fallback: extract first {...} block
        let json_slice = match (cleaned.find('{'), cleaned.rfind('}')) {
            (Some(s), Some(e)) if s < e => &cleaned[s..=e],
            _ => cleaned,
        };

        let mut spec: PollSpec = serde_json::from_str(json_slice)
            .map_err(|e| anyhow!("Model did not return valid poll JSON: {e}"))?;

        spec.question = spec.question.trim().chars().take(280).collect();
        if spec.question.is_empty() {
            return Err(anyhow!("Poll question was empty"));
        }

        spec.options = spec
            .options
            .into_iter()
            .map(|o| o.trim().chars().take(95).collect::<String>())
            .filter(|o| !o.is_empty())
            .take(10)
            .collect();

        if spec.options.len() < 2 {
            return Err(anyhow!("Poll must have at least 2 non-empty options"));
        }

        Ok(spec)
    }
}

/// Detects likely accidentally pasted API keys in group chats so we never buffer them and warn the user.
pub fn looks_like_leaked_api_key(text: &str) -> bool {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    let regexes = PATTERNS.get_or_init(|| {
        vec![
            Regex::new(r"\bAIza[0-9A-Za-z_-]{30,}\b").unwrap(),
            Regex::new(r"\bsk-ant-[0-9A-Za-z_-]{20,}\b").unwrap(),
            Regex::new(r"\bsk-or-v1-[0-9A-Za-z]{20,}\b").unwrap(),
            Regex::new(r"\bsk-(?:proj-)?[0-9A-Za-z_-]{20,}\b").unwrap(),
            Regex::new(r"\bgsk_[0-9A-Za-z]{20,}\b").unwrap(),
        ]
    });
    regexes.iter().any(|re| re.is_match(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_poll_spec_even_with_markdown_fences() {
        let raw = "```json\n{\"question\":\"Where should we eat?\",\"options\":[\"Pizza\",\"Sushi\",\"Tacos\"],\"allows_multiple\":false}\n```";
        let spec = PollSpec::parse_from_llm(raw).unwrap();
        assert_eq!(spec.question, "Where should we eat?");
        assert_eq!(spec.options.len(), 3);
        assert!(!spec.allows_multiple);
    }

    #[test]
    fn detects_leaked_keys_without_false_positives() {
        let fake_gemini = concat!("here is my key ", "AIza", "SyB1234567890abcdefGHIJKLMNOPQRS");
        let fake_openai = concat!("/setkey openai ", "sk-", "proj-abcdefghijklmnopqrstuvwxyz1234");
        assert!(looks_like_leaked_api_key(fake_gemini));
        assert!(looks_like_leaked_api_key(fake_openai));
        assert!(!looks_like_leaked_api_key(
            "Let's discuss Plato's Republic tonight at 8pm!"
        ));
    }
}
