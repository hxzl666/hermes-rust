/// A stored session as a sidebar lists it: its own row's fields and the start of its first user
/// message, nothing else from its messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionListing {
    pub id: String,
    pub title: Option<String>,
    pub platform: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub message_count: u64,
    /// The start of the first user message's text, at most [`PREVIEW_CHARS`] characters; empty
    /// when the session has none.
    pub preview: String,
}

/// How much of a session's first user message a listing keeps.
pub const PREVIEW_CHARS: i64 = 120;

/// One page of [`SessionPersistence::list_session_page`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPage {
    pub sessions: Vec<SessionListing>,
    /// Where the next page starts, or `None` when this one reached the last row.
    pub next_offset: Option<usize>,
}

impl SessionPersistence {
    /// Most recently active local conversation the caller can resume. Use
    /// update instants, unlike the sidebar's creation order. Scan only IDs
    /// and timestamps and never return an empty or superseded conversation.
    pub fn most_recent_interactive_session(
        &self,
        eligible: impl Fn(&str) -> bool,
    ) -> Result<Option<String>, AgentError> {
        if !self.db_path.try_exists().map_err(|e| AgentError::Io(e.to_string()))? {
            return Ok(None);
        }
        self.ensure_db()?;
        let failed = |e: rusqlite::Error| AgentError::Io(format!("Failed to find recent session: {e}"));
        let conn = Self::connect(&self.db_path).map_err(failed)?;
        let mut stmt = conn.prepare(
            "SELECT s.id, s.updated_at FROM sessions s
             WHERE s.platform IN ('cli', 'tui', 'desktop')
               AND COALESCE(s.end_reason, '') <> 'compression'
               AND EXISTS (SELECT 1 FROM messages m WHERE m.session_id = s.id
                           AND m.role = 'user' AND m.active = 1)"
        ).map_err(failed)?;
        let mut rows = stmt.query([]).map_err(failed)?;
        let mut latest = None;
        while let Some(row) = rows.next().map_err(failed)? {
            let (Ok(id), Ok(updated)) = (row.get::<_, String>(0), row.get::<_, String>(1)) else {
                continue;
            };
            if eligible(&id) {
                if let Some(at) = hermes_core::time::parse_rfc3339(&updated) {
                    latest = latest.max(Some((at, id)));
                }
            }
        }
        Ok(latest.map(|(_, id)| id))
    }

    /// Up to `limit` sessions after the first `offset`, newest start first. It reads the
    /// `sessions` table for the rows and, for the rows of the page only, the start of each
    /// session's first user message (an index lookup on `session_id`, then the rows of that one
    /// session up to its first user message, never every transcript), so a page costs a sort of
    /// the session rows and `offset + limit` of them read. Tool-run sessions are left out, as
    /// are the rows that hold the turns a compression replaced (`end_reason = 'compression'`),
    /// so a compressed conversation is listed once, as its live session. A row whose fields
    /// cannot be decoded is skipped but still counted in `next_offset`, so a page can hold fewer
    /// than `limit`; a first message that cannot be decoded loses only its preview. A read that
    /// fails is an error, not a shorter page. A store an older build made is brought up to date
    /// first, and a file without the tables gets them, as the other readers do; a store whose
    /// schema is malformed gets the one-off backup and repair they start. No database file is an
    /// empty page and none is created.
    pub fn list_session_page(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<SessionPage, AgentError> {
        let empty = SessionPage {
            sessions: Vec::new(),
            next_offset: None,
        };
        if !self.db_path.exists() {
            return Ok(empty);
        }
        // As the other readers do, bring a store an older build made up to date first: the query
        // reads columns that build did not have.
        self.ensure_db()?;
        let conn = Self::connect(&self.db_path)
            .map_err(|e| AgentError::Io(format!("Failed to open sessions db: {e}")))?;
        let failed = |e: rusqlite::Error| AgentError::Io(format!("Failed to list sessions: {e}"));
        let mut stmt = conn
            .prepare(
                "SELECT p.id, p.title, p.platform, p.created_at, p.updated_at, p.message_count,
                        (SELECT substr(ltrim(m.content, ' ' || char(9, 10, 13)), 1, ?3)
                         FROM messages m
                         WHERE m.session_id = p.id AND m.role = 'user' AND m.active = 1
                         ORDER BY m.id LIMIT 1)
                 FROM (SELECT * FROM sessions WHERE COALESCE(platform, '') <> 'tool'
                         AND COALESCE(end_reason, '') <> 'compression'
                       ORDER BY created_at DESC, id DESC LIMIT ?1 OFFSET ?2) p
                 ORDER BY p.created_at DESC, p.id DESC",
            )
            .map_err(failed)?;
        let count = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
        // A row that cannot be decoded is `None`; a read that fails whilst stepping is an error.
        let rows = stmt
            .query_map(
                rusqlite::params![count(limit.saturating_add(1)), count(offset), PREVIEW_CHARS],
                |row| Ok(listing(row).ok()),
            )
            .map_err(failed)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;
        let more = rows.len() > limit;
        Ok(SessionPage {
            sessions: rows.into_iter().take(limit).flatten().collect(),
            next_offset: more.then(|| offset.saturating_add(limit)),
        })
    }
}

/// One row of the listing query. Only the preview is optional: a first message stored as bytes
/// loses its preview, not the session.
fn listing(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionListing> {
    Ok(SessionListing {
        id: row.get(0)?,
        title: row.get(1)?,
        platform: row.get(2)?,
        created_at: row.get(3)?,
        updated_at: row.get(4)?,
        message_count: u64::try_from(row.get::<_, Option<i64>>(5)?.unwrap_or(0)).unwrap_or(0),
        preview: row
            .get::<_, Option<String>>(6)
            .ok()
            .flatten()
            .unwrap_or_default(),
    })
}

fn gateway_summary_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<GatewaySessionSummary> {
    let clean_opt = |value: Option<String>| value.filter(|s| !s.trim().is_empty());
    Ok(GatewaySessionSummary {
        id: row.get(0)?,
        session_key: clean_opt(row.get(1)?),
        platform: clean_opt(row.get(2)?),
        chat_id: clean_opt(row.get(3)?),
        user_id: clean_opt(row.get(4)?),
        title: clean_opt(row.get(5)?),
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
        message_count: u64::try_from(row.get::<_, Option<i64>>(8)?.unwrap_or(0)).unwrap_or(0),
        preview: row
            .get::<_, Option<String>>(9)
            .ok()
            .flatten()
            .unwrap_or_default(),
        ended_at: clean_opt(row.get(10)?),
        end_reason: clean_opt(row.get(11)?),
    })
}

fn normalize_gateway_search(text: &str) -> String {
    text.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .flat_map(|ch| ch.to_lowercase())
        .collect()
}

fn gateway_summary_matches_origin(
    summary: &GatewaySessionSummary,
    query: &GatewaySessionQuery,
) -> bool {
    let user_matches = summary
        .user_id
        .as_deref()
        .is_none_or(|uid| uid == query.user_id);
    if !user_matches {
        return false;
    }
    if query.allow_all {
        return summary.user_id.as_deref() == Some(query.user_id.as_str())
            || summary.session_key.as_deref() == Some(query.session_key.as_str())
            || (summary
                .platform
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case(&query.platform))
                && summary.chat_id.as_deref() == Some(query.chat_id.as_str()));
    }
    if summary.session_key.as_deref() == Some(query.session_key.as_str()) {
        return true;
    }
    summary
        .platform
        .as_deref()
        .is_some_and(|p| p.eq_ignore_ascii_case(&query.platform))
        && summary.chat_id.as_deref() == Some(query.chat_id.as_str())
}

fn gateway_summary_matches_search(
    summary: &GatewaySessionSummary,
    needle: &str,
    normalized_needle: &str,
) -> bool {
    let mut haystacks = vec![summary.id.as_str(), summary.preview.as_str()];
    if let Some(title) = summary.title.as_deref() {
        haystacks.push(title);
    }
    if let Some(key) = summary.session_key.as_deref() {
        haystacks.push(key);
    }
    if let Some(platform) = summary.platform.as_deref() {
        haystacks.push(platform);
    }
    if let Some(chat_id) = summary.chat_id.as_deref() {
        haystacks.push(chat_id);
    }
    haystacks.iter().any(|h| {
        h.to_ascii_lowercase().contains(needle)
            || (!normalized_needle.is_empty()
                && normalize_gateway_search(h).contains(normalized_needle))
    })
}

impl SessionPersistence {
    fn query_all_gateway_summaries(
        &self,
    ) -> Result<Vec<GatewaySessionSummary>, AgentError> {
        if !self.db_path.exists() {
            return Ok(Vec::new());
        }
        self.ensure_db()?;
        let conn = Self::connect(&self.db_path)
            .map_err(|e| AgentError::Io(format!("Failed to open sessions db: {e}")))?;
        let failed = |e: rusqlite::Error| AgentError::Io(format!("Failed to list gateway sessions: {e}"));
        let mut stmt = conn
            .prepare(
                "SELECT s.id, s.session_key, s.platform, s.chat_id, s.user_id, s.title,
                        s.created_at, s.updated_at, s.message_count,
                        (SELECT substr(ltrim(m.content, ' ' || char(9, 10, 13)), 1, ?1)
                         FROM messages m
                         WHERE m.session_id = s.id AND m.role = 'user' AND m.active = 1
                         ORDER BY m.id LIMIT 1),
                        s.ended_at, s.end_reason
                 FROM sessions s
                 WHERE COALESCE(s.platform, '') <> 'tool'
                   AND COALESCE(s.end_reason, '') <> 'compression'
                 ORDER BY s.updated_at DESC, s.id DESC",
            )
            .map_err(failed)?;
        let rows = stmt
            .query_map(rusqlite::params![PREVIEW_CHARS], |row| {
                Ok(gateway_summary_from_row(row).ok())
            })
            .map_err(failed)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;
        Ok(rows.into_iter().flatten().collect())
    }

    /// List or search persisted gateway sessions scoped to the caller's origin.
    pub fn list_gateway_sessions(
        &self,
        query: &GatewaySessionQuery,
    ) -> Result<Vec<GatewaySessionSummary>, AgentError> {
        let all = self.query_all_gateway_summaries()?;
        let limit = if query.limit == 0 { 20 } else { query.limit };
        let search = query
            .search_query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty());
        let needle = search.map(str::to_ascii_lowercase);
        let normalized_needle = search.map(normalize_gateway_search);

        let mut results = Vec::new();
        for summary in all {
            if !gateway_summary_matches_origin(&summary, query) {
                continue;
            }
            if summary.message_count == 0 && summary.title.is_none() {
                continue;
            }
            if search.is_none() && !query.include_unnamed && summary.title.is_none() {
                continue;
            }
            if let (Some(needle), Some(norm)) = (needle.as_deref(), normalized_needle.as_deref()) {
                if !gateway_summary_matches_search(&summary, needle, norm) {
                    continue;
                }
            }
            results.push(summary);
            if results.len() >= limit {
                break;
            }
        }
        Ok(results)
    }

    /// Resolve a `/resume` or `/sessions` target (exact id, exact title, session key, or id prefix).
    /// Prefers sessions matching the caller's origin, then falls back to non-matching rows so the
    /// caller can return an explicit cross-chat/cross-user access denial (IDOR guard).
    pub fn resolve_gateway_session_target(
        &self,
        query: &GatewaySessionQuery,
        target: &str,
    ) -> Result<Option<GatewaySessionSummary>, AgentError> {
        let target = target.trim();
        if target.is_empty() {
            return Ok(None);
        }
        let all = self.query_all_gateway_summaries()?;
        let target_lower = target.to_ascii_lowercase();
        let target_norm = normalize_gateway_search(target);

        let matcher = |s: &GatewaySessionSummary, strict: bool| -> bool {
            if s.id.eq_ignore_ascii_case(target) {
                return true;
            }
            if s.title
                .as_deref()
                .is_some_and(|t| t.trim().eq_ignore_ascii_case(target))
            {
                return true;
            }
            if s.session_key
                .as_deref()
                .is_some_and(|k| k.eq_ignore_ascii_case(target))
            {
                return true;
            }
            if !strict {
                if target.len() >= 6 && s.id.to_ascii_lowercase().starts_with(&target_lower) {
                    return true;
                }
                if !target_norm.is_empty()
                    && s.title
                        .as_deref()
                        .is_some_and(|t| normalize_gateway_search(t) == target_norm)
                {
                    return true;
                }
            }
            false
        };

        for owned_only in [true, false] {
            for strict in [true, false] {
                if let Some(found) = all.iter().find(|s| {
                    (!owned_only || gateway_summary_matches_origin(s, query)) && matcher(s, strict)
                }) {
                    return Ok(Some(found.clone()));
                }
            }
        }
        Ok(None)
    }
}
