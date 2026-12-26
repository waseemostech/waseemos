//! Task-scoped skill discovery, dependency resolution, caching, and switching.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, Mutex},
};
pub use waseemos_skills::{
    build_skills_prompt, load_skills_from_dir, rank_skills, select_relevant_skills,
    validate_dependencies, SkillCacheStats, SkillDefinition, MAX_SKILLS_PROMPT_BYTES,
    MAX_SKILL_BODY_BYTES, MAX_SKILL_FILE_BYTES,
};
use waseemos_types::WaseemError;

#[derive(Debug, Clone, Default)]
pub struct SkillsManager {
    registry: Vec<SkillDefinition>,
}

impl SkillsManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn load_skills(&mut self, workspace_dir: &str) -> Result<(), WaseemError> {
        let root = PathBuf::from(workspace_dir).join("skills");
        self.registry =
            tokio::task::spawn_blocking(move || waseemos_skills::load_skills_from_dir(&root))
                .await
                .map_err(|e| WaseemError::Agent(e.to_string()))??;
        Ok(())
    }

    pub fn get_skills(&self) -> &[SkillDefinition] {
        &self.registry
    }

    pub fn validate(&self) -> Result<(), WaseemError> {
        validate_dependencies(&self.registry)
    }

    /// Merge plugin-pack skills into the registry. Duplicate names fail instead
    /// of silently shadowing a workspace skill.
    pub fn merge(&mut self, extra: Vec<SkillDefinition>) -> Result<(), WaseemError> {
        for skill in extra {
            if self
                .registry
                .iter()
                .any(|existing| existing.name == skill.name)
            {
                return Err(WaseemError::Config(format!(
                    "Skill '{}' is provided twice (workspace and/or plugin packs); rename or remove one source",
                    skill.name
                )));
            }
            self.registry.push(skill);
        }
        self.registry
            .sort_by(|left, right| left.name.cmp(&right.name));
        Ok(())
    }

    pub fn select_for_task(
        self: &Arc<Self>,
        task: &str,
        budget_bytes: usize,
    ) -> Result<SkillRuntime, WaseemError> {
        let active = select_relevant_skills(&self.registry, task, budget_bytes)?
            .into_iter()
            .map(|skill| skill.name)
            .collect();
        Ok(SkillRuntime {
            manager: self.clone(),
            active: Arc::new(Mutex::new(active)),
            budget_bytes: budget_bytes.min(MAX_SKILLS_PROMPT_BYTES),
            task_query: task.to_owned(),
        })
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<(SkillDefinition, i32)> {
        rank_skills(&self.registry, query)
            .into_iter()
            .take(limit.clamp(1, 20))
            .collect()
    }

    fn dependency_closure(&self, name: &str) -> Result<Vec<String>, WaseemError> {
        self.validate()?;
        let mut result = Vec::new();
        let mut seen = HashSet::new();
        fn visit(
            manager: &SkillsManager,
            name: &str,
            seen: &mut HashSet<String>,
            result: &mut Vec<String>,
        ) -> Result<(), WaseemError> {
            if !seen.insert(name.to_owned()) {
                return Ok(());
            }
            let skill = manager
                .registry
                .iter()
                .find(|skill| skill.name == name)
                .ok_or_else(|| WaseemError::Config(format!("Unknown skill '{name}'")))?;
            for dependency in &skill.depends_on {
                visit(manager, dependency, seen, result)?;
            }
            result.push(skill.name.clone());
            Ok(())
        }
        visit(self, name, &mut seen, &mut result)?;
        Ok(result)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveSkillUsage {
    pub name: String,
    pub bytes: usize,
    pub priority: i32,
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillRuntimeReport {
    pub active: Vec<ActiveSkillUsage>,
    pub active_prompt_bytes: usize,
    pub budget_bytes: usize,
    pub available_bytes: usize,
    pub cache: SkillCacheStats,
}

/// Per-run skill state. A new instance is built for every user task, so skills
/// from an unrelated prior task are unloaded before the next run starts.
#[derive(Clone)]
pub struct SkillRuntime {
    manager: Arc<SkillsManager>,
    active: Arc<Mutex<Vec<String>>>,
    budget_bytes: usize,
    task_query: String,
}

impl SkillRuntime {
    pub fn search(&self, query: &str) -> Vec<(SkillDefinition, i32)> {
        self.manager.search(query, 20)
    }

    pub fn prompt(&self) -> Result<Option<String>, WaseemError> {
        build_skills_prompt(&self.active_skills()?)
    }

    pub fn active_skills(&self) -> Result<Vec<SkillDefinition>, WaseemError> {
        let names = self
            .active
            .lock()
            .map_err(|_| WaseemError::Agent("Active skill state is unavailable".into()))?;
        Ok(names
            .iter()
            .filter_map(|name| {
                self.manager
                    .registry
                    .iter()
                    .find(|skill| &skill.name == name)
                    .cloned()
            })
            .collect())
    }

    pub fn load(&self, name: &str) -> Result<SkillRuntimeReport, WaseemError> {
        let closure = self.manager.dependency_closure(name)?;
        let mut active = self
            .active
            .lock()
            .map_err(|_| WaseemError::Agent("Active skill state is unavailable".into()))?;
        let current = active.clone();
        let mut proposed = current.clone();
        for dependency in &closure {
            if !proposed.contains(dependency) {
                proposed.push(dependency.clone());
            }
        }
        let mut proposed_bytes = self.prompt_bytes(&proposed)?;
        if proposed_bytes > self.budget_bytes {
            let scores: std::collections::HashMap<String, i32> = self
                .manager
                .search(&self.task_query, self.manager.registry.len().max(1))
                .into_iter()
                .map(|(skill, score)| (skill.name, score))
                .collect();
            let mut victims: Vec<_> = current
                .iter()
                .filter(|active_name| !closure.contains(active_name))
                .filter(|active_name| {
                    self.manager
                        .registry
                        .iter()
                        .find(|skill| &skill.name == *active_name)
                        .is_some_and(|skill| skill.priority < 10)
                })
                .cloned()
                .collect();
            victims.sort_by(|left, right| {
                scores
                    .get(left)
                    .copied()
                    .unwrap_or(0)
                    .cmp(&scores.get(right).copied().unwrap_or(0))
                    .then_with(|| left.cmp(right))
            });
            for victim in victims {
                let mut remove = HashSet::from([victim]);
                loop {
                    let additions: Vec<_> = proposed
                        .iter()
                        .filter(|candidate| !remove.contains(*candidate))
                        .filter(|candidate| {
                            self.manager
                                .registry
                                .iter()
                                .find(|skill| &skill.name == *candidate)
                                .is_some_and(|skill| {
                                    skill
                                        .depends_on
                                        .iter()
                                        .any(|dependency| remove.contains(dependency))
                                })
                        })
                        .cloned()
                        .collect();
                    let before = remove.len();
                    remove.extend(additions);
                    if remove.len() == before {
                        break;
                    }
                }
                if remove.iter().any(|name| closure.contains(name)) {
                    continue;
                }
                proposed.retain(|name| !remove.contains(name));
                proposed_bytes = self.prompt_bytes(&proposed)?;
                if proposed_bytes <= self.budget_bytes {
                    break;
                }
            }
        }
        if proposed_bytes > self.budget_bytes {
            return Err(WaseemError::Agent(format!(
                "Loading '{name}' would use {proposed_bytes} skill bytes, above this task's {}-byte skill budget; high-priority skills were preserved",
                self.budget_bytes
            )));
        }
        *active = proposed;
        drop(active);
        self.report()
    }

    pub fn unload(&self, name: &str) -> Result<SkillRuntimeReport, WaseemError> {
        let mut active = self
            .active
            .lock()
            .map_err(|_| WaseemError::Agent("Active skill state is unavailable".into()))?;
        if !active.iter().any(|active_name| active_name == name) {
            return Err(WaseemError::Config(format!("Skill '{name}' is not active")));
        }
        let dependent = active.iter().find(|active_name| {
            self.manager
                .registry
                .iter()
                .find(|skill| &skill.name == *active_name)
                .is_some_and(|skill| skill.depends_on.iter().any(|dependency| dependency == name))
        });
        if let Some(dependent) = dependent {
            return Err(WaseemError::Config(format!(
                "Cannot unload '{name}' while active skill '{dependent}' depends on it"
            )));
        }
        active.retain(|active_name| active_name != name);
        drop(active);
        self.report()
    }

    /// Drop one lowest-relevance, non-essential active skill and any active
    /// dependents that would otherwise become invalid. Returns false when the
    /// active set contains no removable skill.
    pub fn trim_for_context(&self) -> Result<bool, WaseemError> {
        let scores: std::collections::HashMap<String, i32> = self
            .manager
            .search(&self.task_query, self.manager.registry.len().max(1))
            .into_iter()
            .map(|(skill, score)| (skill.name, score))
            .collect();
        let mut active = self
            .active
            .lock()
            .map_err(|_| WaseemError::Agent("Active skill state is unavailable".into()))?;
        let mut removable: Vec<_> = active
            .iter()
            .filter(|name| {
                self.manager
                    .registry
                    .iter()
                    .find(|skill| &skill.name == *name)
                    .is_some_and(|skill| skill.priority < 10)
            })
            .cloned()
            .collect();
        removable.sort_by(|left, right| {
            scores
                .get(left)
                .copied()
                .unwrap_or(0)
                .cmp(&scores.get(right).copied().unwrap_or(0))
                .then_with(|| left.cmp(right))
        });
        let Some(victim) = removable.first().cloned() else {
            return Ok(false);
        };
        let mut remove = HashSet::from([victim]);
        loop {
            let additions: Vec<_> = active
                .iter()
                .filter(|candidate| !remove.contains(*candidate))
                .filter(|candidate| {
                    self.manager
                        .registry
                        .iter()
                        .find(|skill| &skill.name == *candidate)
                        .is_some_and(|skill| {
                            skill
                                .depends_on
                                .iter()
                                .any(|dependency| remove.contains(dependency))
                        })
                })
                .cloned()
                .collect();
            let before = remove.len();
            remove.extend(additions);
            if remove.len() == before {
                break;
            }
        }
        active.retain(|name| !remove.contains(name));
        Ok(true)
    }

    pub fn report(&self) -> Result<SkillRuntimeReport, WaseemError> {
        let skills = self.active_skills()?;
        let mut active = Vec::with_capacity(skills.len());
        for skill in &skills {
            let bytes = build_skills_prompt(std::slice::from_ref(skill))?
                .as_ref()
                .map_or(0, String::len);
            active.push(ActiveSkillUsage {
                name: skill.name.clone(),
                bytes,
                priority: skill.priority,
                depends_on: skill.depends_on.clone(),
            });
        }
        let active_prompt_bytes = build_skills_prompt(&skills)?
            .as_ref()
            .map_or(0, String::len);
        Ok(SkillRuntimeReport {
            active,
            active_prompt_bytes,
            budget_bytes: self.budget_bytes,
            available_bytes: self.budget_bytes.saturating_sub(active_prompt_bytes),
            cache: waseemos_skills::skill_cache_stats(),
        })
    }

    fn skills_for_names(&self, names: &[String]) -> Vec<SkillDefinition> {
        names
            .iter()
            .filter_map(|name| {
                self.manager
                    .registry
                    .iter()
                    .find(|skill| &skill.name == name)
                    .cloned()
            })
            .collect()
    }

    fn prompt_bytes(&self, names: &[String]) -> Result<usize, WaseemError> {
        let mut bytes = 0usize;
        let mut count = 0usize;
        for skill in self.skills_for_names(names) {
            let section = build_skills_prompt(std::slice::from_ref(&skill))?.unwrap_or_default();
            bytes = bytes
                .saturating_add(section.len())
                .saturating_add(if count == 0 { 0 } else { 2 });
            count += 1;
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn skill(name: &str) -> SkillDefinition {
        SkillDefinition {
            name: name.into(),
            description: "test".into(),
            entrypoint: PathBuf::from("SKILL.md"),
            ..Default::default()
        }
    }
    #[test]
    fn merge_appends_and_rejects_duplicate_names() {
        let mut manager = SkillsManager::new();
        manager.merge(vec![skill("a")]).unwrap();
        manager.merge(vec![skill("b")]).unwrap();
        assert_eq!(manager.get_skills().len(), 2);
        let error = manager.merge(vec![skill("a")]).err().unwrap();
        assert!(error.to_string().contains("provided twice"), "{error}");
        assert_eq!(manager.get_skills().len(), 2);
    }

    #[test]
    fn skill_switching_loads_dependencies_and_prevents_orphaning_them() {
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().join("base.md");
        let web_path = temp.path().join("web.md");
        std::fs::write(
            &base_path,
            "---\nname: base\ndescription: Shared base\n---\nBase instructions.",
        )
        .unwrap();
        std::fs::write(
            &web_path,
            "---\nname: web-workflow\ndescription: Web workflow\ndepends_on: [base]\n---\nWeb instructions.",
        )
        .unwrap();
        let manager = Arc::new(SkillsManager {
            registry: vec![
                waseemos_skills::parse_skill(&base_path).unwrap(),
                waseemos_skills::parse_skill(&web_path).unwrap(),
            ],
        });
        let runtime = manager.select_for_task("unrelated task", 4096).unwrap();
        assert!(runtime.report().unwrap().active.is_empty());
        runtime.load("web-workflow").unwrap();
        assert!(runtime
            .prompt()
            .unwrap()
            .unwrap()
            .contains("Web instructions."));
        assert!(runtime.unload("base").is_err());
        runtime.unload("web-workflow").unwrap();
        runtime.unload("base").unwrap();
        assert!(runtime.report().unwrap().active.is_empty());
    }

    #[test]
    fn context_pressure_evicts_low_relevance_skills_and_preserves_high_priority() {
        let temp = tempfile::tempdir().unwrap();
        let relevant = temp.path().join("relevant.md");
        let unrelated = temp.path().join("unrelated.md");
        std::fs::write(
            &relevant,
            "---\nname: relevant-browser\ndescription: Browser support\npriority: 20\n---\nRelevant browser instructions.",
        )
        .unwrap();
        std::fs::write(
            &unrelated,
            "---\nname: unrelated-cooking\ndescription: Cooking notes\n---\nUnrelated cooking instructions.",
        )
        .unwrap();
        let manager = Arc::new(SkillsManager {
            registry: vec![
                waseemos_skills::parse_skill(&relevant).unwrap(),
                waseemos_skills::parse_skill(&unrelated).unwrap(),
            ],
        });
        let runtime = manager
            .select_for_task("browser operations and cooking notes", 4096)
            .unwrap();
        assert_eq!(runtime.report().unwrap().active.len(), 2);
        assert!(runtime.trim_for_context().unwrap());
        let active: Vec<_> = runtime
            .active_skills()
            .unwrap()
            .into_iter()
            .map(|skill| skill.name)
            .collect();
        assert_eq!(active, vec!["relevant-browser"]);
        assert!(!runtime.trim_for_context().unwrap());
    }
}
