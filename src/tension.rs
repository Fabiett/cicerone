use crate::db::{BufferedMessage, ChatRecord};
use chrono::{DateTime, Duration, Utc};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TensionSignal {
    pub score: u32,
    pub distinct_speakers: usize,
    pub recent_messages: usize,
}

/// Zero-token local heuristic for detecting heated group discussions.
/// Strictly returns `None` unless the chat has explicitly opted in via `/watch on`.
pub fn evaluate_tension(
    chat: &ChatRecord,
    recent_messages: &[BufferedMessage],
    now: DateTime<Utc>,
    cooldown_minutes: i64,
) -> Option<TensionSignal> {
    // Hard gate: strictly OFF unless explicitly activated with /watch on
    if chat.watch_enabled == 0 {
        return None;
    }

    // Check expiration
    if let Some(exp_str) = &chat.watch_expires_at {
        if let Ok(exp) = DateTime::parse_from_rfc3339(exp_str) {
            if now >= exp.with_timezone(&Utc) {
                return None;
            }
        }
    }

    // Check cooldown since last nudge
    if let Some(last_str) = &chat.last_watch_nudge_at {
        if let Ok(last) = DateTime::parse_from_rfc3339(last_str) {
            if now - last.with_timezone(&Utc) < Duration::minutes(cooldown_minutes) {
                return None;
            }
        }
    }

    // Filter to last 5 minutes
    let window_start = now - Duration::minutes(5);
    let burst: Vec<&BufferedMessage> = recent_messages
        .iter()
        .filter(|m| {
            DateTime::parse_from_rfc3339(&m.created_at)
                .map(|dt| dt.with_timezone(&Utc) >= window_start)
                .unwrap_or(false)
        })
        .collect();

    if burst.len() < 6 {
        return None;
    }

    let speakers: HashSet<i64> = burst.iter().map(|m| m.telegram_user_id).collect();
    if speakers.len() < 2 {
        return None;
    }

    let mut score: u32 = 0;

    // Velocity & back-and-forth switches
    let mut speaker_switches = 0u32;
    let mut reply_count = 0u32;
    for pair in burst.windows(2) {
        if pair[0].telegram_user_id != pair[1].telegram_user_id {
            speaker_switches += 1;
        }
    }
    if speaker_switches >= 4 {
        score += 2;
    }

    const CONFLICT_CUES: &[&str] = &[
        "wrong",
        "nonsense",
        "ridiculous",
        "stupid",
        "never said",
        "you always",
        "you never",
        "disagree",
        "makes no sense",
        "bullshit",
        "absurd",
        "completely false",
        "sbagliato",
        "assurdo",
        "non ha senso",
        "non è vero",
        "mai detto",
        "ridicolo",
        "basta",
    ];

    let mut cue_hits = 0u32;
    let mut shouting_msgs = 0u32;
    let mut emphatic_punct = 0u32;

    for m in &burst {
        if m.reply_to_message_id.is_some() {
            reply_count += 1;
        }
        let lower = m.content.to_lowercase();
        if CONFLICT_CUES.iter().any(|cue| lower.contains(cue)) {
            cue_hits += 1;
        }

        if m.content.contains("?!") || m.content.contains("!?") || m.content.contains("!!") {
            emphatic_punct += 1;
        }

        let letters: Vec<char> = m.content.chars().filter(|c| c.is_alphabetic()).collect();
        if letters.len() >= 10 {
            let upper = letters.iter().filter(|c| c.is_uppercase()).count();
            if upper * 100 / letters.len() >= 65 {
                shouting_msgs += 1;
            }
        }
    }

    if reply_count >= 3 {
        score += 2;
    }
    score += (cue_hits * 2).min(6);
    score += shouting_msgs.min(3);
    score += emphatic_punct.min(3);
    if burst.len() >= 10 {
        score += 1;
    }

    if score >= 6 {
        Some(TensionSignal {
            score,
            distinct_speakers: speakers.len(),
            recent_messages: burst.len(),
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_chat(watch_enabled: i64) -> ChatRecord {
        ChatRecord {
            telegram_chat_id: -100,
            chat_type: "supergroup".into(),
            title: Some("Forum".into()),
            persona: "cicero".into(),
            custom_persona_prompt: None,
            tone: "balanced".into(),
            watch_enabled,
            watch_enabled_by: Some(1),
            watch_expires_at: None,
            last_watch_nudge_at: None,
            max_buffer_messages: 100,
            chat_active: 0,
            chat_started_by: None,
            context_mode: "auto".into(),
        }
    }

    fn msg(id: i64, user: i64, reply: Option<i64>, content: &str, now: DateTime<Utc>) -> BufferedMessage {
        BufferedMessage {
            id,
            telegram_chat_id: -100,
            telegram_message_id: id,
            telegram_user_id: user,
            author_display: format!("User{user}"),
            author_username: None,
            reply_to_message_id: reply,
            content: content.into(),
            created_at: now.to_rfc3339(),
        }
    }

    #[test]
    fn never_triggers_when_watch_is_disabled() {
        let now = Utc::now();
        let chat = sample_chat(0);
        let msgs = vec![
            msg(1, 1, None, "YOU ARE COMPLETELY WRONG!!", now),
            msg(2, 2, Some(1), "That makes no sense?!", now),
            msg(3, 1, Some(2), "This is absurd and ridiculous!!", now),
            msg(4, 2, Some(3), "You never listen!!", now),
            msg(5, 1, Some(4), "Nonsense!!", now),
            msg(6, 2, Some(5), "Completely false!!", now),
        ];
        assert!(evaluate_tension(&chat, &msgs, now, 15).is_none());
    }

    #[test]
    fn triggers_when_watch_enabled_on_heated_exchange_and_respects_cooldown() {
        let now = Utc::now();
        let mut chat = sample_chat(1);
        let msgs = vec![
            msg(1, 1, None, "That is completely wrong!!", now),
            msg(2, 2, Some(1), "No, your idea makes no sense?!", now),
            msg(3, 1, Some(2), "THAT IS ABSOLUTELY RIDICULOUS", now),
            msg(4, 2, Some(3), "You never read what I wrote!!", now),
            msg(5, 1, Some(4), "That is nonsense and absurd", now),
            msg(6, 2, Some(5), "I strongly disagree!!", now),
        ];
        let sig = evaluate_tension(&chat, &msgs, now, 15);
        assert!(sig.is_some());

        // Immediately after a nudge, cooldown blocks re-triggering
        chat.last_watch_nudge_at = Some((now - Duration::minutes(2)).to_rfc3339());
        assert!(evaluate_tension(&chat, &msgs, now, 15).is_none());
    }

    #[test]
    fn ignores_calm_chatter_even_when_watch_enabled() {
        let now = Utc::now();
        let chat = sample_chat(1);
        let msgs = vec![
            msg(1, 1, None, "Good morning everyone", now),
            msg(2, 2, None, "Morning! Ready for coffee?", now),
            msg(3, 1, None, "Yes, heading out soon", now),
            msg(4, 2, None, "Cool see you at 9", now),
            msg(5, 1, None, "Sounds good", now),
            msg(6, 2, None, "Great", now),
        ];
        assert!(evaluate_tension(&chat, &msgs, now, 15).is_none());
    }
}
