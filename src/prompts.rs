use crate::db::{BufferedMessage, UserGroupSummary};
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

pub const DIRECTIVE_INLINE_ASK: &str =
    "You were invoked via Telegram Inline Mode in an external chat. Give a sharp, self-contained, punchy answer (under ~1800 characters) that reads great as a standalone shared message.";

pub const DIRECTIVE_INLINE_DEBATE: &str =
    "You were invoked via Telegram Inline Mode to run a concise dialectical breakdown (under ~1800 characters): Thesis, Antithesis, and Synthesis in clean bullet points.";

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextPermissionRequest {
    pub requested_count: i64,
    pub reason: String,
    pub target_chat_id: Option<i64>,
}

/// Builds an addendum instructing the LLM how to request user permission for more group messages.
pub fn group_context_permission_directive(provided: usize, available: i64) -> String {
    let min_req = (provided as i64 + 15).min(available).max(10);
    format!(
        "\n\nCONTEXT PERMISSION OPTION:\n\
         You currently see {provided} of {available} recent buffered messages from this group.\n\
         If answering accurately requires reading more messages from this group (for example, the user references an earlier argument, person, or topic not visible here), give a brief interim reply and append this exact marker on its own final line:\n\
         [[NEED_CONTEXT: <count> | <brief reason>]]\n\
         where <count> is an integer between {min_req} and {available}. Only emit this marker if additional group messages are genuinely needed."
    )
}

/// Builds an addendum for private DMs listing ONLY group titles (zero message text)
/// so the LLM can ask explicit permission before accessing any group buffer.
pub fn dm_cross_group_permission_directive(groups: &[UserGroupSummary]) -> String {
    if groups.is_empty() {
        return String::new();
    }
    let list = groups
        .iter()
        .map(|g| {
            format!(
                "- \"{}\" (id: {}, {} buffered msgs)",
                g.title, g.telegram_chat_id, g.buffered_count
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "\n\nGROUP CONTEXT PERMISSION OPTION:\n\
         The user participates in these Telegram groups (you have ONLY their titles, NOT their messages):\n\
         {list}\n\
         If answering the user's question genuinely requires reading recent messages from one of these groups, briefly explain why and append this exact marker on its own final line:\n\
         [[NEED_CONTEXT: <count> | <brief reason> | <group_id>]]\n\
         where <group_id> is one of the exact numeric ids above and <count> is between 15 and 100. Never fabricate group contents, and only emit this marker when a group's messages are clearly relevant."
    )
}

/// Extracts and strips an optional `[[NEED_CONTEXT: count | reason | optional_chat_id]]` marker
/// from an LLM response.
pub fn extract_context_request(raw: &str) -> (String, Option<ContextPermissionRequest>) {
    static CTX_RE: OnceLock<Regex> = OnceLock::new();
    let re = CTX_RE.get_or_init(|| {
        Regex::new(r"(?i)\[\[\s*NEED_CONTEXT\s*:\s*(\d+)\s*\|\s*([^|\]]+?)(?:\s*\|\s*(-?\d+))?\s*\]\]")
            .unwrap()
    });

    let Some(caps) = re.captures(raw) else {
        return (raw.trim().to_string(), None);
    };

    let requested_count = caps
        .get(1)
        .and_then(|m| m.as_str().parse::<i64>().ok())
        .unwrap_or(40)
        .clamp(10, 500);
    let reason = caps
        .get(2)
        .map(|m| m.as_str().trim().chars().take(160).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Additional group context may clarify the question.".to_string());
    let target_chat_id = caps
        .get(3)
        .and_then(|m| m.as_str().trim().parse::<i64>().ok());

    let cleaned = re.replace_all(raw, "").trim().to_string();
    (
        cleaned,
        Some(ContextPermissionRequest {
            requested_count,
            reason,
            target_chat_id,
        }),
    )
}

/// Strips any completed or in-progress `[[NEED_CONTEXT...` suffix during live token streaming
/// so internal markers never flicker on screen while tokens arrive.
pub fn strip_partial_context_marker(raw: &str) -> &str {
    if let Some(idx) = raw.find("[[") {
        let tail = &raw[idx..];
        let upper = tail.to_ascii_uppercase();
        if upper.starts_with("[[NEED_CONTEXT")
            || "[[NEED_CONTEXT".starts_with(&upper)
            || upper.starts_with("[[ NEED_CONTEXT")
        {
            return raw[..idx].trim_end();
        }
    }
    raw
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

    #[test]
    fn extracts_and_strips_context_permission_markers() {
        let raw = "I'd need to see the earlier messages to answer accurately.\n\n[[NEED_CONTEXT: 45 | Check the earlier debate on Postgres vs SQLite]]";
        let (clean, req) = extract_context_request(raw);
        assert_eq!(clean, "I'd need to see the earlier messages to answer accurately.");
        let req = req.unwrap();
        assert_eq!(req.requested_count, 45);
        assert_eq!(req.reason, "Check the earlier debate on Postgres vs SQLite");
        assert_eq!(req.target_chat_id, None);

        let dm_raw = "That sounds like it was discussed in Roman Senate.\n[[NEED_CONTEXT: 30 | Check Friday dinner plans | -100123456]]";
        let (clean2, req2) = extract_context_request(dm_raw);
        assert_eq!(clean2, "That sounds like it was discussed in Roman Senate.");
        let req2 = req2.unwrap();
        assert_eq!(req2.requested_count, 30);
        assert_eq!(req2.target_chat_id, Some(-100123456));

        assert_eq!(
            strip_partial_context_marker("Hello world\n[[NEED_CON"),
            "Hello world"
        );
        assert_eq!(
            strip_partial_context_marker("Regular [brackets] stay"),
            "Regular [brackets] stay"
        );
    }
}
