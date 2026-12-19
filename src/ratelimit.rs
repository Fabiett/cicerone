use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

#[derive(Clone)]
pub struct RateLimiter {
    user_limit: u32,
    chat_limit: u32,
    window: Duration,
    user_hits: Arc<Mutex<HashMap<i64, VecDeque<Instant>>>>,
    chat_hits: Arc<Mutex<HashMap<i64, VecDeque<Instant>>>>,
}

impl RateLimiter {
    pub fn new(user_per_min: u32, chat_per_min: u32) -> Self {
        Self {
            user_limit: user_per_min.max(1),
            chat_limit: chat_per_min.max(1),
            window: Duration::from_secs(60),
            user_hits: Arc::new(Mutex::new(HashMap::new())),
            chat_hits: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Checks and records a request against both per-user and per-chat sliding windows.
    /// Returns `Err(retry_after_secs)` if rate-limited.
    pub async fn check_and_record(&self, user_id: i64, chat_id: i64) -> Result<(), u64> {
        let now = Instant::now();
        let mut users = self.user_hits.lock().await;
        let mut chats = self.chat_hits.lock().await;

        if let Some(wait) = check_bucket(users.entry(user_id).or_default(), self.user_limit, self.window, now) {
            return Err(wait);
        }
        if let Some(wait) = check_bucket(chats.entry(chat_id).or_default(), self.chat_limit, self.window, now) {
            return Err(wait);
        }

        users.entry(user_id).or_default().push_back(now);
        chats.entry(chat_id).or_default().push_back(now);
        Ok(())
    }
}

fn check_bucket(
    queue: &mut VecDeque<Instant>,
    limit: u32,
    window: Duration,
    now: Instant,
) -> Option<u64> {
    while let Some(&front) = queue.front() {
        if now.duration_since(front) >= window {
            queue.pop_front();
        } else {
            break;
        }
    }
    if queue.len() >= limit as usize {
        let oldest = *queue.front().unwrap();
        let wait = window
            .saturating_sub(now.duration_since(oldest))
            .as_secs()
            .max(1);
        Some(wait)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn enforces_user_and_chat_limits() {
        let rl = RateLimiter::new(2, 3);
        assert!(rl.check_and_record(1, -10).await.is_ok());
        assert!(rl.check_and_record(1, -10).await.is_ok());
        assert!(rl.check_and_record(1, -10).await.is_err());

        // Different user in same chat gets 3rd chat slot, then chat limit hits
        assert!(rl.check_and_record(2, -10).await.is_ok());
        assert!(rl.check_and_record(3, -10).await.is_err());
    }
}
