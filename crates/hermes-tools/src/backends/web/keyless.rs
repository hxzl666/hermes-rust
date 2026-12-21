//! Keyless web search and extraction via anonymous public free-tier endpoints
//! (Exa MCP, Parallel MCP, Firecrawl cloud, Keenable public).
//!
//! Aligned with official Hermes (`plugins/web/keyless_mcp.py` and
//! `plugins/web/firecrawl/provider.py`):
//! - Strictly last resort: never pre-empts a configured API key or explicit non-ring backend.
//! - Round-robin ring order per unpinned request: `exa -> parallel -> firecrawl -> keenable`
//!   (Tavily is NOT in the keyless ring).
//! - Search fails over to the next vendor on rate-limit markers or structured vendor refusals
//!   (HTTP 401/402/403/5xx); other errors (e.g. HTTP 400 malformed query) stop immediately.
//! - Extract fails over only when EVERY URL in the batch fails with a rate-limit-shaped
//!   vendor error (origin HTTP errors like `HTTP 429 from origin` are page answers, not throttling).
//! - Privacy: no user identifiers are sent; Parallel receives only a random per-process
//!   `session_id` (never persisted).

use async_trait::async_trait;
use hermes_core::ToolError;
use regex::Regex;
use reqwest::Client;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use uuid::Uuid;

use super::{
    ranked_search_results, search_result, source_quality_for_url, source_quality_summary,
    validate_url_does_not_exfiltrate_secret,
};
use crate::tools::web::{WebExtractBackend, WebSearchBackend};

pub(super) const EXA_MCP_URL: &str = "https://mcp.exa.ai/mcp";
pub(super) const PARALLEL_MCP_URL: &str = "https://search.parallel.ai/mcp";
pub(super) const FIRECRAWL_CLOUD_API_URL: &str = "https://api.firecrawl.dev";
pub(super) const KEENABLE_API_URL: &str = "https://api.keenable.ai";
const KEENABLE_TITLE: &str = "hermes-agent";
const MCP_USER_AGENT: &str = "hermes-agent";
const DEFAULT_TIMEOUT_SECS: u64 = 30;
const FIRECRAWL_TIMEOUT_SECS: u64 = 60;

pub(super) const KEYLESS_RING: [&str; 4] = ["exa", "parallel", "firecrawl", "keenable"];

const RATE_LIMIT_MARKERS: [&str; 6] = [
    "rate limit",
    "rate-limit",
    "ratelimit",
    "too many requests",
    "quota exceeded",
    "slow down",
];

fn process_session_id() -> &'static str {
    static SESSION_ID: OnceLock<String> = OnceLock::new();
    SESSION_ID.get_or_init(|| Uuid::new_v4().simple().to_string())
}

fn global_ring_cursor() -> Arc<AtomicUsize> {
    static CURSOR: OnceLock<Arc<AtomicUsize>> = OnceLock::new();
    Arc::clone(CURSOR.get_or_init(|| {
        let seed = u128::from_str_radix(process_session_id(), 16).unwrap_or(0);
        Arc::new(AtomicUsize::new((seed as usize) % KEYLESS_RING.len()))
    }))
}

fn rate_limit_429_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^\s*(?:keyless\s+\w+\s+(?:search|extract)\s+failed:\s*)?(?:http(?:\s+status)?|status(?:\s+code)?|client\s+error|error\s+code)\s*[:=']*\s*429\b",
        )
        .expect("rate limit 429 regex")
    })
}

fn vendor_refusal_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^\s*(?:keyless\s+\w+\s+(?:search|extract)\s+failed:\s*)?(?:http(?:\s+status)?|status(?:\s+code)?|client\s+error|error\s+code)\s*[:=']*\s*(?:40[123]|5\d\d)\b",
        )
        .expect("vendor refusal regex")
    })
}

fn network_error_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^\s*(?:keyless\s+\w+\s+(?:search|extract)\s+failed:\s*)?(?:request\s+failed:|error\s+sending\s+request|operation\s+timed\s+out|timed\s+out\b)",
        )
        .expect("network error regex")
    })
}

fn origin_http_error_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^HTTP \d{3} from origin(?::|$)").expect("origin error regex"))
}

fn exa_crawl_status_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\bCRAWL_(?:HTTP_(\d{3})|(NOT_FOUND))\s*$").expect("exa crawl status regex")
    })
}

fn keenable_origin_msg_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)the (?:target server|page does not exist)\b")
            .expect("keenable origin msg regex")
    })
}

pub(super) fn is_rate_limitish(message: &str) -> bool {
    if rate_limit_429_re().is_match(message) {
        return true;
    }
    let lower = message.to_ascii_lowercase();
    RATE_LIMIT_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

pub(super) fn is_search_failover_eligible(message: &str) -> bool {
    is_rate_limitish(message)
        || vendor_refusal_re().is_match(message)
        || network_error_re().is_match(message)
}

pub(super) fn is_extract_failover_eligible(message: &str) -> bool {
    is_rate_limitish(message)
        || vendor_refusal_re().is_match(message)
        || network_error_re().is_match(message)
}

pub(super) fn is_origin_http_error(error: &str) -> bool {
    origin_http_error_re().is_match(error)
}

fn format_origin_http_error(status: u16, reason: Option<&str>) -> Option<String> {
    if status < 400 {
        return None;
    }
    let detail = reason.unwrap_or("").trim();
    if detail.is_empty() {
        Some(format!("HTTP {status} from origin"))
    } else {
        Some(format!("HTTP {status} from origin: {detail}"))
    }
}

fn exa_crawl_origin_error(message: &str) -> Option<String> {
    let caps = exa_crawl_status_re().captures(message)?;
    if let Some(code) = caps.get(1).and_then(|m| m.as_str().parse::<u16>().ok()) {
        return format_origin_http_error(code, None);
    }
    if caps.get(2).is_some() {
        return format_origin_http_error(404, None);
    }
    None
}

fn keenable_origin_error(status: u16, body: &str) -> Option<String> {
    if status < 400 {
        return None;
    }
    if keenable_origin_msg_re().is_match(body) {
        let snippet: String = body.trim().chars().take(200).collect();
        return format_origin_http_error(status, Some(&snippet));
    }
    None
}

fn vendor_hint(vendor: &str) -> (&'static str, &'static str, &'static str) {
    match vendor {
        "exa" => ("Exa", "EXA_API_KEY", "https://exa.ai"),
        "parallel" => ("Parallel", "PARALLEL_API_KEY", "https://parallel.ai"),
        "firecrawl" => ("Firecrawl", "FIRECRAWL_API_KEY", "https://firecrawl.dev"),
        "keenable" => ("Keenable", "KEENABLE_API_KEY", "https://keenable.ai"),
        _ => ("Web", "EXA_API_KEY", "https://exa.ai"),
    }
}

fn fail_msg(vendor: &str, kind: &str, detail: &str) -> String {
    let (label, env_key, site) = vendor_hint(vendor);
    format!(
        "Keyless {label} {kind} failed: {detail}. Set {env_key} ({site}) or configure another web backend for reliable service."
    )
}

#[derive(Debug, Clone)]
pub(super) struct KeylessEndpoints {
    pub exa_mcp_url: String,
    pub parallel_mcp_url: String,
    pub firecrawl_api_url: String,
    pub keenable_api_url: String,
    pub timeout_secs: u64,
    pub firecrawl_timeout_secs: u64,
}

impl Default for KeylessEndpoints {
    fn default() -> Self {
        Self {
            exa_mcp_url: EXA_MCP_URL.to_string(),
            parallel_mcp_url: PARALLEL_MCP_URL.to_string(),
            firecrawl_api_url: FIRECRAWL_CLOUD_API_URL.to_string(),
            keenable_api_url: KEENABLE_API_URL.to_string(),
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            firecrawl_timeout_secs: FIRECRAWL_TIMEOUT_SECS,
        }
    }
}

pub(super) struct KeylessWebBackend {
    client: Client,
    firecrawl_client: Client,
    endpoints: KeylessEndpoints,
    pinned_vendor: Option<&'static str>,
    cursor: Arc<AtomicUsize>,
    session_id: String,
}

impl KeylessWebBackend {
    pub(super) fn new() -> Self {
        Self::with_config(
            KeylessEndpoints::default(),
            None,
            global_ring_cursor(),
            process_session_id().to_string(),
        )
    }

    pub(super) fn pinned(vendor: &'static str) -> Self {
        Self::with_config(
            KeylessEndpoints::default(),
            Some(vendor),
            global_ring_cursor(),
            process_session_id().to_string(),
        )
    }

    #[cfg(test)]
    pub(super) fn pinned_vendor(&self) -> Option<&'static str> {
        self.pinned_vendor
    }

    pub(super) fn with_config(
        endpoints: KeylessEndpoints,
        pinned_vendor: Option<&'static str>,
        cursor: Arc<AtomicUsize>,
        session_id: String,
    ) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(endpoints.timeout_secs))
            .build()
            .unwrap_or_else(|_| Client::new());
        let firecrawl_client = Client::builder()
            .timeout(Duration::from_secs(endpoints.firecrawl_timeout_secs))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            client,
            firecrawl_client,
            endpoints,
            pinned_vendor,
            cursor,
            session_id,
        }
    }

    fn ring_order(&self) -> Vec<&'static str> {
        let start = if let Some(pinned) = self.pinned_vendor {
            KEYLESS_RING.iter().position(|&v| v == pinned).unwrap_or(0)
        } else {
            self.cursor.fetch_add(1, Ordering::Relaxed) % KEYLESS_RING.len()
        };
        let mut order = Vec::with_capacity(KEYLESS_RING.len());
        for i in 0..KEYLESS_RING.len() {
            order.push(KEYLESS_RING[(start + i) % KEYLESS_RING.len()]);
        }
        order
    }

    async fn mcp_call(
        &self,
        endpoint: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<String, String> {
        let payload = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": tool,
                "arguments": arguments,
            }
        });
        let resp = self
            .client
            .post(endpoint)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .header(reqwest::header::USER_AGENT, MCP_USER_AGENT)
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("request failed: {e}"))?;
        let status = resp.status();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("failed to read response: {e}"))?;
        let body = String::from_utf8_lossy(&bytes);
        if status.as_u16() >= 400 {
            let snippet: String = body.trim().chars().take(300).collect();
            return Err(format!("HTTP {}: {snippet}", status.as_u16()));
        }
        parse_mcp_body(&body)
    }

    async fn search_vendor(
        &self,
        vendor: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Value>, String> {
        let limit = limit.clamp(1, 20);
        match vendor {
            "exa" => {
                let text = self
                    .mcp_call(
                        &self.endpoints.exa_mcp_url,
                        "web_search_exa",
                        json!({"query": query, "numResults": limit}),
                    )
                    .await?;
                Ok(parse_exa_search_text(&text, limit))
            }
            "parallel" => {
                let text = self
                    .mcp_call(
                        &self.endpoints.parallel_mcp_url,
                        "web_search",
                        json!({
                            "objective": query,
                            "search_queries": [query],
                            "session_id": self.session_id,
                        }),
                    )
                    .await?;
                let parsed: Value = serde_json::from_str(&text)
                    .map_err(|e| format!("unexpected Parallel search payload: {e}"))?;
                Ok(parse_parallel_search_json(&parsed, limit))
            }
            "firecrawl" => {
                let url = format!(
                    "{}/v2/search",
                    self.endpoints.firecrawl_api_url.trim_end_matches('/')
                );
                let resp = self
                    .firecrawl_client
                    .post(&url)
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .json(&json!({"query": query, "limit": limit}))
                    .send()
                    .await
                    .map_err(|e| format!("request failed: {e}"))?;
                let status = resp.status();
                let bytes = resp
                    .bytes()
                    .await
                    .map_err(|e| format!("failed to read response: {e}"))?;
                let body = String::from_utf8_lossy(&bytes);
                if status.as_u16() >= 400 {
                    let snippet: String = body.trim().chars().take(300).collect();
                    return Err(format!("HTTP {}: {snippet}", status.as_u16()));
                }
                let parsed: Value = serde_json::from_str(&body)
                    .map_err(|e| format!("unexpected Firecrawl search payload: {e}"))?;
                Ok(parse_firecrawl_search_json(&parsed, limit))
            }
            "keenable" => {
                let url = format!(
                    "{}/v1/search/public",
                    self.endpoints.keenable_api_url.trim_end_matches('/')
                );
                let resp = self
                    .client
                    .post(&url)
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .header("X-Keenable-Title", KEENABLE_TITLE)
                    .json(&json!({"query": query, "max_results": limit}))
                    .send()
                    .await
                    .map_err(|e| format!("request failed: {e}"))?;
                let status = resp.status();
                let bytes = resp
                    .bytes()
                    .await
                    .map_err(|e| format!("failed to read response: {e}"))?;
                let body = String::from_utf8_lossy(&bytes);
                if status.as_u16() >= 400 {
                    let snippet: String = body.trim().chars().take(300).collect();
                    return Err(format!("HTTP {}: {snippet}", status.as_u16()));
                }
                let parsed: Value = serde_json::from_str(&body)
                    .map_err(|e| format!("unexpected Keenable search payload: {e}"))?;
                Ok(parse_keenable_search_json(&parsed, limit))
            }
            other => Err(format!("unknown keyless vendor: {other}")),
        }
    }

    async fn extract_vendor(&self, vendor: &str, urls: &[&str]) -> Vec<Value> {
        match vendor {
            "exa" => {
                let mut docs = Vec::with_capacity(urls.len());
                for &url in urls {
                    match self
                        .mcp_call(
                            &self.endpoints.exa_mcp_url,
                            "web_fetch_exa",
                            json!({"urls": [url]}),
                        )
                        .await
                    {
                        Ok(text) => {
                            let title = extract_exa_title(&text);
                            docs.push(extract_doc(url, url, &title, &text));
                        }
                        Err(err) => {
                            let msg = exa_crawl_origin_error(&err)
                                .unwrap_or_else(|| fail_msg("exa", "extract", &err));
                            docs.push(extract_error_doc(url, &msg));
                        }
                    }
                }
                docs
            }
            "parallel" => {
                let url_list: Vec<&str> = urls.to_vec();
                match self
                    .mcp_call(
                        &self.endpoints.parallel_mcp_url,
                        "web_fetch",
                        json!({
                            "urls": url_list,
                            "objective": "Full page content",
                            "session_id": self.session_id,
                        }),
                    )
                    .await
                {
                    Ok(text) => match serde_json::from_str::<Value>(&text) {
                        Ok(data) => parse_parallel_extract_json(&data, urls),
                        Err(err) => {
                            let msg = fail_msg(
                                "parallel",
                                "extract",
                                &format!("unexpected payload: {err}"),
                            );
                            urls.iter().map(|u| extract_error_doc(u, &msg)).collect()
                        }
                    },
                    Err(err) => {
                        let msg = fail_msg("parallel", "extract", &err);
                        urls.iter().map(|u| extract_error_doc(u, &msg)).collect()
                    }
                }
            }
            "firecrawl" => {
                let endpoint = format!(
                    "{}/v2/scrape",
                    self.endpoints.firecrawl_api_url.trim_end_matches('/')
                );
                let mut docs = Vec::with_capacity(urls.len());
                for &url in urls {
                    let resp = self
                        .firecrawl_client
                        .post(&endpoint)
                        .header(reqwest::header::CONTENT_TYPE, "application/json")
                        .json(&json!({"url": url, "formats": ["markdown"]}))
                        .send()
                        .await;
                    match resp {
                        Ok(r) => {
                            let status = r.status();
                            let bytes = match r.bytes().await {
                                Ok(b) => b,
                                Err(e) => {
                                    docs.push(extract_error_doc(
                                        url,
                                        &fail_msg("firecrawl", "extract", &e.to_string()),
                                    ));
                                    continue;
                                }
                            };
                            let body = String::from_utf8_lossy(&bytes);
                            if status.as_u16() >= 400 {
                                let snippet: String = body.trim().chars().take(300).collect();
                                let err = format!("HTTP {}: {snippet}", status.as_u16());
                                docs.push(extract_error_doc(
                                    url,
                                    &fail_msg("firecrawl", "extract", &err),
                                ));
                                continue;
                            }
                            match serde_json::from_str::<Value>(&body) {
                                Ok(data) => docs.push(parse_firecrawl_extract_json(&data, url)),
                                Err(e) => docs.push(extract_error_doc(
                                    url,
                                    &fail_msg("firecrawl", "extract", &e.to_string()),
                                )),
                            }
                        }
                        Err(e) => {
                            docs.push(extract_error_doc(
                                url,
                                &fail_msg("firecrawl", "extract", &e.to_string()),
                            ));
                        }
                    }
                }
                docs
            }
            "keenable" => {
                let endpoint = format!(
                    "{}/v1/fetch/public",
                    self.endpoints.keenable_api_url.trim_end_matches('/')
                );
                let mut docs = Vec::with_capacity(urls.len());
                for &url in urls {
                    let resp = self
                        .client
                        .get(&endpoint)
                        .header("X-Keenable-Title", KEENABLE_TITLE)
                        .query(&[("url", url)])
                        .send()
                        .await;
                    match resp {
                        Ok(r) => {
                            let status = r.status();
                            let bytes = match r.bytes().await {
                                Ok(b) => b,
                                Err(e) => {
                                    docs.push(extract_error_doc(
                                        url,
                                        &fail_msg("keenable", "extract", &e.to_string()),
                                    ));
                                    continue;
                                }
                            };
                            let body = String::from_utf8_lossy(&bytes);
                            if status.as_u16() >= 400 {
                                if let Some(origin_err) =
                                    keenable_origin_error(status.as_u16(), &body)
                                {
                                    docs.push(extract_error_doc(url, &origin_err));
                                } else {
                                    let snippet: String = body.trim().chars().take(300).collect();
                                    let err = format!("HTTP {}: {snippet}", status.as_u16());
                                    docs.push(extract_error_doc(
                                        url,
                                        &fail_msg("keenable", "extract", &err),
                                    ));
                                }
                                continue;
                            }
                            match serde_json::from_str::<Value>(&body) {
                                Ok(data) => {
                                    let final_url = data
                                        .get("url")
                                        .and_then(Value::as_str)
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or(url);
                                    let title =
                                        data.get("title").and_then(Value::as_str).unwrap_or("");
                                    let content =
                                        data.get("content").and_then(Value::as_str).unwrap_or("");
                                    docs.push(extract_doc(final_url, url, title, content));
                                }
                                Err(e) => docs.push(extract_error_doc(
                                    url,
                                    &fail_msg("keenable", "extract", &e.to_string()),
                                )),
                            }
                        }
                        Err(e) => {
                            docs.push(extract_error_doc(
                                url,
                                &fail_msg("keenable", "extract", &e.to_string()),
                            ));
                        }
                    }
                }
                docs
            }
            other => urls
                .iter()
                .map(|u| extract_error_doc(u, &format!("unknown keyless vendor: {other}")))
                .collect(),
        }
    }

    pub(super) async fn extract_urls(&self, urls: &[&str]) -> (&'static str, Vec<Value>) {
        let order = self.ring_order();
        let mut last_vendor = order[0];
        let mut last_docs = Vec::new();
        for (i, &vendor) in order.iter().enumerate() {
            let docs = self.extract_vendor(vendor, urls).await;
            let all_failover_eligible = !docs.is_empty()
                && docs.iter().all(|doc| {
                    doc.get("error")
                        .and_then(Value::as_str)
                        .map(|err| {
                            !err.is_empty()
                                && !is_origin_http_error(err)
                                && is_extract_failover_eligible(err)
                        })
                        .unwrap_or(false)
                });
            last_vendor = vendor;
            last_docs = docs;
            if !all_failover_eligible {
                return (vendor, last_docs);
            }
            if i + 1 < order.len() {
                tracing::info!(
                    vendor,
                    next = order[i + 1],
                    "keyless web extract throttled; failing over to next vendor"
                );
            }
        }
        (last_vendor, last_docs)
    }
}

#[async_trait]
impl WebSearchBackend for KeylessWebBackend {
    async fn search(
        &self,
        query: &str,
        num_results: usize,
        _category: Option<&str>,
    ) -> Result<String, ToolError> {
        let limit = num_results.clamp(1, 20);
        let order = self.ring_order();
        let mut last_err = String::new();
        for (i, &vendor) in order.iter().enumerate() {
            match self.search_vendor(vendor, query, limit).await {
                Ok(rows) => {
                    let ranked: Vec<Value> = ranked_search_results(rows)
                        .into_iter()
                        .take(limit)
                        .collect();
                    let source_summary = source_quality_summary(&ranked);
                    return serde_json::to_string_pretty(&json!({
                        "provider": vendor,
                        "served_by": vendor,
                        "keyless": true,
                        "source_quality_summary": source_summary,
                        "results": ranked,
                    }))
                    .map_err(|e| {
                        ToolError::ExecutionFailed(format!("Failed to serialize results: {e}"))
                    });
                }
                Err(raw_err) => {
                    let formatted = fail_msg(vendor, "search", &raw_err);
                    if !is_search_failover_eligible(&raw_err)
                        && !is_search_failover_eligible(&formatted)
                    {
                        return Err(ToolError::ExecutionFailed(formatted));
                    }
                    last_err = formatted;
                    if i + 1 < order.len() {
                        tracing::info!(
                            vendor,
                            next = order[i + 1],
                            "keyless web search unavailable; failing over to next vendor"
                        );
                    }
                }
            }
        }
        Err(ToolError::ExecutionFailed(format!(
            "{last_err} (all keyless vendors unavailable: {})",
            order.join(", ")
        )))
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}

#[async_trait]
impl WebExtractBackend for KeylessWebBackend {
    async fn extract(&self, url: &str, _include_links: bool) -> Result<String, ToolError> {
        validate_url_does_not_exfiltrate_secret(url)?;
        let (vendor, documents) = self.extract_urls(&[url]).await;
        let first_content = documents
            .first()
            .and_then(|d| d.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let source_summary = source_quality_summary(&documents);
        serde_json::to_string_pretty(&json!({
            "url": url,
            "content": first_content,
            "results": documents,
            "provider": vendor,
            "served_by": vendor,
            "keyless": true,
            "source_quality_summary": source_summary,
        }))
        .map_err(|e| ToolError::ExecutionFailed(format!("Failed to serialize result: {e}")))
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}

// ---------------------------------------------------------------------------
// MCP & vendor payload parsers
// ---------------------------------------------------------------------------

pub(super) fn parse_mcp_body(body: &str) -> Result<String, String> {
    fn from_payload(payload: &str) -> Result<Option<String>, String> {
        let payload = payload.trim();
        if !payload.starts_with('{') {
            return Ok(None);
        }
        let data: Value = match serde_json::from_str(payload) {
            Ok(v) => v,
            Err(_) => return Ok(None),
        };
        if let Some(err) = data.get("error").filter(|v| !v.is_null()) {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| err.to_string());
            return Err(msg);
        }
        let result = data.get("result").and_then(Value::as_object);
        let texts: Vec<String> = result
            .and_then(|r| r.get("content"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|c| c.get("text").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        if result
            .and_then(|r| r.get("isError"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let joined = texts
                .into_iter()
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            return Err(if joined.is_empty() {
                "MCP tool call failed".to_string()
            } else {
                joined
            });
        }
        let first = texts
            .into_iter()
            .find(|t| !t.is_empty())
            .unwrap_or_default();
        Ok(Some(first))
    }

    let stripped = body.trim();
    let mut candidates: Vec<&str> = Vec::new();
    if stripped.starts_with('{') {
        candidates.push(stripped);
    }
    // Split strictly on SSE line terminators (\r\n, \r, \n) so Unicode line
    // separators inside CJK text do not split a `data:` line in two.
    let mut rest = body;
    while !rest.is_empty() {
        let (line, next) = match rest.find(['\r', '\n']) {
            Some(pos) => {
                let line = &rest[..pos];
                let after = &rest[pos..];
                let advance = if after.starts_with("\r\n") { 2 } else { 1 };
                (line, &after[advance..])
            }
            None => (rest, ""),
        };
        if let Some(data_payload) = line.strip_prefix("data: ") {
            candidates.push(data_payload);
        }
        rest = next;
    }

    let mut envelope_seen = false;
    for candidate in candidates {
        match from_payload(candidate)? {
            Some(text) if !text.is_empty() => return Ok(text),
            Some(_) => envelope_seen = true,
            None => {}
        }
    }
    if envelope_seen {
        Err("MCP response contained no text content".to_string())
    } else {
        Err("Unrecognized MCP response shape".to_string())
    }
}

fn keyless_search_row(title: &str, url: &str, description: &str, position: usize) -> Value {
    let mut row = search_result(title, url, description, None, position);
    if let Some(obj) = row.as_object_mut() {
        obj.insert("content".to_string(), json!(description));
    }
    row
}

pub(super) fn parse_exa_search_text(text: &str, limit: usize) -> Vec<Value> {
    const EXA_LABELS: [&str; 5] = ["Title:", "URL:", "Highlights:", "Published:", "Author:"];
    let normalized = text.replace("\r\n", "\n");
    let mut results = Vec::new();
    for block in normalized.split("\n---\n") {
        let mut title = String::new();
        let mut url = String::new();
        let mut highlight_lines: Vec<&str> = Vec::new();
        let mut in_highlights = false;
        for raw_line in block.lines() {
            let stripped = raw_line.trim();
            if let Some(rest) = stripped.strip_prefix("Title:") {
                title = rest.trim().to_string();
            } else if let Some(rest) = stripped.strip_prefix("URL:") {
                url = rest.trim().to_string();
            } else if in_highlights
                && !stripped.is_empty()
                && !EXA_LABELS.iter().any(|l| stripped.starts_with(l))
            {
                highlight_lines.push(stripped);
            }
            if EXA_LABELS.iter().any(|l| stripped.starts_with(l)) {
                in_highlights = stripped.starts_with("Highlights:");
            }
        }
        if !url.is_empty() {
            let description = highlight_lines.join(" ");
            results.push(keyless_search_row(
                &title,
                &url,
                &description,
                results.len() + 1,
            ));
        }
        if limit > 0 && results.len() >= limit {
            break;
        }
    }
    results
}

fn extract_exa_title(text: &str) -> String {
    for raw_line in text.lines() {
        let stripped = raw_line.trim();
        if let Some(rest) = stripped.strip_prefix("# ") {
            return rest.trim().to_string();
        }
        if let Some(rest) = stripped.strip_prefix("Title:") {
            return rest.trim().to_string();
        }
    }
    String::new()
}

fn parse_parallel_search_json(data: &Value, limit: usize) -> Vec<Value> {
    let rows = data
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    rows.into_iter()
        .take(limit)
        .enumerate()
        .filter_map(|(i, row)| {
            let url = row.get("url").and_then(Value::as_str).unwrap_or("").trim();
            if url.is_empty() {
                return None;
            }
            let title = row.get("title").and_then(Value::as_str).unwrap_or("");
            let desc = row
                .get("excerpts")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            Some(keyless_search_row(title, url, &desc, i + 1))
        })
        .collect()
}

fn parse_parallel_extract_json(data: &Value, requested_urls: &[&str]) -> Vec<Value> {
    let mut docs = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for item in data
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let url = item.get("url").and_then(Value::as_str).unwrap_or("");
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let content = item
            .get("full_content")
            .or_else(|| item.get("content"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                item.get("excerpts").and_then(Value::as_array).map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n\n")
                })
            })
            .unwrap_or_default();
        seen.insert(url.to_string());
        docs.push(extract_doc(url, url, title, &content));
    }

    for item in data
        .get("errors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let url = item.get("url").and_then(Value::as_str).unwrap_or("");
        let status = item
            .get("http_status_code")
            .and_then(Value::as_u64)
            .and_then(|n| u16::try_from(n).ok());
        let reason = item
            .get("error_type")
            .or_else(|| item.get("content"))
            .or_else(|| item.get("message"))
            .and_then(Value::as_str);
        let err_msg = status
            .and_then(|code| format_origin_http_error(code, reason))
            .unwrap_or_else(|| reason.unwrap_or("extraction failed").to_string());
        seen.insert(url.to_string());
        docs.push(extract_error_doc(url, &err_msg));
    }

    for &url in requested_urls {
        if !seen.contains(url) {
            docs.push(extract_error_doc(url, "no content returned"));
        }
    }
    docs
}

fn parse_firecrawl_search_json(data: &Value, limit: usize) -> Vec<Value> {
    let rows = data
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| data.pointer("/data/web").and_then(Value::as_array))
        .or_else(|| data.pointer("/data/results").and_then(Value::as_array))
        .or_else(|| data.get("web").and_then(Value::as_array))
        .or_else(|| data.get("results").and_then(Value::as_array));

    rows.map(|items| {
        items
            .iter()
            .take(limit)
            .enumerate()
            .filter_map(|(i, row)| {
                let url = row.get("url").and_then(Value::as_str).unwrap_or("").trim();
                if url.is_empty() {
                    return None;
                }
                let title = row.get("title").and_then(Value::as_str).unwrap_or("");
                let desc = row
                    .get("description")
                    .or_else(|| row.get("snippet"))
                    .or_else(|| row.get("markdown"))
                    .or_else(|| row.get("content"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                Some(keyless_search_row(title, url, desc, i + 1))
            })
            .collect()
    })
    .unwrap_or_default()
}

fn parse_firecrawl_extract_json(data: &Value, requested_url: &str) -> Value {
    let payload = data.get("data").filter(|v| v.is_object()).unwrap_or(data);
    let metadata = payload.get("metadata").and_then(Value::as_object);
    if let Some(status) = metadata
        .and_then(|m| m.get("statusCode"))
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok())
    {
        if let Some(origin_err) = format_origin_http_error(status, None) {
            return extract_error_doc(requested_url, &origin_err);
        }
    }
    let final_url = metadata
        .and_then(|m| {
            m.get("url")
                .or_else(|| m.get("sourceURL"))
                .and_then(Value::as_str)
        })
        .filter(|s| !s.is_empty())
        .unwrap_or(requested_url);
    let title = metadata
        .and_then(|m| m.get("title").and_then(Value::as_str))
        .unwrap_or("");
    let content = payload
        .get("markdown")
        .or_else(|| payload.get("html"))
        .and_then(Value::as_str)
        .unwrap_or("");
    extract_doc(final_url, requested_url, title, content)
}

fn parse_keenable_search_json(data: &Value, limit: usize) -> Vec<Value> {
    let rows = data
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    rows.into_iter()
        .take(limit)
        .enumerate()
        .filter_map(|(i, row)| {
            let url = row.get("url").and_then(Value::as_str).unwrap_or("").trim();
            if url.is_empty() {
                return None;
            }
            let title = row.get("title").and_then(Value::as_str).unwrap_or("");
            let desc = row
                .get("snippet")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| row.get("description").and_then(Value::as_str))
                .unwrap_or("");
            Some(keyless_search_row(title, url, desc, i + 1))
        })
        .collect()
}

fn extract_doc(final_url: &str, source_url: &str, title: &str, content: &str) -> Value {
    let quality = source_quality_for_url(final_url);
    json!({
        "url": final_url,
        "title": title,
        "content": content,
        "raw_content": content,
        "source_quality": quality.label,
        "source_quality_score": quality.score,
        "source_quality_reason": quality.reason,
        "metadata": {
            "sourceURL": source_url,
            "title": title,
        }
    })
}

fn extract_error_doc(url: &str, error: &str) -> Value {
    let quality = source_quality_for_url(url);
    json!({
        "url": url,
        "title": "",
        "content": "",
        "error": error,
        "source_quality": quality.label,
        "source_quality_score": quality.score,
        "source_quality_reason": quality.reason,
        "metadata": {
            "sourceURL": url,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn make_backend(
        exa: &MockServer,
        parallel: &MockServer,
        firecrawl: &MockServer,
        keenable: &MockServer,
        pinned: Option<&'static str>,
        start_cursor: usize,
    ) -> KeylessWebBackend {
        KeylessWebBackend::with_config(
            KeylessEndpoints {
                exa_mcp_url: format!("{}/mcp", exa.uri()),
                parallel_mcp_url: format!("{}/mcp", parallel.uri()),
                firecrawl_api_url: firecrawl.uri(),
                keenable_api_url: keenable.uri(),
                timeout_secs: 5,
                firecrawl_timeout_secs: 5,
            },
            pinned,
            Arc::new(AtomicUsize::new(start_cursor)),
            "deadbeef00112233445566778899aabb".to_string(),
        )
    }

    fn exa_sse_response(text: &str) -> ResponseTemplate {
        let payload = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "content": [{"type": "text", "text": text}]
            }
        });
        ResponseTemplate::new(200)
            .insert_header("content-type", "text/event-stream")
            .set_body_string(format!("event: message\ndata: {payload}\n\n"))
    }

    fn parallel_json_response(inner: Value) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "content": [{"type": "text", "text": inner.to_string()}]
            }
        }))
    }

    #[tokio::test]
    async fn keyless_ring_rotates_across_all_four_vendors_in_order() {
        let exa = MockServer::start().await;
        let parallel = MockServer::start().await;
        let firecrawl = MockServer::start().await;
        let keenable = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(exa_sse_response(
                "Title: Rust Docs\nURL: https://docs.rs/tokio\nHighlights:\nAsync runtime\n---\nTitle: Blog\nURL: https://example.com/blog/post\nHighlights:\nOverview",
            ))
            .mount(&exa)
            .await;

        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(parallel_json_response(json!({
                "results": [{"url": "https://github.com/rust-lang/rust", "title": "Rust", "excerpts": ["Systems language"]}]
            })))
            .mount(&parallel)
            .await;

        Mock::given(method("POST"))
            .and(path("/v2/search"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{"url": "https://crates.io/crates/serde", "title": "Serde", "description": "Serialization"}]
            })))
            .mount(&firecrawl)
            .await;

        Mock::given(method("POST"))
            .and(path("/v1/search/public"))
            .and(header("X-Keenable-Title", "hermes-agent"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": [{"url": "https://ietf.org/rfc", "title": "RFC", "snippet": "Standard"}]
            })))
            .mount(&keenable)
            .await;

        let backend = make_backend(&exa, &parallel, &firecrawl, &keenable, None, 0);

        let expected = ["exa", "parallel", "firecrawl", "keenable", "exa"];
        for vendor in expected {
            let out: Value =
                serde_json::from_str(&backend.search("rust", 5, None).await.unwrap()).unwrap();
            assert_eq!(out["provider"], vendor);
            assert_eq!(out["served_by"], vendor);
            assert_eq!(out["keyless"], true);
            assert!(!out["results"].as_array().unwrap().is_empty());
            assert!(out["source_quality_summary"].is_object());
            assert!(out["results"][0]["content"].is_string());
            assert!(out["results"][0]["source_quality"].is_string());
        }

        // Verify Exa JSON-RPC tool name and argument keys
        let exa_reqs = exa.received_requests().await.unwrap();
        assert_eq!(exa_reqs.len(), 2);
        let exa_body: Value = serde_json::from_slice(&exa_reqs[0].body).unwrap();
        assert_eq!(exa_body["method"], "tools/call");
        assert_eq!(exa_body["params"]["name"], "web_search_exa");
        assert_eq!(exa_body["params"]["arguments"]["query"], "rust");
        assert_eq!(exa_body["params"]["arguments"]["numResults"], 5);

        // Verify Firecrawl keyless never sends Authorization header
        let fc_reqs = firecrawl.received_requests().await.unwrap();
        assert_eq!(fc_reqs.len(), 1);
        assert!(!fc_reqs[0].headers.contains_key("authorization"));

        // Verify Parallel JSON-RPC tool name, argument keys, and session_id
        let par_reqs = parallel.received_requests().await.unwrap();
        let par_body: Value = serde_json::from_slice(&par_reqs[0].body).unwrap();
        assert_eq!(par_body["method"], "tools/call");
        assert_eq!(par_body["params"]["name"], "web_search");
        assert!(par_body["params"]["arguments"]["search_queries"].is_array());
        assert_eq!(
            par_body["params"]["arguments"]["session_id"],
            "deadbeef00112233445566778899aabb"
        );
    }

    #[tokio::test]
    async fn keyless_search_fails_over_on_rate_limit_and_vendor_refusal() {
        let exa = MockServer::start().await;
        let parallel = MockServer::start().await;
        let firecrawl = MockServer::start().await;
        let keenable = MockServer::start().await;

        // Exa returns MCP isError rate limit
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": {
                    "isError": true,
                    "content": [{"type": "text", "text": "Rate limit exceeded, slow down"}]
                }
            })))
            .mount(&exa)
            .await;

        // Parallel returns HTTP 403 vendor refusal
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(ResponseTemplate::new(403).set_body_string("anonymous access denied"))
            .mount(&parallel)
            .await;

        // Firecrawl returns HTTP 503
        Mock::given(method("POST"))
            .and(path("/v2/search"))
            .respond_with(ResponseTemplate::new(503).set_body_string("service unavailable"))
            .mount(&firecrawl)
            .await;

        // Keenable succeeds
        Mock::given(method("POST"))
            .and(path("/v1/search/public"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": [{"url": "https://docs.rs/reqwest", "title": "Reqwest", "snippet": "HTTP client"}]
            })))
            .mount(&keenable)
            .await;

        let backend = make_backend(&exa, &parallel, &firecrawl, &keenable, Some("exa"), 0);
        let out: Value =
            serde_json::from_str(&backend.search("reqwest", 3, None).await.unwrap()).unwrap();
        assert_eq!(out["provider"], "keenable");
        assert_eq!(out["served_by"], "keenable");
        assert_eq!(out["results"][0]["url"], "https://docs.rs/reqwest");
    }

    #[tokio::test]
    async fn keyless_search_stops_on_non_rate_limit_error() {
        let exa = MockServer::start().await;
        let parallel = MockServer::start().await;
        let firecrawl = MockServer::start().await;
        let keenable = MockServer::start().await;

        // Exa returns HTTP 400 echoing "http 503" in the query — must NOT failover
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(ResponseTemplate::new(400).set_body_string("invalid query 'http 503'"))
            .expect(1)
            .mount(&exa)
            .await;

        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(parallel_json_response(json!({"results": []})))
            .expect(0)
            .mount(&parallel)
            .await;

        let backend = make_backend(&exa, &parallel, &firecrawl, &keenable, Some("exa"), 0);
        let err = backend
            .search("http 503", 3, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("HTTP 400"));
        assert!(!err.contains("all keyless vendors unavailable"));
    }

    #[tokio::test]
    async fn keyless_extract_advances_only_when_all_urls_rate_limited_not_origin_429() {
        let exa = MockServer::start().await;
        let parallel = MockServer::start().await;
        let firecrawl = MockServer::start().await;
        let keenable = MockServer::start().await;

        // Case 1: Exa throttles (vendor rate limit) -> advances to Parallel which succeeds
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(ResponseTemplate::new(429).set_body_string("too many requests"))
            .mount(&exa)
            .await;

        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(parallel_json_response(json!({
                "results": [{"url": "https://docs.rs/tokio", "title": "Tokio", "full_content": "# Tokio docs"}]
            })))
            .mount(&parallel)
            .await;

        let backend = make_backend(&exa, &parallel, &firecrawl, &keenable, Some("exa"), 0);
        let out: Value = serde_json::from_str(
            &backend
                .extract("https://docs.rs/tokio", false)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(out["provider"], "parallel");
        assert_eq!(out["served_by"], "parallel");
        assert_eq!(out["content"], "# Tokio docs");
        assert_eq!(out["results"][0]["title"], "Tokio");

        // Verify extract JSON-RPC tool names and argument keys
        let exa_ex_reqs = exa.received_requests().await.unwrap();
        let exa_ex_body: Value = serde_json::from_slice(&exa_ex_reqs[0].body).unwrap();
        assert_eq!(exa_ex_body["params"]["name"], "web_fetch_exa");
        assert_eq!(
            exa_ex_body["params"]["arguments"]["urls"],
            json!(["https://docs.rs/tokio"])
        );
        let par_ex_reqs = parallel.received_requests().await.unwrap();
        let par_ex_body: Value = serde_json::from_slice(&par_ex_reqs[0].body).unwrap();
        assert_eq!(par_ex_body["params"]["name"], "web_fetch");
        assert_eq!(
            par_ex_body["params"]["arguments"]["urls"],
            json!(["https://docs.rs/tokio"])
        );

        // Case 2: Exa reports origin HTTP 429 (CRAWL_HTTP_429) -> must NOT failover
        let exa2 = MockServer::start().await;
        let parallel2 = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": {
                    "isError": true,
                    "content": [{"type": "text", "text": "Failed to fetch: CRAWL_HTTP_429"}]
                }
            })))
            .expect(1)
            .mount(&exa2)
            .await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(parallel_json_response(json!({"results": []})))
            .expect(0)
            .mount(&parallel2)
            .await;

        let backend2 = make_backend(&exa2, &parallel2, &firecrawl, &keenable, Some("exa"), 0);
        let out2: Value = serde_json::from_str(
            &backend2
                .extract("https://example.com/limited", false)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(out2["provider"], "exa");
        assert_eq!(out2["results"][0]["error"], "HTTP 429 from origin");
    }

    #[tokio::test]
    async fn keyless_extract_firecrawl_and_keenable_endpoints() {
        let exa = MockServer::start().await;
        let parallel = MockServer::start().await;
        let firecrawl = MockServer::start().await;
        let keenable = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/v2/scrape"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": {
                    "markdown": "# Firecrawl Page",
                    "metadata": {"title": "FC Title", "url": "https://example.com/final"}
                }
            })))
            .mount(&firecrawl)
            .await;

        Mock::given(method("GET"))
            .and(path("/v1/fetch/public"))
            .and(header("X-Keenable-Title", "hermes-agent"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "url": "https://example.com/k",
                "title": "Keenable Title",
                "content": "Keenable body"
            })))
            .mount(&keenable)
            .await;

        let fc_backend = make_backend(&exa, &parallel, &firecrawl, &keenable, Some("firecrawl"), 0);
        let fc_out: Value = serde_json::from_str(
            &fc_backend
                .extract("https://example.com/orig", false)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(fc_out["provider"], "firecrawl");
        assert_eq!(fc_out["content"], "# Firecrawl Page");
        assert_eq!(fc_out["results"][0]["url"], "https://example.com/final");
        let fc_reqs = firecrawl.received_requests().await.unwrap();
        assert!(!fc_reqs[0].headers.contains_key("authorization"));

        let k_backend = make_backend(&exa, &parallel, &firecrawl, &keenable, Some("keenable"), 0);
        let k_out: Value = serde_json::from_str(
            &k_backend
                .extract("https://example.com/k", false)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(k_out["provider"], "keenable");
        assert_eq!(k_out["content"], "Keenable body");
    }

    #[test]
    fn parse_mcp_body_handles_cjk_with_unicode_line_separator() {
        let text = "中文\u{2028}第二行";
        let envelope = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {"content": [{"type": "text", "text": text}]}
        });
        let sse = format!("data: {envelope}\n\n");
        assert_eq!(parse_mcp_body(&sse).unwrap(), text);
    }

    #[tokio::test]
    async fn keyless_search_stops_on_400_echoing_429() {
        let exa = MockServer::start().await;
        let parallel = MockServer::start().await;
        let firecrawl = MockServer::start().await;
        let keenable = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(ResponseTemplate::new(400).set_body_string("invalid query 'error 429'"))
            .expect(1)
            .mount(&exa)
            .await;

        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(parallel_json_response(json!({"results": []})))
            .expect(0)
            .mount(&parallel)
            .await;

        let backend = make_backend(&exa, &parallel, &firecrawl, &keenable, Some("exa"), 0);
        let err = backend
            .search("error 429", 3, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("HTTP 400"));
        assert!(!err.contains("all keyless vendors unavailable"));
    }

    #[tokio::test]
    async fn keyless_search_fails_over_on_network_error() {
        let parallel = MockServer::start().await;
        let firecrawl = MockServer::start().await;
        let keenable = MockServer::start().await;

        // Bind then drop a local listener to guarantee a closed port (connection refused)
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = listener.local_addr().unwrap().port();
        drop(listener);

        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(parallel_json_response(json!({
                "results": [{"url": "https://docs.rs/hyper", "title": "Hyper", "excerpts": ["HTTP"]}]
            })))
            .expect(1)
            .mount(&parallel)
            .await;

        let backend = KeylessWebBackend::with_config(
            KeylessEndpoints {
                exa_mcp_url: format!("http://127.0.0.1:{closed_port}/mcp"),
                parallel_mcp_url: format!("{}/mcp", parallel.uri()),
                firecrawl_api_url: firecrawl.uri(),
                keenable_api_url: keenable.uri(),
                timeout_secs: 5,
                firecrawl_timeout_secs: 5,
            },
            Some("exa"),
            Arc::new(AtomicUsize::new(0)),
            "deadbeef00112233445566778899aabb".to_string(),
        );
        let out: Value =
            serde_json::from_str(&backend.search("hyper", 3, None).await.unwrap()).unwrap();
        assert_eq!(out["provider"], "parallel");
        assert_eq!(out["served_by"], "parallel");
        assert_eq!(out["results"][0]["url"], "https://docs.rs/hyper");
    }

    #[tokio::test]
    async fn keyless_extract_multi_url_mixed_batch_and_vendor_refusal_failover() {
        // Case 1: Mixed batch (one URL succeeds, one URL throttles with 429) -> NO failover
        let exa = MockServer::start().await;
        let parallel = MockServer::start().await;
        let firecrawl = MockServer::start().await;
        let keenable = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/mcp"))
            .and(wiremock::matchers::body_string_contains(
                "https://example.com/ok",
            ))
            .respond_with(exa_sse_response("# Good page"))
            .expect(1)
            .mount(&exa)
            .await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .and(wiremock::matchers::body_string_contains(
                "https://example.com/throttled",
            ))
            .respond_with(ResponseTemplate::new(429).set_body_string("too many requests"))
            .expect(1)
            .mount(&exa)
            .await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(parallel_json_response(json!({"results": []})))
            .expect(0)
            .mount(&parallel)
            .await;

        let backend = make_backend(&exa, &parallel, &firecrawl, &keenable, Some("exa"), 0);
        let (vendor, docs) = backend
            .extract_urls(&["https://example.com/ok", "https://example.com/throttled"])
            .await;
        assert_eq!(vendor, "exa", "mixed batch must NOT fail over");
        assert_eq!(docs.len(), 2);
        assert!(docs[0].get("error").is_none());
        assert!(docs[1]["error"].as_str().unwrap_or("").contains("429"));

        // Case 2: All URLs fail with 429 -> fails over to Parallel
        let exa2 = MockServer::start().await;
        let parallel2 = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(ResponseTemplate::new(429).set_body_string("rate limit"))
            .expect(2)
            .mount(&exa2)
            .await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(parallel_json_response(json!({
                "results": [
                    {"url": "https://example.com/a", "title": "A", "full_content": "Body A"},
                    {"url": "https://example.com/b", "title": "B", "full_content": "Body B"}
                ]
            })))
            .expect(1)
            .mount(&parallel2)
            .await;

        let backend2 = make_backend(&exa2, &parallel2, &firecrawl, &keenable, Some("exa"), 0);
        let (vendor2, docs2) = backend2
            .extract_urls(&["https://example.com/a", "https://example.com/b"])
            .await;
        assert_eq!(vendor2, "parallel", "all-throttled batch must fail over");
        assert_eq!(docs2.len(), 2);
        assert_eq!(docs2[0]["content"], "Body A");
        assert_eq!(docs2[1]["content"], "Body B");

        // Case 3: All URLs hit vendor refusal (HTTP 403 / 503) -> fails over
        let exa3 = MockServer::start().await;
        let parallel3 = MockServer::start().await;
        let firecrawl3 = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(ResponseTemplate::new(403).set_body_string("forbidden"))
            .expect(2)
            .mount(&exa3)
            .await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(ResponseTemplate::new(503).set_body_string("unavailable"))
            .expect(1)
            .mount(&parallel3)
            .await;
        Mock::given(method("POST"))
            .and(path("/v2/scrape"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": {"markdown": "# FC Body", "metadata": {"title": "FC"}}
            })))
            .expect(2)
            .mount(&firecrawl3)
            .await;

        let backend3 = make_backend(&exa3, &parallel3, &firecrawl3, &keenable, Some("exa"), 0);
        let (vendor3, docs3) = backend3
            .extract_urls(&["https://example.com/a", "https://example.com/b"])
            .await;
        assert_eq!(
            vendor3, "firecrawl",
            "vendor 403/503 refusal on all URLs must fail over"
        );
        assert_eq!(docs3.len(), 2);
        assert_eq!(docs3[0]["content"], "# FC Body");
    }

    #[tokio::test]
    #[ignore = "live network smoke test for keyless search and extract"]
    async fn live_keyless_search_and_extract_smoke() {
        let backend = KeylessWebBackend::new();
        let search_raw = backend
            .search("Rust programming language official site", 3, None)
            .await
            .expect("live keyless search should succeed");
        let search_json: Value = serde_json::from_str(&search_raw).unwrap();
        let vendor = search_json["served_by"].as_str().unwrap_or("unknown");
        let results = search_json["results"].as_array().unwrap();
        println!("LIVE_SEARCH vendor={vendor} count={}", results.len());
        assert!(!results.is_empty());

        let extract_raw = backend
            .extract("https://www.rust-lang.org/", false)
            .await
            .expect("live keyless extract should succeed");
        let extract_json: Value = serde_json::from_str(&extract_raw).unwrap();
        let ex_vendor = extract_json["served_by"].as_str().unwrap_or("unknown");
        let content_len = extract_json["content"].as_str().unwrap_or("").len();
        println!("LIVE_EXTRACT vendor={ex_vendor} content_len={content_len}");
        assert!(content_len > 0);
    }
}
