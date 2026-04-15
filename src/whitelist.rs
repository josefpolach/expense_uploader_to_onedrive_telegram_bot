use std::collections::HashSet;
use tracing::warn;

/// Holds the allowed user IDs, chat IDs, and thread/topic IDs.
///
/// Each set is optional — leave empty to skip that check:
///   - empty `user_ids`   → all users allowed
///   - empty `chat_ids`   → all chats/groups allowed
///   - empty `thread_ids` → all topics/threads allowed
///
/// A message must pass ALL active checks.
#[derive(Clone, Debug)]
pub struct Whitelist {
    user_ids: HashSet<i64>,
    chat_ids: HashSet<i64>,
    thread_ids: HashSet<i32>,
}

impl Whitelist {
    /// Build from env vars:
    ///   ALLOWED_USER_IDS=123456,789012
    ///   ALLOWED_CHAT_IDS=-1001234567890
    ///   ALLOWED_THREAD_IDS=167
    pub fn from_env() -> Self {
        let user_ids = parse_i64s("ALLOWED_USER_IDS");
        let chat_ids = parse_i64s("ALLOWED_CHAT_IDS");
        let thread_ids = parse_i32s("ALLOWED_THREAD_IDS");

        if user_ids.is_empty() {
            tracing::info!("ALLOWED_USER_IDS not set — all users allowed");
        } else {
            tracing::info!(count = user_ids.len(), "User whitelist loaded");
        }

        if chat_ids.is_empty() {
            tracing::info!("ALLOWED_CHAT_IDS not set — all chats allowed");
        } else {
            tracing::info!(count = chat_ids.len(), "Chat whitelist loaded");
        }

        if thread_ids.is_empty() {
            tracing::info!("ALLOWED_THREAD_IDS not set — all topics allowed");
        } else {
            tracing::info!(count = thread_ids.len(), "Thread/topic whitelist loaded");
        }

        Self { user_ids, chat_ids, thread_ids }
    }

    /// Returns true if the message is allowed through.
    /// Logs a WARN with full context when a message is rejected.
    pub fn is_allowed(
        &self,
        user_id: Option<i64>,
        chat_id: i64,
        thread_id: Option<i32>,
    ) -> bool {
        if !self.user_ids.is_empty() {
            match user_id {
                Some(uid) if self.user_ids.contains(&uid) => {}
                Some(uid) => {
                    warn!(
                        user_id = uid,
                        chat_id = chat_id,
                        "Message rejected: user not in whitelist"
                    );
                    return false;
                }
                None => {
                    warn!(
                        chat_id = chat_id,
                        "Message rejected: no user ID on message (anonymous?)"
                    );
                    return false;
                }
            }
        }

        if !self.chat_ids.is_empty() && !self.chat_ids.contains(&chat_id) {
            warn!(
                user_id = ?user_id,
                chat_id = chat_id,
                "Message rejected: chat not in whitelist"
            );
            return false;
        }

        if !self.thread_ids.is_empty() {
            match thread_id {
                Some(tid) if self.thread_ids.contains(&tid) => {}
                Some(tid) => {
                    warn!(
                        user_id = ?user_id,
                        chat_id = chat_id,
                        thread_id = tid,
                        "Message rejected: topic/thread not in whitelist"
                    );
                    return false;
                }
                None => {
                    // Message is not in any topic (e.g. General or non-forum group)
                    warn!(
                        user_id = ?user_id,
                        chat_id = chat_id,
                        "Message rejected: not posted in a whitelisted topic"
                    );
                    return false;
                }
            }
        }

        true
    }
}

fn parse_i64s(env_var: &str) -> HashSet<i64> {
    std::env::var(env_var)
        .unwrap_or_default()
        .split(',')
        .filter_map(|s| {
            let s = s.trim();
            if s.is_empty() {
                return None;
            }
            match s.parse::<i64>() {
                Ok(id) => Some(id),
                Err(_) => {
                    warn!(value = s, var = env_var, "Could not parse ID, skipping");
                    None
                }
            }
        })
        .collect()
}

fn parse_i32s(env_var: &str) -> HashSet<i32> {
    std::env::var(env_var)
        .unwrap_or_default()
        .split(',')
        .filter_map(|s| {
            let s = s.trim();
            if s.is_empty() {
                return None;
            }
            match s.parse::<i32>() {
                Ok(id) => Some(id),
                Err(_) => {
                    warn!(value = s, var = env_var, "Could not parse ID, skipping");
                    None
                }
            }
        })
        .collect()
}
