
// ---------------------------------------------------------------------------
// ToolRegistry
// ---------------------------------------------------------------------------

/// A single tool entry in the registry.
#[derive(Clone)]
pub struct ToolEntry {
    /// The tool's JSON Schema descriptor.
    pub schema: ToolSchema,
    /// A handler function: takes a JSON Value and returns the tool output string.
    pub handler: Arc<dyn Fn(Value) -> Result<String, ToolError> + Send + Sync>,
    /// Explicit opt-in for concurrent batch execution (e.g. MCP servers with
    /// `supports_parallel_tool_calls: true`).
    pub parallel_safe: bool,
}

impl std::fmt::Debug for ToolEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolEntry")
            .field("schema", &self.schema)
            .field("handler", &"<function>")
            .field("parallel_safe", &self.parallel_safe)
            .finish()
    }
}

/// A simple registry mapping tool names to their schemas and handlers.
///
/// The full-featured implementation lives in `hermes-tools`; this minimal
/// version exists so the agent loop can be tested and used independently.
#[derive(Debug, Clone)]
pub struct ToolRegistry {
    tools: HashMap<String, ToolEntry>,
    /// Deferred tool names reachable via the `tool_call` bridge in this session.
    deferred_tool_names: HashSet<String>,
}

impl ToolRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self {
            tools: HashMap::new(),
            deferred_tool_names: HashSet::new(),
        }
    }

    /// Record the session's deferred tool names so direct model calls to a deferred tool
    /// can be transparently routed through `tool_call` without an invalid-tool retry.
    pub fn set_deferred_tool_names(&mut self, names: HashSet<String>) {
        self.deferred_tool_names = names;
    }

    /// True when `name` is a deferred tool in this session's `tool_search` scope.
    pub fn is_deferred(&self, name: &str) -> bool {
        self.deferred_tool_names.contains(name)
    }

    /// Register a tool.
    pub fn register(
        &mut self,
        name: impl Into<String>,
        schema: ToolSchema,
        handler: Arc<dyn Fn(Value) -> Result<String, ToolError> + Send + Sync>,
    ) {
        self.tools.insert(
            name.into(),
            ToolEntry {
                schema,
                handler,
                parallel_safe: false,
            },
        );
    }

    /// Mark an already-registered tool as parallel-safe (or not) for the batch
    /// segment planner (e.g. MCP servers opting into `supports_parallel_tool_calls`).
    pub fn set_parallel_safe(&mut self, name: &str, parallel_safe: bool) {
        if let Some(entry) = self.tools.get_mut(name) {
            entry.parallel_safe = parallel_safe;
        }
    }

    /// True if `name` explicitly opted into concurrent batch execution.
    pub fn is_parallel_safe(&self, name: &str) -> bool {
        self.tools.get(name).is_some_and(|entry| entry.parallel_safe)
    }

    /// Look up a tool by name.
    pub fn get(&self, name: &str) -> Option<&ToolEntry> {
        self.tools.get(name)
    }

    /// Return all registered tool schemas.
    pub fn schemas(&self) -> Vec<ToolSchema> {
        self.tools.values().map(|e| e.schema.clone()).collect()
    }

    /// Return all registered tool names.
    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }

    /// Keep only the tools named in `offered`, the list a run shows the
    /// model, so a run given no list of its own (the background review, a
    /// sub-agent) cannot reach a tool that list leaves out.
    pub fn retain_offered(&mut self, offered: &[ToolSchema]) {
        let allowed: std::collections::HashSet<&str> =
            offered.iter().map(|schema| schema.name.as_str()).collect();
        self.tools
            .retain(|name, _| allowed.contains(name.as_str()));
    }
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

