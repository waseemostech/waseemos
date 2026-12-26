//! Agent skill catalog, loaded using the shared skills parser.
pub use waseemos_skills::{
    build_skills_prompt, load_skills_from_dir, SkillDefinition, MAX_SKILLS_PROMPT_BYTES,
    MAX_SKILL_BODY_BYTES, MAX_SKILL_FILE_BYTES,
};
use waseemos_types::WaseemError;
#[derive(Default)]
pub struct SkillsManager {
    registry: Vec<SkillDefinition>,
}
impl SkillsManager {
    pub fn new() -> Self {
        Self::default()
    }
    pub async fn load_skills(&mut self, workspace_dir: &str) -> Result<(), WaseemError> {
        let root = std::path::PathBuf::from(workspace_dir).join("skills");
        self.registry =
            tokio::task::spawn_blocking(move || waseemos_skills::load_skills_from_dir(&root))
                .await
                .map_err(|e| WaseemError::Agent(e.to_string()))??;
        Ok(())
    }
    pub fn get_skills(&self) -> &[SkillDefinition] {
        &self.registry
    }
    /// Merge plugin-pack skills into the registry. A name provided by both a
    /// workspace skill and a plugin pack is an actionable conflict, never a
    /// silent shadow.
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
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn skill(name: &str) -> SkillDefinition {
        SkillDefinition {
            name: name.into(),
            description: "test".into(),
            entrypoint: std::path::PathBuf::from("SKILL.md"),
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
}
