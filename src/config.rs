use anyhow::{Context, Result, bail};
use colored::*;
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::env;
use crate::runner::task::RunnerTask;
use regex::Regex;
use crate::logger::Redactor;
use crate::utils::{run_shell_command, CaptureMode, detect_shell, task_timeout_duration};

#[derive(Debug, Deserialize)]
pub struct PavidiConfig {
    pub project: Option<ProjectConfig>,
    pub module: Option<ModuleConfig>,
    #[serde(default)] 
    pub env: HashMap<String, String>,
    pub runner: Option<HashMap<String, RunnerTask>>,

    #[serde(skip)]
    pub env_provenance: HashMap<String, Vec<(String, String)>>,
    #[serde(skip)]
    pub extensions_applied: Vec<(String, Metadata)>,
    #[serde(skip)]
    pub original_metadata: Option<Metadata>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct Metadata {
    pub name: Option<String>,
    pub version: Option<String>,
    pub authors: Option<Vec<String>>,
    pub description: Option<String>,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum LogStrategy {
    Always,
    ErrorOnly,
    None,
}

#[derive(Debug, Deserialize)]
pub struct Settings {
    #[serde(flatten)]
    pub metadata: Metadata,
    pub shell: Option<String>,
    pub log_strategy: Option<LogStrategy>,
    pub log_plain: Option<bool>,
    pub secret_patterns: Option<Vec<String>>,

    #[serde(skip)]
    pub compiled_secret_patterns: Vec<Regex>,
}

pub type ProjectConfig = Settings;
pub type ModuleConfig = Settings;

/// The active settings section. `[project]` and `[module]` are mutually
/// exclusive, so at most one of them is ever present after validation.
pub fn active_settings(config: &PavidiConfig) -> Option<&Settings> {
    config.project.as_ref().or(config.module.as_ref())
}

/// Mutable access to the active `[project]`/`[module]` section.
pub fn active_settings_mut(config: &mut PavidiConfig) -> Option<&mut Settings> {
    config.project.as_mut().or(config.module.as_mut())
}

/// Metadata of the active `[project]`/`[module]` section.
pub fn active_metadata(config: &PavidiConfig) -> Option<&Metadata> {
    active_settings(config).map(|settings| &settings.metadata)
}

/// Configured shell, if the active section specifies one.
pub fn active_shell(config: &PavidiConfig) -> Option<&str> {
    active_settings(config).and_then(|settings| settings.shell.as_deref())
}

fn merge_configurations(base: &mut PavidiConfig, extension: PavidiConfig) {
    // Merge Env (Overwrite)
    base.env.extend(extension.env);

    // Merge Runner Tasks (Overwrite)
    if let Some(ext_runner) = extension.runner {
        let base_runner = base.runner.get_or_insert_with(HashMap::new);
        base_runner.extend(ext_runner);
    }

    // Merge Project Config (Settings only)
    if let Some(extension_project) = extension.project {
        match &mut base.project {
            Some(base_project) => merge_settings(base_project, extension_project),
            // Extensions may introduce the section when the base has none.
            None => base.project = Some(extension_project),
        }
    }

    // Merge Module Config (Settings only)
    if let Some(extension_module) = extension.module {
        match &mut base.module {
            Some(base_module) => merge_settings(base_module, extension_module),
            // Extensions may introduce the section when the base has none.
            None => base.module = Some(extension_module),
        }
    }
}

fn merge_settings(base: &mut Settings, extension: Settings) {
    if let Some(shell) = extension.shell {
        base.shell = Some(shell);
    }
    if let Some(strategy) = extension.log_strategy {
        base.log_strategy = Some(strategy);
    }
    if let Some(log_plain) = extension.log_plain {
        base.log_plain = Some(log_plain);
    }
    if let Some(extension_patterns) = extension.secret_patterns {
        base.secret_patterns
            .get_or_insert_with(Vec::new)
            .extend(extension_patterns);
    }
}

fn read_base_config(dir: &Path) -> Result<PavidiConfig> {
    let config_path = dir.join("p.toml");
    if !config_path.exists() {
        bail!("❌ Critical: 'p.toml' not found in {:?}.", dir);
    }
    let content = fs::read_to_string(&config_path).context("Failed to read p.toml")?;
    toml::from_str(&content).context("Failed to parse p.toml")
}

fn init_provenance(config: &mut PavidiConfig) {
    config.env_provenance = HashMap::new();
    for (key, value) in &config.env {
        config
            .env_provenance
            .insert(key.clone(), vec![("p.toml".to_string(), value.clone())]);
    }
    config.extensions_applied = Vec::new();
}

fn restore_original_metadata(config: &mut PavidiConfig) {
    config.original_metadata = active_metadata(config).cloned();
}

fn extension_metadata(config: &PavidiConfig) -> Metadata {
    active_metadata(config).cloned().unwrap_or(Metadata {
        name: None,
        version: None,
        authors: None,
        description: None,
    })
}

fn load_extensions(config: &mut PavidiConfig, dir: &Path) -> Result<()> {
    let pattern = dir.join("p.*.toml");
    let pattern_str = pattern
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("Invalid path pattern"))?;

    let mut extension_files: Vec<PathBuf> = glob::glob(pattern_str)?
        .filter_map(Result::ok)
        .collect();

    // Sort alphabetically to ensure deterministic order
    extension_files.sort();

    for extension_path in extension_files {
        eprintln!(
            "{} Loading extension config: {}",
            "➕".blue(),
            extension_path.file_name().unwrap().to_string_lossy()
        );
        let content =
            fs::read_to_string(&extension_path).context("Failed to read extension config")?;
        let extension: PavidiConfig =
            toml::from_str(&content).context("Failed to parse extension config")?;

        let extension_name = extension_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();

        config
            .extensions_applied
            .push((extension_name.clone(), extension_metadata(&extension)));

        for (key, value) in &extension.env {
            config
                .env_provenance
                .entry(key.clone())
                .or_default()
                .push((extension_name.clone(), value.clone()));
        }

        merge_configurations(config, extension);
    }

    Ok(())
}

fn validate_sections(config: &PavidiConfig) -> Result<()> {
    if config.project.is_some() && config.module.is_some() {
        bail!("❌ Configuration Error: 'p.toml' cannot contain both [project] and [module] sections. Please use only one.");
    }
    Ok(())
}

fn load_dotenv(config: &mut PavidiConfig, dir: &Path) -> Result<()> {
    let env_filename = env::var("P_ENV")
        .map(|value| format!(".env.{}", value))
        .unwrap_or_else(|_| ".env".to_string());
    let env_path = dir.join(&env_filename);

    if env_path.exists() {
        eprintln!(
            "{} Loading environment from: {}",
            "🌿".green(),
            env_filename.bold()
        );

        // We use from_path_iter to get the vars as a Map, NOT setting them globally yet.
        // This keeps the separation clean until execution.
        for item in dotenvy::from_path_iter(&env_path)? {
            let (key, value) = item?;
            config
                .env_provenance
                .entry(key.clone())
                .or_default()
                .push((env_filename.clone(), value.clone()));

            // .env overrides p.toml
            config.env.insert(key, value);
        }
    }

    Ok(())
}

static DYNAMIC_ENV_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\$\((.*)\)$").unwrap());

fn compile_secret_patterns(config: &mut PavidiConfig) {
    let Some(settings) = active_settings_mut(config) else {
        return;
    };

    settings.compiled_secret_patterns = settings
        .secret_patterns
        .iter()
        .flatten()
        .filter_map(|pattern| match Regex::new(pattern) {
            Ok(regex) => Some(regex),
            Err(error) => {
                eprintln!("⚠️ Ignoring invalid secret pattern '{}': {}", pattern, error);
                None
            }
        })
        .collect();
}

/// Resolve dynamic `$(...)` environment values by executing their commands.
///
/// This has side effects and must only be called when a task is actually about
/// to run. Inspection commands (`--list`, `--info`, `--env`) and dry runs keep
/// the raw values untouched.
pub fn resolve_dynamic_env(config: &mut PavidiConfig, timeout_sec: Option<u64>) -> Result<()> {
    let shell = detect_shell(active_shell(config));
    let redactor = Redactor::from_config(config);

    let mut updates = HashMap::new();

    for (key, value) in &config.env {
        if let Some(captures) = DYNAMIC_ENV_RE.captures(value) {
            let command = captures.get(1).map(|m| m.as_str()).unwrap_or("");
            if !command.trim().is_empty() {
                // Quiet mode captures standard output only and never echoes
                // anything to the console, so dynamic values (and anything
                // secret inside them) stay out of the terminal; the value is
                // deliberately left unredacted because it becomes the variable.
                let (code, output) = run_shell_command(
                    command,
                    &config.env,
                    CaptureMode::Quiet,
                    &format!("env:{}", key),
                    &shell,
                    task_timeout_duration(timeout_sec),
                    None,
                )?;

                if code != 0 {
                    let message = redactor.redact(&format!(
                        "❌ Failed to resolve dynamic environment variable '{}': Command '{}' failed with exit code {}.",
                        key,
                        command,
                        code
                    ));
                    bail!("{}", message);
                }

                updates.insert(key.clone(), output.trim().to_string());
            }
        }
    }

    for (key, value) in &updates {
        config
            .env_provenance
            .entry(key.clone())
            .or_default()
            .push(("dynamic".to_string(), value.clone()));
    }

    config.env.extend(updates);
    Ok(())
}

pub fn load_config(dir: &Path) -> Result<PavidiConfig> {
    let mut config = read_base_config(dir)?;
    init_provenance(&mut config);
    restore_original_metadata(&mut config);
    load_extensions(&mut config, dir)?;
    validate_sections(&config)?;
    load_dotenv(&mut config, dir)?;
    compile_secret_patterns(&mut config);
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!(
                "pavidi-config-test-{}-{}-{}",
                std::process::id(),
                nanos,
                sequence
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, name: &str, contents: &str) {
            fs::write(self.0.join(name), contents).unwrap();
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn dynamic_resolution_records_dynamic_provenance_last() {
        let dir = TestDir::new();
        dir.write(
            "p.toml",
            "[env]\nFOO = \"base\"\n\n[runner.default]\ncmds = [\"echo hi\"]\n",
        );
        dir.write("p.local.toml", "[env]\nFOO = \"$(echo extension)\"\n");
        dir.write(".env", "FOO='$(echo dotenv)'\n");

        let mut config = load_config(dir.path()).unwrap();
        let sources: Vec<&str> = config.env_provenance["FOO"]
            .iter()
            .map(|(source, _)| source.as_str())
            .collect();
        assert_eq!(sources, vec!["p.toml", "p.local.toml", ".env"]);

        resolve_dynamic_env(&mut config, None).unwrap();
        let history = &config.env_provenance["FOO"];
        assert_eq!(history.last().unwrap().0, "dynamic");
        assert_eq!(history.last().unwrap().1, "dotenv");
        assert_eq!(config.env["FOO"], "dotenv");
    }
}
