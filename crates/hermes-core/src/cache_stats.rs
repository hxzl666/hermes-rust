//! Process-wide prompt-cache statistics.
//!
//! Every LLM response that carries usage is recorded here (prompt tokens,
//! cache-read tokens, cache-write tokens), regardless of provider dialect:
//! OpenAI `prompt_tokens_details.cached_tokens`, DeepSeek
//! `prompt_cache_hit_tokens`, Anthropic `cache_read_input_tokens` and
//! friends are all normalised into `UsageStats` upstream. The gateway
//! renders the aggregate in `/usage` and `/cache`; the agent logs one line
//! per request.

use std::sync::Mutex;

static STATS: Mutex<CacheStats> = Mutex::new(CacheStats {
    requests: 0,
    prompt_tokens: 0,
    cache_read_tokens: 0,
    cache_write_tokens: 0,
    last_prompt_tokens: 0,
    last_cache_read_tokens: 0,
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheStats {
    pub requests: u64,
    pub prompt_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub last_prompt_tokens: u64,
    pub last_cache_read_tokens: u64,
}

impl CacheStats {
    /// Aggregate hit rate in percent (cache reads / prompt tokens).
    pub fn hit_rate_percent(&self) -> f64 {
        if self.prompt_tokens == 0 {
            0.0
        } else {
            self.cache_read_tokens as f64 * 100.0 / self.prompt_tokens as f64
        }
    }

    pub fn last_hit_rate_percent(&self) -> f64 {
        if self.last_prompt_tokens == 0 {
            0.0
        } else {
            self.last_cache_read_tokens as f64 * 100.0 / self.last_prompt_tokens as f64
        }
    }
}

/// Record one request's usage; returns the aggregate after recording.
pub fn record(prompt_tokens: u64, cache_read_tokens: u64, cache_write_tokens: u64) -> CacheStats {
    let cache_read_tokens = cache_read_tokens.min(prompt_tokens);
    let mut s = STATS.lock().unwrap_or_else(|e| e.into_inner());
    s.requests += 1;
    s.prompt_tokens = s.prompt_tokens.saturating_add(prompt_tokens);
    s.cache_read_tokens = s.cache_read_tokens.saturating_add(cache_read_tokens);
    s.cache_write_tokens = s.cache_write_tokens.saturating_add(cache_write_tokens);
    s.last_prompt_tokens = prompt_tokens;
    s.last_cache_read_tokens = cache_read_tokens;
    *s
}

pub fn snapshot() -> CacheStats {
    *STATS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Chinese lines for `/usage` / `/cache` replies.
pub fn render_lines() -> Vec<String> {
    let s = snapshot();
    if s.requests == 0 {
        return vec!["🧊 提示词缓存：本进程尚无请求记录".to_string()];
    }
    vec![
        format!("🧊 提示词缓存（本进程累计 {} 次请求）", s.requests),
        format!(
            "- 命中率：{:.1}%（缓存读 {} / 提示词 {} tokens）",
            s.hit_rate_percent(),
            s.cache_read_tokens,
            s.prompt_tokens
        ),
        format!(
            "- 最近一次：{:.1}%（{} / {} tokens），缓存写累计 {} tokens",
            s.last_hit_rate_percent(),
            s.last_cache_read_tokens,
            s.last_prompt_tokens,
            s.cache_write_tokens
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_rate_math_and_clamp() {
        let s = CacheStats {
            requests: 2,
            prompt_tokens: 1000,
            cache_read_tokens: 900,
            cache_write_tokens: 10,
            last_prompt_tokens: 500,
            last_cache_read_tokens: 450,
        };
        assert!((s.hit_rate_percent() - 90.0).abs() < 1e-9);
        assert!((s.last_hit_rate_percent() - 90.0).abs() < 1e-9);
        let empty = CacheStats {
            requests: 0,
            prompt_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            last_prompt_tokens: 0,
            last_cache_read_tokens: 0,
        };
        assert_eq!(empty.hit_rate_percent(), 0.0);
    }
}
