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
use crate::utils::{run_shell_command, CaptureMode, detect_shell};

#[derive(Debug, Deserialize)]
pub struct PavidiConfig {
    pub project: Option<ProjectConfig>,
    pub module: Option<ModuleConfig>,
    pub capability: Option<CapabilityConfig>,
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

/// Metadata of the active `[project]`/`[module]` section.
pub fn active_metadata(config: &PavidiConfig) -> Option<&Metadata> {
    active_settings(config).map(|settings| &settings.metadata)
}

#[derive(Debug, Deserialize, Clone)]
pub struct CapabilityConfig {
    pub allow_paths: Option<Vec<String>>,
}

fn merge_configurations(base: &mut PavidiConfig, extension: PavidiConfig) {
    // Merge Env (Overwrite)
    base.env.extend(extension.env);

    // Merge Runner Tasks (Overwrite)
    if let Some(ext_runner) = extension.runner {
        let base_runner = base.runner.get_or_insert_with(HashMap::new);
        base_runner.extend(ext_runner);
    }

    // Merge Capability (Allow Paths) - Append unique paths
    if let Some(ext_cap) = extension.capability {
        if let Some(ext_paths) = ext_cap.allow_paths {
            let base_cap = base.capability.get_or_insert(CapabilityConfig { allow_paths: Some(vec![]) });
            let base_paths = base_cap.allow_paths.get_or_insert(vec![]);
            for p in ext_paths {
                if !base_paths.contains(&p) {
                    base_paths.push(p);
                }
            }
        }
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

fn resolve_capability_paths(config: &mut PavidiConfig, dir: &Path) {
    if let Some(caps) = &mut config.capability {
        if let Some(paths) = &mut caps.allow_paths {
            *paths = paths.iter().map(|path| resolve_path(dir, path)).collect();
        }
    }
}

fn resolve_path(dir: &Path, path: &str) -> String {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_string_lossy().into_owned()
    } else {
        dir.join(path).to_string_lossy().into_owned()
    }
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
        let mut extension: PavidiConfig =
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

        resolve_capability_paths(&mut extension, dir);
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
    let Some(settings) = config.project.as_mut().or(config.module.as_mut()) else {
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
pub fn resolve_dynamic_env(config: &mut PavidiConfig) -> Result<()> {
    let shell_pref = config
        .project
        .as_ref()
        .and_then(|project| project.shell.as_ref())
        .or(config.module.as_ref().and_then(|module| module.shell.as_ref()));
    let shell = detect_shell(shell_pref);

    let mut updates = HashMap::new();

    for (key, value) in &config.env {
        if let Some(captures) = DYNAMIC_ENV_RE.captures(value) {
            let command = captures.get(1).map(|m| m.as_str()).unwrap_or("");
            if !command.trim().is_empty() {
                let (code, output) = run_shell_command(
                    command,
                    &config.env,
                    CaptureMode::Buffer,
                    &format!("env:{}", key),
                    &shell,
                    None,
                    None,
                )?;

                if code != 0 {
                    bail!(
                        "❌ Failed to resolve dynamic environment variable '{}': Command '{}' failed with exit code {}.",
                        key,
                        command,
                        code
                    );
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
    resolve_capability_paths(&mut config, dir);
    load_extensions(&mut config, dir)?;
    validate_sections(&config)?;
    load_dotenv(&mut config, dir)?;
    compile_secret_patterns(&mut config);
    Ok(config)
}
