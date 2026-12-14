use serde::Deserialize;

#[derive(Debug, Deserialize, Clone)]
#[serde(untagged)]
// The Full variant is intentionally large; shrinking it would complicate the
// TOML-facing shape and every consumer for no practical gain.
#[allow(clippy::large_enum_variant)]
pub enum RunnerTask {

    /// Simple string command
    Single(String),
    /// List of sequential commands
    List(Vec<String>),
    /// Full configuration with dependencies and caching
    Full {
        #[serde(default)]
        cmds: Vec<String>,
        #[serde(default)]
        deps: Vec<String>,
        #[serde(default)]
        parallel: bool,
        // Description for listing
        #[serde(default)]
        description: Option<String>,
        
        // Conditional Execution
        run_if: Option<String>,
        skip_if: Option<String>,
        sources: Option<Vec<String>>,
        outputs: Option<Vec<String>>,

        // OS-specific commands
        windows: Option<Vec<String>>,
        linux: Option<Vec<String>>,
        macos: Option<Vec<String>>,

        // Error Handling
        #[serde(default)]
        ignore_failure: bool,

        // Retry Logic
        #[serde(default)]
        retry: Option<u32>,
        #[serde(default)]
        retry_delay: Option<u64>,

        // Timeout (seconds)
        #[serde(default)]
        timeout: Option<u64>,

        // Finally/Cleanup
        #[serde(default)]
        finally: Option<Vec<String>>,
    },
}

impl RunnerTask {
    /// Dependencies declared by this task (none for shorthand forms).
    pub fn dependencies(&self) -> &[String] {
        match self {
            RunnerTask::Single(_) | RunnerTask::List(_) => &[],
            RunnerTask::Full { deps, .. } => deps,
        }
    }
}
