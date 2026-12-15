use std::collections::HashMap;

use anyhow::{Result, bail};

use crate::config::PavidiConfig;
use crate::runner::task::RunnerTask;

/// Static dependency graph for the task reachable from a requested root.
///
/// Building the graph validates the whole reachable closure before any task,
/// condition, or dynamic environment command runs.
#[derive(Debug)]
pub struct TaskGraph {
    edges: HashMap<String, Vec<String>>,
}

impl TaskGraph {
    pub fn build(config: &PavidiConfig, root: &str) -> Result<Self> {
        let runner = config
            .runner
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("No [runner] section defined in config"))?;

        if !runner.contains_key(root) {
            bail!("Task '{}' not found", root);
        }

        let mut builder = GraphBuilder {
            runner,
            edges: HashMap::new(),
            states: HashMap::new(),
            stack: Vec::new(),
        };
        builder.visit(root)?;

        Ok(Self {
            edges: builder.edges,
        })
    }

    /// Dependencies of a reachable task, in declaration order.
    pub fn dependencies(&self, task_name: &str) -> &[String] {
        self.edges
            .get(task_name)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VisitState {
    Visiting,
    Visited,
}

struct GraphBuilder<'a> {
    runner: &'a HashMap<String, RunnerTask>,
    edges: HashMap<String, Vec<String>>,
    states: HashMap<String, VisitState>,
    stack: Vec<String>,
}

impl GraphBuilder<'_> {
    fn visit(&mut self, task_name: &str) -> Result<()> {
        match self.states.get(task_name) {
            Some(VisitState::Visited) => return Ok(()),
            Some(VisitState::Visiting) => {
                let start = self
                    .stack
                    .iter()
                    .position(|name| name == task_name)
                    .unwrap_or(0);
                let mut chain = self.stack[start..].to_vec();
                chain.push(task_name.to_string());
                bail!(
                    "🔄 Circular dependency detected: {}",
                    chain.join(" -> ")
                );
            }
            None => {}
        }

        let task = self
            .runner
            .get(task_name)
            .ok_or_else(|| anyhow::anyhow!("Task '{}' not found", task_name))?;
        let deps = task.dependencies().to_vec();

        self.states
            .insert(task_name.to_string(), VisitState::Visiting);
        self.stack.push(task_name.to_string());

        for dependency in &deps {
            if !self.runner.contains_key(dependency) {
                bail!(
                    "Task '{}' depends on '{}', which was not found",
                    task_name,
                    dependency
                );
            }
            self.visit(dependency)?;
        }

        self.stack.pop();
        self.states
            .insert(task_name.to_string(), VisitState::Visited);
        self.edges.insert(task_name.to_string(), deps);
        Ok(())
    }
}
