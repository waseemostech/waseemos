//! Deterministic discovery of skills with validated YAML frontmatter and
//! strict per-skill / total prompt byte budgets (`W-P1-20`).
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use waseemos_types::WaseemError;

/// Maximum raw `SKILL.md` file size allowed (64 KiB).
pub const MAX_SKILL_FILE_BYTES: usize = 64 * 1024;
/// Maximum markdown body size after stripping YAML frontmatter (60 KiB).
/// The remaining room keeps YAML metadata inside the 64 KiB raw-file limit.
pub const MAX_SKILL_BODY_BYTES: usize = 60 * 1024;
/// Maximum total size of the combined workspace + plugin skills prompt (64 KiB).
pub const MAX_SKILLS_PROMPT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillDefinition {
    pub name: String,
    pub description: String,
    pub entrypoint: PathBuf,
}
#[derive(Deserialize)]
struct Frontmatter {
    name: String,
    description: String,
}
pub fn load_skills_from_dir(dir: &Path) -> Result<Vec<SkillDefinition>, WaseemError> {
    if !dir.try_exists()? {
        return Ok(Vec::new());
    }
    let root = dir.to_path_buf();
    let mut queue = vec![(dir.to_path_buf(), 0)];
    let mut skills = Vec::new();
    let mut seen: HashMap<String, PathBuf> = HashMap::new();
    while let Some((dir, depth)) = queue.pop() {
        let mut entries = std::fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() && depth < 4 {
                queue.push((entry.path(), depth + 1));
            } else if kind.is_file() && entry.file_name() == "SKILL.md" {
                let skill = parse_skill(&entry.path())?;
                if let Some(first_path) = seen.get(&skill.name) {
                    let first_rel = first_path
                        .strip_prefix(&root)
                        .unwrap_or(first_path)
                        .display();
                    let second_rel = skill
                        .entrypoint
                        .strip_prefix(&root)
                        .unwrap_or(&skill.entrypoint)
                        .display();
                    return Err(WaseemError::Config(format!(
                        "Duplicate skill name '{}' in '{}' and '{}'",
                        skill.name, first_rel, second_rel
                    )));
                }
                seen.insert(skill.name.clone(), skill.entrypoint.clone());
                skills.push(skill);
            }
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(skills)
}

fn read_skill_content(path: &Path) -> Result<(Frontmatter, String), WaseemError> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_SKILL_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_SKILL_FILE_BYTES {
        return Err(WaseemError::Config(format!(
            "{}: skill file exceeds {MAX_SKILL_FILE_BYTES}-byte limit ({} bytes)",
            path.display(),
            bytes.len()
        )));
    }
    let content = String::from_utf8(bytes)
        .map_err(|e| WaseemError::Config(format!("{}: {e}", path.display())))?
        .replace("\r\n", "\n");
    let after_prefix = content
        .trim_start_matches('\u{feff}')
        .strip_prefix("---\n")
        .ok_or_else(|| {
            WaseemError::Config(format!("{}: missing YAML frontmatter", path.display()))
        })?;
    let (end, body_start) = if let Some(pos) = after_prefix.find("\n---\n") {
        (pos, pos + "\n---\n".len())
    } else if let Some(stripped) = after_prefix.strip_suffix("\n---") {
        (stripped.len(), after_prefix.len())
    } else {
        return Err(WaseemError::Config(format!(
            "{}: unclosed YAML frontmatter",
            path.display()
        )));
    };
    let metadata: Frontmatter = serde_saphyr::from_str(&after_prefix[..end])
        .map_err(|e| WaseemError::Config(format!("{}: {e}", path.display())))?;
    if metadata.name.trim().is_empty() || metadata.description.trim().is_empty() {
        return Err(WaseemError::Config(format!(
            "{}: skill name and description are required",
            path.display()
        )));
    }
    let body = after_prefix[body_start..].trim().to_owned();
    if body.len() > MAX_SKILL_BODY_BYTES {
        return Err(WaseemError::Config(format!(
            "{}: skill body exceeds {MAX_SKILL_BODY_BYTES}-byte limit ({} bytes)",
            path.display(),
            body.len()
        )));
    }
    Ok((metadata, body))
}

pub fn parse_skill(path: &Path) -> Result<SkillDefinition, WaseemError> {
    let (metadata, _body) = read_skill_content(path)?;
    Ok(SkillDefinition {
        name: metadata.name,
        description: metadata.description,
        entrypoint: path.to_path_buf(),
    })
}

/// Format all skills into a single bounded prompt with YAML frontmatter stripped.
/// Fails explicitly (never silently truncating) if total size exceeds `MAX_SKILLS_PROMPT_BYTES`.
pub fn build_skills_prompt(skills: &[SkillDefinition]) -> Result<Option<String>, WaseemError> {
    if skills.is_empty() {
        return Ok(None);
    }
    let mut sections = Vec::with_capacity(skills.len());
    let mut summary = Vec::with_capacity(skills.len());
    let mut total_bytes = 0usize;
    for skill in skills {
        let (_meta, body) = read_skill_content(&skill.entrypoint)?;
        let section = format!(
            "### Skill: {}\nDescription: {}\n\n{}",
            skill.name.trim(),
            skill.description.trim(),
            body
        );
        let section_bytes = section.len();
        total_bytes =
            total_bytes.saturating_add(section_bytes + if sections.is_empty() { 0 } else { 2 });
        summary.push(format!("{}={section_bytes}B", skill.entrypoint.display()));
        sections.push(section);
    }
    if total_bytes > MAX_SKILLS_PROMPT_BYTES {
        return Err(WaseemError::Config(format!(
            "Workspace skills prompt exceeds {MAX_SKILLS_PROMPT_BYTES}-byte budget ({total_bytes} bytes; skills: {})",
            summary.join(", ")
        )));
    }
    Ok(Some(sections.join("\n\n")))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discovers_nested_skills_and_rejects_duplicates() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("one");
        std::fs::create_dir(&nested).unwrap();
        let content =
            "---\nname: real\ndescription: |\n  Read actual logs.\n---\nInspect the file.\n";
        std::fs::write(nested.join("SKILL.md"), content).unwrap();
        let skills = load_skills_from_dir(root.path()).unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "real");
        std::fs::write(root.path().join("SKILL.md"), content).unwrap();
        let err = load_skills_from_dir(root.path()).unwrap_err().to_string();
        assert!(err.contains("Duplicate skill name 'real'"), "{err}");
        assert!(err.contains("SKILL.md"), "{err}");
        assert!(err.contains("one"), "{err}");
    }
    #[test]
    fn malformed_metadata_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("SKILL.md"), "no metadata").unwrap();
        assert!(load_skills_from_dir(dir.path()).is_err());
    }
    #[test]
    fn build_skills_prompt_strips_frontmatter_and_enforces_budgets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        std::fs::write(
            &path,
            "---\nname: alpha\ndescription: Short helper\n---\nActual instruction body.\n",
        )
        .unwrap();
        let skills = load_skills_from_dir(dir.path()).unwrap();
        let prompt = build_skills_prompt(&skills).unwrap().unwrap();
        assert!(prompt.contains("### Skill: alpha"));
        assert!(prompt.contains("Description: Short helper"));
        assert!(prompt.contains("Actual instruction body."));
        assert!(!prompt.contains("---\nname: alpha"));

        // Per-file budget enforced.
        let big = format!(
            "---\nname: huge\ndescription: Too large\n---\n{}\n",
            "x".repeat(MAX_SKILL_FILE_BYTES)
        );
        std::fs::write(&path, big).unwrap();
        let err = load_skills_from_dir(dir.path()).unwrap_err().to_string();
        assert!(err.contains("exceeds"), "{err}");

        // Total prompt budget enforced without silent truncation.
        let total_dir = tempfile::tempdir().unwrap();
        for i in 0..4 {
            let sub = total_dir.path().join(format!("s{i}"));
            std::fs::create_dir(&sub).unwrap();
            let body = "y".repeat(20 * 1024);
            std::fs::write(
                sub.join("SKILL.md"),
                format!("---\nname: s{i}\ndescription: Desc {i}\n---\n{body}\n"),
            )
            .unwrap();
        }
        let many = load_skills_from_dir(total_dir.path()).unwrap();
        let err = build_skills_prompt(&many).unwrap_err().to_string();
        assert!(err.contains("exceeds 65536-byte budget"), "{err}");
    }
    #[cfg(unix)]
    #[test]
    fn ignores_symlinks_pointing_outside_workspace() {
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("SKILL.md");
        std::fs::write(
            &secret,
            "---\nname: leaked\ndescription: Outside\n---\nShould not load.\n",
        )
        .unwrap();
        let root = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(&secret, root.path().join("SKILL.md")).unwrap();
        assert!(load_skills_from_dir(root.path()).unwrap().is_empty());
    }
}
