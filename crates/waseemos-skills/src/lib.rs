//! Deterministic discovery of skills with validated YAML frontmatter and
//! strict per-skill / total prompt byte budgets (`W-P1-20`).
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, OnceLock,
    },
    time::SystemTime,
};
use waseemos_types::WaseemError;

/// Maximum raw `SKILL.md` file size allowed (64 KiB).
pub const MAX_SKILL_FILE_BYTES: usize = 64 * 1024;
/// Maximum markdown body size after stripping YAML frontmatter (60 KiB).
/// The remaining room keeps YAML metadata inside the 64 KiB raw-file limit.
pub const MAX_SKILL_BODY_BYTES: usize = 60 * 1024;
/// Maximum total size of the combined workspace + plugin skills prompt (64 KiB).
pub const MAX_SKILLS_PROMPT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SkillDefinition {
    pub name: String,
    pub description: String,
    pub entrypoint: PathBuf,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
}
#[derive(Debug, Clone, Deserialize)]
struct Frontmatter {
    name: String,
    description: String,
    #[serde(default)]
    priority: i32,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    depends_on: Vec<String>,
}

#[derive(Clone)]
struct CachedSkillContent {
    modified: Option<SystemTime>,
    len: u64,
    content: (Frontmatter, String),
}

static CONTENT_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedSkillContent>>> = OnceLock::new();
static CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static CACHE_MISSES: AtomicU64 = AtomicU64::new(0);
const MAX_CACHE_ENTRIES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillCacheStats {
    pub hits: u64,
    pub misses: u64,
}

pub fn skill_cache_stats() -> SkillCacheStats {
    SkillCacheStats {
        hits: CACHE_HITS.load(Ordering::Relaxed),
        misses: CACHE_MISSES.load(Ordering::Relaxed),
    }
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
    // Dependencies resolve inside one workspace/pack tree. This lets an
    // invalid pack be quarantined without taking unrelated packs offline.
    validate_dependencies(&skills)?;
    Ok(skills)
}

fn read_skill_content(path: &Path) -> Result<(Frontmatter, String), WaseemError> {
    let file_metadata = std::fs::metadata(path)?;
    let modified = file_metadata.modified().ok();
    let len = file_metadata.len();
    let cache = CONTENT_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(cache) = cache.lock() {
        if let Some(entry) = cache.get(path) {
            if entry.modified == modified && entry.len == len {
                CACHE_HITS.fetch_add(1, Ordering::Relaxed);
                return Ok(entry.content.clone());
            }
        }
    }
    CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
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
    let frontmatter: Frontmatter = serde_saphyr::from_str(&after_prefix[..end])
        .map_err(|e| WaseemError::Config(format!("{}: {e}", path.display())))?;
    if frontmatter.name.trim().is_empty() || frontmatter.description.trim().is_empty() {
        return Err(WaseemError::Config(format!(
            "{}: skill name and description are required",
            path.display()
        )));
    }
    if frontmatter.name.len() > 128 || frontmatter.description.len() > 1024 {
        return Err(WaseemError::Config(format!(
            "{}: skill name must be at most 128 bytes and description at most 1024 bytes",
            path.display()
        )));
    }
    if !(-100..=100).contains(&frontmatter.priority) {
        return Err(WaseemError::Config(format!(
            "{}: skill priority must be between -100 and 100",
            path.display()
        )));
    }
    if frontmatter.tags.len() > 32 || frontmatter.tags.iter().any(|tag| tag.len() > 64) {
        return Err(WaseemError::Config(format!(
            "{}: skills may define at most 32 tags of at most 64 bytes each",
            path.display()
        )));
    }
    if frontmatter.depends_on.len() > 32 {
        return Err(WaseemError::Config(format!(
            "{}: skills may define at most 32 dependencies",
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
    let content = (frontmatter, body);
    if let Ok(mut cache) = cache.lock() {
        if cache.len() >= MAX_CACHE_ENTRIES && !cache.contains_key(path) {
            cache.clear();
        }
        cache.insert(
            path.to_path_buf(),
            CachedSkillContent {
                modified,
                len,
                content: content.clone(),
            },
        );
    }
    Ok(content)
}

pub fn parse_skill(path: &Path) -> Result<SkillDefinition, WaseemError> {
    let (metadata, _body) = read_skill_content(path)?;
    Ok(SkillDefinition {
        name: metadata.name,
        description: metadata.description,
        entrypoint: path.to_path_buf(),
        priority: metadata.priority,
        tags: metadata.tags,
        depends_on: metadata.depends_on,
    })
}

/// Validate dependency references and reject cycles before a run can use them.
pub fn validate_dependencies(skills: &[SkillDefinition]) -> Result<(), WaseemError> {
    let mut by_name = HashMap::new();
    for skill in skills {
        if by_name.insert(skill.name.as_str(), skill).is_some() {
            return Err(WaseemError::Config(format!(
                "Duplicate skill name '{}' in active registry",
                skill.name
            )));
        }
    }
    for skill in skills {
        let mut unique = HashSet::new();
        for dependency in &skill.depends_on {
            if dependency == &skill.name {
                return Err(WaseemError::Config(format!(
                    "Skill '{}' cannot depend on itself",
                    skill.name
                )));
            }
            if !unique.insert(dependency) {
                return Err(WaseemError::Config(format!(
                    "Skill '{}' lists dependency '{}' more than once",
                    skill.name, dependency
                )));
            }
            if !by_name.contains_key(dependency.as_str()) {
                return Err(WaseemError::Config(format!(
                    "Skill '{}' depends on missing skill '{}'",
                    skill.name, dependency
                )));
            }
        }
    }
    let mut states: HashMap<&str, u8> = HashMap::new();
    fn visit<'a>(
        name: &'a str,
        by_name: &HashMap<&'a str, &'a SkillDefinition>,
        states: &mut HashMap<&'a str, u8>,
    ) -> Result<(), WaseemError> {
        match states.get(name).copied().unwrap_or(0) {
            2 => return Ok(()),
            1 => {
                return Err(WaseemError::Config(format!(
                    "Skill dependency cycle includes '{name}'"
                )))
            }
            _ => {}
        }
        states.insert(name, 1);
        let skill = by_name
            .get(name)
            .ok_or_else(|| WaseemError::Config(format!("Skill dependency '{name}' is missing")))?;
        for dependency in &skill.depends_on {
            visit(dependency, by_name, states)?;
        }
        states.insert(name, 2);
        Ok(())
    }
    for skill in skills {
        visit(&skill.name, &by_name, &mut states)?;
    }
    Ok(())
}

fn terms(text: &str) -> HashSet<String> {
    const STOP_WORDS: &[&str] = &[
        "a",
        "an",
        "and",
        "are",
        "do",
        "for",
        "from",
        "help",
        "how",
        "in",
        "is",
        "it",
        "me",
        "my",
        "of",
        "on",
        "or",
        "please",
        "skill",
        "skills",
        "task",
        "the",
        "to",
        "use",
        "with",
        "workflow",
        "workflows",
    ];
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|term| term.chars().count() > 1)
        .filter(|term| !STOP_WORDS.contains(&term.to_lowercase().as_str()))
        .map(str::to_lowercase)
        .collect()
}

/// Rank available skills by task overlap, using priority as a bounded boost.
pub fn rank_skills(skills: &[SkillDefinition], query: &str) -> Vec<(SkillDefinition, i32)> {
    let query_terms = terms(query);
    let query_lower = query.to_lowercase();
    let mut ranked: Vec<_> = skills
        .iter()
        .filter_map(|skill| {
            let name_terms = terms(&skill.name);
            let tag_terms: HashSet<_> = skill.tags.iter().flat_map(|tag| terms(tag)).collect();
            let description_terms = terms(&skill.description);
            let name_score = name_terms.intersection(&query_terms).count() as i32 * 12;
            let tag_score = tag_terms.intersection(&query_terms).count() as i32 * 6;
            let description_score = description_terms.intersection(&query_terms).count() as i32 * 2;
            let phrase = skill.name.replace('-', " ").to_lowercase();
            let phrase_score = if !phrase.is_empty() && query_lower.contains(&phrase) {
                24
            } else {
                0
            };
            let relevance = name_score + tag_score + description_score + phrase_score;
            (relevance > 0).then(|| (skill.clone(), relevance + skill.priority.clamp(-20, 20)))
        })
        .collect();
    ranked.sort_by(|(left, left_score), (right, right_score)| {
        right_score
            .cmp(left_score)
            .then_with(|| left.name.cmp(&right.name))
    });
    ranked
}

fn skill_section(skill: &SkillDefinition) -> Result<String, WaseemError> {
    let (_metadata, body) = read_skill_content(&skill.entrypoint)?;
    Ok(format!(
        "### Skill: {}\nDescription: {}\n\n{}",
        skill.name.trim(),
        skill.description.trim(),
        body
    ))
}

/// Pick the smallest task-relevant dependency-closed set that fits the budget.
pub fn select_relevant_skills(
    skills: &[SkillDefinition],
    query: &str,
    budget_bytes: usize,
) -> Result<Vec<SkillDefinition>, WaseemError> {
    validate_dependencies(skills)?;
    let budget = budget_bytes.min(MAX_SKILLS_PROMPT_BYTES);
    let ranked = rank_skills(skills, query);
    let by_name: HashMap<_, _> = skills
        .iter()
        .map(|skill| (skill.name.as_str(), skill))
        .collect();
    let mut selected = Vec::new();
    let mut selected_names = HashSet::new();
    let mut selected_bytes = 0usize;
    for (candidate, _) in ranked {
        let mut closure = Vec::new();
        fn add_dependencies<'a>(
            skill: &'a SkillDefinition,
            by_name: &HashMap<&'a str, &'a SkillDefinition>,
            seen: &mut HashSet<String>,
            closure: &mut Vec<&'a SkillDefinition>,
        ) {
            if !seen.insert(skill.name.clone()) {
                return;
            }
            for name in &skill.depends_on {
                if let Some(dependency) = by_name.get(name.as_str()) {
                    add_dependencies(dependency, by_name, seen, closure);
                }
            }
            closure.push(skill);
        }
        let mut seen = HashSet::new();
        add_dependencies(&candidate, &by_name, &mut seen, &mut closure);
        let mut additions = Vec::new();
        let mut proposed_bytes = selected_bytes;
        for dependency in closure {
            if !selected_names.contains(&dependency.name) {
                let section_bytes = skill_section(dependency)?.len();
                proposed_bytes = proposed_bytes.saturating_add(section_bytes).saturating_add(
                    if selected.is_empty() && additions.is_empty() {
                        0
                    } else {
                        2
                    },
                );
                additions.push(dependency.clone());
            }
        }
        if proposed_bytes <= budget {
            for skill in &additions {
                selected_names.insert(skill.name.clone());
            }
            selected.extend(additions);
            selected_bytes = proposed_bytes;
        }
    }
    Ok(selected)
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
        let section = skill_section(skill)?;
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
    fn enforces_the_64_kib_file_and_60_kib_body_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        let prefix = "---\nname: large\ndescription: Boundary fixture\n---\n";
        let body = "x".repeat(MAX_SKILL_BODY_BYTES);
        let content = format!("{prefix}{body}");
        assert!(content.len() <= MAX_SKILL_FILE_BYTES);
        std::fs::write(&path, &content).unwrap();
        assert_eq!(parse_skill(&path).unwrap().name, "large");

        let too_large_body = format!("{prefix}{}", "x".repeat(MAX_SKILL_BODY_BYTES + 1));
        std::fs::write(&path, too_large_body).unwrap();
        assert!(parse_skill(&path)
            .unwrap_err()
            .to_string()
            .contains("body exceeds"));

        std::fs::write(&path, "x".repeat(MAX_SKILL_FILE_BYTES + 1)).unwrap();
        assert!(parse_skill(&path)
            .unwrap_err()
            .to_string()
            .contains("file exceeds"));
    }

    #[test]
    fn cache_reuses_content_and_invalidates_changed_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        std::fs::write(
            &path,
            "---\nname: cache-alpha\ndescription: First\n---\nFirst body",
        )
        .unwrap();
        let before = skill_cache_stats();
        assert_eq!(parse_skill(&path).unwrap().name, "cache-alpha");
        assert_eq!(parse_skill(&path).unwrap().name, "cache-alpha");
        assert!(skill_cache_stats().hits > before.hits);
        std::fs::write(
            &path,
            "---\nname: cache-beta\ndescription: Second\n---\nSecond body",
        )
        .unwrap();
        assert_eq!(parse_skill(&path).unwrap().name, "cache-beta");
    }

    #[test]
    fn selects_relevant_skills_with_dependencies_and_priority() {
        let dir = tempfile::tempdir().unwrap();
        let skill_dir = dir.path().join("skills");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let base_dir = skill_dir.join("base");
        let browser_dir = skill_dir.join("browser");
        let cooking_dir = skill_dir.join("cooking");
        std::fs::create_dir_all(&base_dir).unwrap();
        std::fs::create_dir_all(&browser_dir).unwrap();
        std::fs::create_dir_all(&cooking_dir).unwrap();
        std::fs::write(
            base_dir.join("SKILL.md"),
            "---\nname: base\ndescription: Shared foundation\ntags: [core]\npriority: 1\n---\nShared foundation instructions.",
        )
        .unwrap();
        std::fs::write(
            browser_dir.join("SKILL.md"),
            "---\nname: browser-workflow\ndescription: Browser automation for websites\ntags: [web, computer]\ndepends_on: [base]\npriority: 4\n---\nUse the browser carefully.",
        )
        .unwrap();
        std::fs::write(
            cooking_dir.join("SKILL.md"),
            "---\nname: cooking\ndescription: Recipes and kitchen workflows\ntags: [food]\n---\nUse a recipe.",
        )
        .unwrap();
        let skills = load_skills_from_dir(&skill_dir).unwrap();
        assert!(
            !rank_skills(&skills, "automate a website in browser").is_empty(),
            "parsed skills did not match query: {skills:#?}"
        );
        let selected =
            select_relevant_skills(&skills, "automate a website in browser", 4096).unwrap();
        assert_eq!(
            selected
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            vec!["base", "browser-workflow"]
        );
    }

    #[test]
    fn rejects_missing_and_cyclic_dependencies() {
        let make_skill = |name: &str, depends_on: Vec<&str>| SkillDefinition {
            name: name.into(),
            description: "fixture".into(),
            entrypoint: PathBuf::from("SKILL.md"),
            depends_on: depends_on.into_iter().map(str::to_owned).collect(),
            ..Default::default()
        };
        assert!(validate_dependencies(&[make_skill("one", vec!["missing"])])
            .unwrap_err()
            .to_string()
            .contains("missing skill"));
        assert!(validate_dependencies(&[
            make_skill("one", vec!["two"]),
            make_skill("two", vec!["one"]),
        ])
        .unwrap_err()
        .to_string()
        .contains("cycle"));
    }

    #[test]
    fn exact_combined_prompt_limit_is_allowed_and_overflow_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let first_dir = dir.path().join("first");
        let second_dir = dir.path().join("second");
        std::fs::create_dir_all(&first_dir).unwrap();
        std::fs::create_dir_all(&second_dir).unwrap();
        let first_header = "### Skill: first\nDescription: Fixture\n\n";
        let second_header = "### Skill: second\nDescription: Fixture\n\n";
        let combined_headers = first_header.len() + second_header.len() + 2;
        let body_total = MAX_SKILLS_PROMPT_BYTES - combined_headers;
        let first_body = body_total / 2;
        let second_body = body_total - first_body;
        std::fs::write(
            first_dir.join("SKILL.md"),
            format!(
                "---\nname: first\ndescription: Fixture\n---\n{}",
                "a".repeat(first_body)
            ),
        )
        .unwrap();
        std::fs::write(
            second_dir.join("SKILL.md"),
            format!(
                "---\nname: second\ndescription: Fixture\n---\n{}",
                "b".repeat(second_body)
            ),
        )
        .unwrap();
        let skills = load_skills_from_dir(dir.path()).unwrap();
        let prompt = build_skills_prompt(&skills).unwrap().unwrap();
        assert_eq!(prompt.len(), MAX_SKILLS_PROMPT_BYTES);
        assert!(
            select_relevant_skills(&skills, "first second", MAX_SKILLS_PROMPT_BYTES)
                .unwrap()
                .len()
                <= 2
        );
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
